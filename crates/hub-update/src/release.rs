//! Releases on GitHub: the newest release of the hub's firmware
//! (faronov/zigbee-rs-hub `hub-v*`) or of its NCP (faronov/zigbee-rs
//! `ncp-v*`), or one by its tag; the file for a board from the release's
//! `release-manifest.json` (its `boards[].files.app`: name, size, SHA-256)
//! and the manifest's signature. Used by the hub's online check and by the
//! updater (safeboot), which installs the hub's image itself. Portable:
//! the platform supplies the HTTPS client ([`Fetch`], [`crate::fetch`]) and
//! does the installing ([`crate::fetch::download`]); the tests run on
//! canned answers.
//!
//! Steps of [`check`]:
//!
//! 1. `GET https://api.github.com/repos/<repo>/releases/latest` (a newest
//!    release with another tag prefix, e.g. not `ncp-v`: the first matching
//!    of `releases?per_page=5`); drafts and pre-releases are skipped. With
//!    a tag ([`Spec::tag`]): `releases/tags/<tag>`, whatever it is;
//! 2. the release's `release-manifest.json` and, when the release has
//!    one, `release-manifest.json.sig` ([`verify_manifest`]);
//! 3. the board entry (`boards[].id`); the manifest's `version` (else the
//!    board's `app_version`) compared with the running version ([`newer`]).
//!
//! **Signature** (`release-manifest.json.sig`, made by the release
//! workflows when their secret exists): `{"alg": "ed25519", "key_id": "<16
//! hex digits: SHA-256 of the public key, first 8 bytes>", "signature":
//! "<base64 of 64 bytes>"}` over the manifest's exact bytes. With trusted
//! keys compiled in ([`RELEASE_KEYS`]: the repository's
//! `keys/release-manifest-ed25519.pub.pem`, read at build time) a signature
//! must verify (a bad one
//! refuses the release); a release without one is offered with
//! `signature: unsigned` (a warning) until the release workflows sign;
//! without keys nothing is checked (`unchecked`). The manifest names every
//! file's SHA-256, which the installers check while writing.

use std::borrow::Cow;
use std::cmp::Ordering;

use base64::Engine;

use crate::json::Json;
use crate::{hex, unhex32};

pub use crate::fetch::Fetch;

// Trusted Ed25519 public keys of `release-manifest.json` signatures
// (`RELEASE_KEYS`): slot 0 the release key (`keys/release-manifest-ed25519.pub.pem`),
// slot 1 a rotation key (`keys/release-manifest-ed25519-2.pub.pem`), read by
// build.rs. Both empty: the check reports `unchecked`.
include!(concat!(env!("OUT_DIR"), "/release_keys.rs"));

/// The trusted keys of [`RELEASE_KEYS`].
pub fn release_keys() -> Vec<[u8; 32]> {
    RELEASE_KEYS.iter().flatten().copied().collect()
}

/// The hub firmware's repository.
pub const HUB_REPO: &str = "faronov/zigbee-rs-hub";
/// The NCP firmware's repository.
pub const NCP_REPO: &str = "faronov/zigbee-rs";
/// GitHub's API.
pub const API: &str = "https://api.github.com";
/// Largest API answer read (five releases with their notes and assets: ~220 KB).
pub const API_MAX: u64 = 512 * 1024;
/// Largest manifest read.
pub const MANIFEST_MAX: u64 = 256 * 1024;
/// Largest signature file read.
pub const SIG_MAX: u64 = 4096;
/// The manifest's asset name.
pub const MANIFEST: &str = "release-manifest.json";
/// Its signature's.
pub const SIGNATURE: &str = "release-manifest.json.sig";

/// What to look for.
#[derive(Debug, Clone)]
pub struct Spec<'a> {
    /// `owner/name`.
    pub repo: &'a str,
    /// Tag prefix (`hub-v`, `ncp-v`).
    pub prefix: &'a str,
    /// The manifest's board id of this hub's image (`thread-br-s3-hub-8mb-opi`)
    /// or NCP (`thread-br-h2-ncp`).
    pub board: &'a str,
    /// The running version (`0.4.4`, the NCP's `0.1.5`); `None`: unknown.
    pub current: Option<&'a str>,
    /// This release (`hub-v0.5.1`) instead of the newest.
    pub tag: Option<&'a str>,
    /// Anti-rollback of the newest-release path ([`Spec::tag`] `None`):
    /// versions the newest release must not be older than (the updater:
    /// the version that asked for it, the last good release, the installed
    /// one). A newest release older than one of them is refused
    /// ([`older_than`]), so a signed old release that GitHub marks as the
    /// latest again is not installed over a newer one. A release asked for
    /// by its tag is not held to them: a downgrade stays possible, but only
    /// as an explicit choice.
    pub floor: &'a [&'a str],
}

/// A release file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct File {
    /// Asset name.
    pub name: String,
    /// Download URL.
    pub url: String,
    /// Size.
    pub size: u32,
    /// SHA-256.
    pub sha256: [u8; 32],
}

/// The manifest's signature.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Signature {
    /// Verified with the trusted key of this id.
    Verified([u8; 8]),
    /// The release has no signature (trusted keys exist).
    Unsigned,
    /// No trusted key in this firmware: not checked.
    Unchecked,
}

impl Signature {
    /// As in the API.
    pub fn as_str(self) -> &'static str {
        match self {
            Signature::Verified(_) => "verified",
            Signature::Unsigned => "unsigned",
            Signature::Unchecked => "unchecked",
        }
    }
}

/// What a check found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Offer {
    /// The release's tag.
    pub tag: String,
    /// Its version for this board.
    pub version: String,
    /// The running version.
    pub current: Option<String>,
    /// The release is newer than the running version.
    pub newer: bool,
    /// The release page (notes).
    pub notes_url: String,
    /// The file to install.
    pub file: File,
    /// The manifest's signature.
    pub signature: Signature,
}

/// The id of a public key in a signature file: the first 8 bytes of its
/// SHA-256 (as zdef's catalog key ids).
pub fn key_id(key: &[u8; 32]) -> [u8; 8] {
    use sha2::{Digest, Sha256};
    let d = Sha256::digest(key);
    let mut id = [0; 8];
    id.copy_from_slice(&d[..8]);
    id
}

/// Numeric parts and pre-release suffix of a version (`0.4.5-rc.1`), with
/// any leading text (`tbr-hub-`, `v`) dropped.
fn parse_version(v: &str) -> Option<(Vec<u64>, Option<&str>)> {
    let v = &v[v.find(|c: char| c.is_ascii_digit())?..];
    let (core, pre) = match v.split_once('-') {
        Some((c, p)) => (c, Some(p)),
        None => (v, None),
    };
    let nums: Option<Vec<u64>> = core.split('.').map(|p| p.parse().ok()).collect();
    Some((nums?, pre))
}

/// SemVer precedence of two pre-release suffixes (`rc.10` after `rc.9`):
/// their dot-separated identifiers in order, numeric ones numerically and
/// before alphanumeric ones, alphanumeric ones in ASCII order (`dev` before
/// `rc`); with all of the shorter one equal, the shorter one first.
fn pre_release_cmp(a: &str, b: &str) -> Ordering {
    let numeric = |s: &str| !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit());
    let (mut x, mut y) = (a.split('.'), b.split('.'));
    loop {
        let o = match (x.next(), y.next()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(p), Some(q)) => match (numeric(p), numeric(q)) {
                (true, true) => {
                    // Any length: without leading zeros, the longer number is the larger.
                    let (p, q) = (p.trim_start_matches('0'), q.trim_start_matches('0'));
                    p.len().cmp(&q.len()).then_with(|| p.cmp(q))
                }
                (true, false) => Ordering::Less,
                (false, true) => Ordering::Greater,
                (false, false) => p.cmp(q),
            },
        };
        if o != Ordering::Equal {
            return o;
        }
    }
}

/// `offered` is newer than `running` (dotted numbers; a pre-release is older
/// than its release, pre-releases of one version by SemVer precedence:
/// `rc.10` after `rc.9`; unparsable: not newer).
pub fn newer(running: &str, offered: &str) -> bool {
    let (Some((a, ap)), Some((b, bp))) = (parse_version(running), parse_version(offered)) else {
        return false;
    };
    for i in 0..a.len().max(b.len()) {
        let (x, y) = (
            a.get(i).copied().unwrap_or(0),
            b.get(i).copied().unwrap_or(0),
        );
        if x != y {
            return y > x;
        }
    }
    match (ap, bp) {
        (Some(_), None) => true,
        (Some(x), Some(y)) => pre_release_cmp(y, x) == Ordering::Greater,
        _ => false,
    }
}

/// The first of `floors` that `offered` is older than (anti-rollback,
/// [`Spec::floor`]); a floor that does not parse is skipped, an offered
/// version that does not parse is older than any floor that does.
pub fn older_than<'f>(offered: &str, floors: &[&'f str]) -> Option<&'f str> {
    floors.iter().copied().find(|f| {
        parse_version(f).is_some() && (parse_version(offered).is_none() || newer(offered, f))
    })
}

/// [`Spec::floor`] on the newest-release path.
fn hold_floor(spec: &Spec<'_>, tag: &str, version: &str) -> Result<(), String> {
    match older_than(version, spec.floor) {
        Some(floor) if spec.tag.is_none() => Err(format!(
            "{tag}: rollback refused: the newest release, {version}, is older than {floor} (installed or last \
             good); install an older release only by its tag"
        )),
        _ => Ok(()),
    }
}

/// Checks `manifest` against its signature file (`None`: the release has
/// none) with `keys`; `Err`: a signature that does not verify, or one by a
/// key this firmware does not trust.
pub fn verify_manifest(
    manifest: &[u8],
    sig: Option<&[u8]>,
    keys: &[[u8; 32]],
) -> Result<Signature, String> {
    if keys.is_empty() {
        return Ok(Signature::Unchecked);
    }
    let Some(sig) = sig else {
        return Ok(Signature::Unsigned);
    };
    verify_detached(manifest, sig, keys, SIGNATURE).map(Signature::Verified)
}

/// Checks a detached signature object (`{"alg": "ed25519", "key_id": "<16
/// hex digits>", "signature": "<base64>"}`, as in `release-manifest.json.sig`)
/// of `msg` against `keys` (not empty): the id of the key that verified it.
/// With a `key_id` only that key is tried; without one, each. `what` names
/// the signature in errors.
pub fn verify_detached(
    msg: &[u8],
    sig: &[u8],
    keys: &[[u8; 32]],
    what: &str,
) -> Result<[u8; 8], String> {
    let (mut alg, mut wanted, mut b64) = (None, None, None);
    Json::new(sig)
        .object(&mut |k, j| match k {
            "alg" => j.opt_string().map(|v| alg = v.map(Cow::into_owned)),
            "key_id" => j.opt_string().map(|v| wanted = v.map(Cow::into_owned)),
            "signature" => j.opt_string().map(|v| b64 = v.map(Cow::into_owned)),
            _ => j.skip(),
        })
        .map_err(|e| format!("{what}: {e}"))?;
    if alg.as_deref() != Some("ed25519") {
        return Err(format!(
            "{what}: algorithm {:?} (ed25519 expected)",
            alg.unwrap_or_default()
        ));
    }
    let raw = b64
        .and_then(|s| base64::engine::general_purpose::STANDARD.decode(s).ok())
        .ok_or_else(|| format!("{what}: no base64 signature"))?;
    let signature = ed25519_compact::Signature::from_slice(&raw)
        .map_err(|_| format!("{what}: not a 64-byte signature"))?;
    let mut tried = None;
    for key in keys {
        let id = key_id(key);
        if wanted.as_deref().is_some_and(|w| w != hex(&id)) {
            continue;
        }
        if ed25519_compact::PublicKey::new(*key)
            .verify(msg, &signature)
            .is_ok()
        {
            return Ok(id);
        }
        tried = Some(id);
    }
    match (tried, wanted) {
        (Some(id), Some(_)) => Err(format!(
            "{what}: the signature does not verify (key {})",
            hex(&id)
        )),
        (Some(_), None) => Err(format!(
            "{what}: the signature does not verify with any trusted key"
        )),
        (None, w) => Err(format!(
            "{what}: signed with key {}, which this firmware does not trust",
            w.as_deref().unwrap_or("?")
        )),
    }
}

/// Where an app image carries its trust marker ([`TRUST_MARKER`]): ESP-IDF's
/// custom app description (`.rodata_custom_desc`), right after the image
/// header (24 bytes), the first segment's header (8) and `esp_app_desc_t`
/// (256).
pub const TRUST_OFFSET: u32 = 24 + 8 + 256;
/// The marker's start.
pub const TRUST_MAGIC: [u8; 12] = *b"ZRH-TRUST/1\n";
/// The marker's size: the magic, a slot bitmap, 3 reserved bytes, two
/// 32-byte keys.
pub const TRUST_LEN: usize = 12 + 4 + 64;

/// The trust marker of [`RELEASE_KEYS`]: the updater (`firmware/safeboot`)
/// places it in its custom app description, so the hub can tell from the
/// updater's partition which release keys it checks signatures with (an
/// updater from before the marker has none there: keyless).
pub const TRUST_MARKER: [u8; TRUST_LEN] = trust_marker(RELEASE_KEYS);

/// The marker of `keys` ([`TRUST_MARKER`]).
pub const fn trust_marker(keys: [Option<[u8; 32]>; 2]) -> [u8; TRUST_LEN] {
    let mut m = [0u8; TRUST_LEN];
    let mut i = 0;
    while i < TRUST_MAGIC.len() {
        m[i] = TRUST_MAGIC[i];
        i += 1;
    }
    let mut slot = 0;
    while slot < 2 {
        if let Some(k) = keys[slot] {
            m[12] |= 1 << slot;
            let mut j = 0;
            while j < 32 {
                m[16 + 32 * slot + j] = k[j];
                j += 1;
            }
        }
        slot += 1;
    }
    m
}

/// The release keys a trust marker names (slot 0, slot 1); `None`: no marker.
pub fn parse_trust_marker(b: &[u8]) -> Option<[Option<[u8; 32]>; 2]> {
    if b.len() < TRUST_LEN || b[..12] != TRUST_MAGIC {
        return None;
    }
    let key = |slot: usize| {
        (b[12] & (1 << slot) != 0).then(|| {
            let mut k = [0u8; 32];
            k.copy_from_slice(&b[16 + 32 * slot..48 + 32 * slot]);
            k
        })
    };
    Some([key(0), key(1)])
}

/// A board's app file in a manifest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppFile {
    /// Asset name.
    pub name: String,
    /// Size.
    pub size: u32,
    /// SHA-256.
    pub sha256: [u8; 32],
}

/// What `release-manifest.json` says about one board.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManifestBoard {
    /// The release's tag (empty if the manifest names none).
    pub tag: String,
    /// The release's version (`0.4.5`; else the board's `app_version`).
    pub version: String,
    /// The board's app file.
    pub app: AppFile,
    /// A zigbee-rs NCP's in-band update file (`fw_update.file`: the app
    /// in its signed envelope, ZRHP `FW_*`), if the release has one.
    pub fw_update: Option<AppFile>,
    /// Its version word (`fw_update.version_word`, `0xMMmmrrrr`).
    pub fw_version_word: Option<u32>,
}

/// Which file of a board a check offers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Want {
    /// The board's app (`files.app`).
    #[default]
    App,
    /// A zigbee-rs NCP's in-band update file (`fw_update.file`).
    FwUpdate,
}

fn app_file(j: &mut Json<'_>, bad: &mut Option<String>) -> Result<Option<AppFile>, String> {
    let (mut name, mut size, mut sha) = (None, None, None);
    j.object(&mut |k, j| match k {
        "name" => j.opt_string().map(|v| name = v.map(Cow::into_owned)),
        "size" => j.u64().map(|v| size = u32::try_from(v).ok()),
        "sha256" => j.opt_string().map(|v| sha = v.map(Cow::into_owned)),
        _ => j.skip(),
    })?;
    match (name, size, sha.as_deref().and_then(unhex32)) {
        (Some(name), Some(size), Some(sha256)) => Ok(Some(AppFile { name, size, sha256 })),
        (name, _, _) => {
            *bad = Some(format!(
                "{}: no size or a bad sha256",
                name.unwrap_or_default()
            ));
            Ok(None)
        }
    }
}

/// The entry of `board` in a manifest.
pub fn manifest_board(manifest: &[u8], board: &str) -> Result<ManifestBoard, String> {
    manifest_board_for(manifest, board, Want::App)
}

/// [`manifest_board`] for the file `want` names (an `App`'s is required,
/// a `FwUpdate`'s too).
pub fn manifest_board_for(
    manifest: &[u8],
    board: &str,
    want: Want,
) -> Result<ManifestBoard, String> {
    type Found = (
        Option<String>,
        Option<AppFile>,
        Option<AppFile>,
        Option<u32>,
    );
    let (mut tag, mut version, mut found) = (String::new(), String::new(), None::<Found>);
    let mut bad: Option<String> = None;
    Json::new(manifest)
        .object(&mut |k, j| match k {
            "tag" => j
                .opt_string()
                .map(|v| tag = v.map(Cow::into_owned).unwrap_or_default()),
            "version" => j
                .opt_string()
                .map(|v| version = v.map(Cow::into_owned).unwrap_or_default()),
            "boards" => j.array(&mut |j| {
                let (mut id, mut app_version, mut app, mut fw, mut word) =
                    (None, None, None, None, None);
                j.object(&mut |k, j| match k {
                    "id" => j.opt_string().map(|v| id = v.map(Cow::into_owned)),
                    "app_version" => j.opt_string().map(|v| app_version = v.map(Cow::into_owned)),
                    "files" => j.object(&mut |k, j| match k {
                        "app" if j.peek() == Some(b'{') => app_file(j, &mut bad).map(|f| app = f),
                        _ => j.skip(),
                    }),
                    "fw_update" if j.peek() == Some(b'{') => j.object(&mut |k, j| match k {
                        "file" if j.peek() == Some(b'{') => app_file(j, &mut bad).map(|f| fw = f),
                        "version_word" => j.opt_string().map(|v| {
                            word = v.and_then(|w| {
                                u32::from_str_radix(w.trim_start_matches("0x"), 16).ok()
                            })
                        }),
                        _ => j.skip(),
                    }),
                    _ => j.skip(),
                })?;
                if id.as_deref() == Some(board) && found.is_none() {
                    found = Some((app_version, app, fw, word));
                }
                Ok(())
            }),
            _ => j.skip(),
        })
        .map_err(|e| format!("{MANIFEST}: {e}"))?;
    let name = || {
        if tag.is_empty() {
            MANIFEST.to_string()
        } else {
            tag.clone()
        }
    };
    let (app_version, app, fw_update, fw_version_word) =
        found.ok_or_else(|| format!("{}: no board {board}", name()))?;
    let app = app.ok_or_else(|| {
        bad.clone()
            .unwrap_or_else(|| format!("{}: no app file for {board}", name()))
    })?;
    if want == Want::FwUpdate && fw_update.is_none() {
        return Err(format!(
            "{}: no in-band update file (fw_update) for {board}",
            name()
        ));
    }
    // The release's plain version (`0.4.5`; a hub board's `app_version` is `tbr-hub-0.4.5`).
    let version = Some(version)
        .filter(|v| !v.is_empty())
        .or(app_version)
        .unwrap_or_default();
    Ok(ManifestBoard {
        tag,
        version,
        app,
        fw_update,
        fw_version_word,
    })
}

/// A GitHub release as the API describes it.
struct ReleaseJson {
    tag: String,
    html_url: String,
    draft: bool,
    prerelease: bool,
    /// (name, download URL).
    assets: Vec<(String, String)>,
}

fn release_json(j: &mut Json<'_>) -> Result<ReleaseJson, String> {
    let mut r = ReleaseJson {
        tag: String::new(),
        html_url: String::new(),
        draft: false,
        prerelease: false,
        assets: Vec::new(),
    };
    j.object(&mut |k, j| match k {
        "tag_name" => j
            .opt_string()
            .map(|v| r.tag = v.map(Cow::into_owned).unwrap_or_default()),
        "html_url" => j
            .opt_string()
            .map(|v| r.html_url = v.map(Cow::into_owned).unwrap_or_default()),
        "draft" => j.bool().map(|v| r.draft = v),
        "prerelease" => j.bool().map(|v| r.prerelease = v),
        "assets" => j.array(&mut |j| {
            let (mut name, mut url) = (None, None);
            j.object(&mut |k, j| match k {
                "name" => j.opt_string().map(|v| name = v.map(Cow::into_owned)),
                "browser_download_url" => j.opt_string().map(|v| url = v.map(Cow::into_owned)),
                _ => j.skip(),
            })?;
            if let (Some(n), Some(u)) = (name, url) {
                r.assets.push((n, u));
            }
            Ok(())
        }),
        _ => j.skip(),
    })?;
    if r.tag.is_empty() {
        return Err("a release without tag_name".into());
    }
    Ok(r)
}

/// The newest release of `spec.repo` with `spec.prefix` (no draft, no
/// pre-release), or the one tagged [`Spec::tag`].
fn release(f: &dyn Fetch, spec: &Spec<'_>) -> Result<ReleaseJson, String> {
    let accept = "application/vnd.github+json";
    let get = |what: &str, url: String| -> Result<Vec<u8>, String> {
        f.get_all(&url, accept, API_MAX)
            .map_err(|e| format!("{what}: {e}"))
    };
    if let Some(tag) = spec.tag {
        let b = get(
            tag,
            format!("{API}/repos/{}/releases/tags/{tag}", spec.repo),
        )?;
        return release_json(&mut Json::new(&b)).map_err(|e| format!("{tag}: {e}"));
    }
    let b = get(
        "releases/latest",
        format!("{API}/repos/{}/releases/latest", spec.repo),
    )?;
    let latest = release_json(&mut Json::new(&b)).map_err(|e| format!("releases/latest: {e}"))?;
    if latest.tag.starts_with(spec.prefix) && !latest.draft && !latest.prerelease {
        return Ok(latest);
    }
    let b = get(
        "releases",
        format!("{API}/repos/{}/releases?per_page=5", spec.repo),
    )?;
    let mut found = None;
    let mut err = None;
    Json::new(&b)
        .array(&mut |j| {
            match release_json(j) {
                Ok(r)
                    if found.is_none()
                        && r.tag.starts_with(spec.prefix)
                        && !r.draft
                        && !r.prerelease =>
                {
                    found = Some(r)
                }
                Ok(_) => {}
                Err(e) => err = Some(e),
            }
            Ok(())
        })
        .map_err(|e| format!("releases: {e}"))?;
    found.ok_or_else(|| {
        err.unwrap_or_else(|| format!("no {}* release of {}", spec.prefix, spec.repo))
    })
}

/// One check through GitHub's API (see the module docs).
pub fn check(f: &dyn Fetch, spec: &Spec<'_>, keys: &[[u8; 32]]) -> Result<Offer, String> {
    let rel = release(f, spec)?;
    let asset = |name: &str| {
        rel.assets
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, u)| u.clone())
    };
    let url = asset(MANIFEST).ok_or_else(|| format!("{}: no {MANIFEST}", rel.tag))?;
    let manifest = f.get_all(&url, "application/octet-stream", MANIFEST_MAX)?;
    let sig = match asset(SIGNATURE) {
        Some(u) => Some(f.get_all(&u, "application/octet-stream", SIG_MAX)?),
        None => None,
    };
    let signature = verify_manifest(&manifest, sig.as_deref(), keys)
        .map_err(|e| format!("{}: {e}", rel.tag))?;
    let m = manifest_board(&manifest, spec.board)?;
    if !m.tag.is_empty() && m.tag != rel.tag {
        return Err(format!("{MANIFEST} of {} names {}", rel.tag, m.tag));
    }
    hold_floor(spec, &rel.tag, &m.version)?;
    let file_url =
        asset(&m.app.name).ok_or_else(|| format!("{}: no asset {}", rel.tag, m.app.name))?;
    let notes_url = if rel.html_url.is_empty() {
        format!("https://github.com/{}/releases/tag/{}", spec.repo, rel.tag)
    } else {
        rel.html_url.clone()
    };
    Ok(offer(spec, rel.tag, m, file_url, notes_url, signature))
}

fn offer(
    spec: &Spec<'_>,
    tag: String,
    m: ManifestBoard,
    url: String,
    notes_url: String,
    signature: Signature,
) -> Offer {
    offer_for(spec, tag, m, url, notes_url, signature, Want::App)
}

fn offer_for(
    spec: &Spec<'_>,
    tag: String,
    m: ManifestBoard,
    url: String,
    notes_url: String,
    signature: Signature,
    want: Want,
) -> Offer {
    let current = spec.current.map(str::to_string);
    let newer = current.as_deref().is_none_or(|c| newer(c, &m.version));
    let file = match want {
        Want::FwUpdate => m.fw_update.unwrap_or(m.app),
        Want::App => m.app,
    };
    Offer {
        tag,
        version: m.version,
        current,
        newer,
        notes_url,
        file: File {
            name: file.name,
            url,
            size: file.size,
            sha256: file.sha256,
        },
        signature,
    }
}

/// GitHub's releases page of `repo`, the base of [`check_direct`]'s URLs.
pub fn releases_url(repo: &str) -> String {
    format!("https://github.com/{repo}/releases")
}

/// One check through the release download URLs under `base` only, no API
/// (the updater: no JSON of five releases in its RAM): the newest
/// release's manifest (`<base>/latest/download/…`, the release GitHub
/// marks as latest) or [`Spec::tag`]'s (`<base>/download/<tag>/…`), its
/// signature, the board's file. `base` is [`releases_url`] (a test server
/// in test builds). [`Spec::prefix`] is checked on the manifest's tag; the
/// newest release must not be older than [`Spec::floor`].
pub fn check_direct(
    f: &dyn Fetch,
    base: &str,
    spec: &Spec<'_>,
    keys: &[[u8; 32]],
) -> Result<Offer, String> {
    check_direct_for(f, base, spec, keys, Want::App)
}

/// [`check_direct`] offering the board's file `want` names.
pub fn check_direct_for(
    f: &dyn Fetch,
    base: &str,
    spec: &Spec<'_>,
    keys: &[[u8; 32]],
    want: Want,
) -> Result<Offer, String> {
    let dl = |tag: &str, name: &str| format!("{base}/download/{tag}/{name}");
    let manifest_url = match spec.tag {
        Some(tag) => dl(tag, MANIFEST),
        None => format!("{base}/latest/download/{MANIFEST}"),
    };
    let manifest = f.get_all(&manifest_url, "application/octet-stream", MANIFEST_MAX)?;
    let m = manifest_board_for(&manifest, spec.board, want)?;
    let tag = if m.tag.is_empty() {
        spec.tag.unwrap_or_default().to_string()
    } else {
        m.tag.clone()
    };
    if !tag.starts_with(spec.prefix) || spec.tag.is_some_and(|t| t != tag) {
        return Err(format!(
            "{MANIFEST} names {tag:?}, not a {}* release{}",
            spec.prefix,
            spec.tag.map_or(String::new(), |t| format!(" {t}"))
        ));
    }
    hold_floor(spec, &tag, &m.version)?;
    // The signature of the same release (not `latest` again: a release may come out in between).
    let sig = match f.get_all(&dl(&tag, SIGNATURE), "application/octet-stream", SIG_MAX) {
        Ok(s) => Some(s),
        Err(e) if e.contains("HTTP 404") => None,
        Err(e) => return Err(e),
    };
    let signature =
        verify_manifest(&manifest, sig.as_deref(), keys).map_err(|e| format!("{tag}: {e}"))?;
    let name = match want {
        Want::App => &m.app.name,
        Want::FwUpdate => &m.fw_update.as_ref().map_or(&m.app, |f| f).name,
    };
    let url = dl(&tag, name);
    let notes_url = format!("{base}/tag/{tag}");
    Ok(offer_for(spec, tag, m, url, notes_url, signature, want))
}

#[cfg(test)]
mod tests;
