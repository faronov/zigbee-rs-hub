//! The online update check: the newest release of the hub's firmware
//! (faronov/zigbee-rs-hub `hub-v*`) and of its NCP (faronov/zigbee-rs
//! `ncp-v*`) on GitHub, the file for this board from the release's
//! `release-manifest.json` (its `boards[].files.app`: name, size, SHA-256)
//! and the manifest's signature. Portable: the platform supplies the
//! HTTPS client ([`Fetch`], [`crate::fetch`]) and does the installing
//! ([`crate::fetch::download`]); the tests run on canned answers.
//!
//! Steps of [`check`]:
//!
//! 1. `GET https://api.github.com/repos/<repo>/releases/latest` (a newest
//!    release with another tag prefix, e.g. not `ncp-v`: the first matching
//!    of `releases?per_page=5`); drafts and pre-releases are skipped;
//! 2. the release's `release-manifest.json` and, when the release has
//!    one, `release-manifest.json.sig` ([`verify_manifest`]);
//! 3. the board entry (`boards[].id`); the manifest's `version` (else the
//!    board's `app_version`) compared with the running version ([`newer`]).
//!
//! **Signature** (`release-manifest.json.sig`, made by the release
//! workflows when their secret exists): `{"alg": "ed25519", "key_id": "<16
//! hex digits: SHA-256 of the public key, first 8 bytes>", "signature":
//! "<base64 of 64 bytes>"}` over the manifest's exact bytes. With trusted
//! keys compiled in ([`RELEASE_KEYS`]) a signature must verify (a bad one
//! refuses the release); a release without one is offered with
//! `signature: unsigned` (a warning) until the release workflows sign;
//! without keys nothing is checked (`unchecked`). The manifest names every
//! file's SHA-256, which the installers check while writing.

use base64::Engine;
use serde::Deserialize;
use serde_json::{Value as J, json};

pub use crate::fetch::Fetch;

/// Trusted Ed25519 public keys of `release-manifest.json` signatures: slot
/// 0 the release key (keys/release-manifest-ed25519.pub.pem once it
/// exists), slot 1 reserved for rotation. Both empty: the check reports
/// `unchecked`.
pub const RELEASE_KEYS: [Option<[u8; 32]>; 2] = [None, None];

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
}

#[derive(Deserialize)]
struct ReleaseJson {
    tag_name: String,
    #[serde(default)]
    html_url: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    assets: Vec<AssetJson>,
}

#[derive(Deserialize)]
struct AssetJson {
    name: String,
    browser_download_url: String,
}

#[derive(Deserialize)]
struct ManifestJson {
    #[serde(default)]
    tag: String,
    #[serde(default)]
    version: String,
    #[serde(default)]
    boards: Vec<BoardJson>,
}

#[derive(Deserialize)]
struct BoardJson {
    id: String,
    #[serde(default)]
    app_version: Option<String>,
    files: FilesJson,
}

#[derive(Deserialize)]
struct FilesJson {
    app: Option<FileJson>,
}

#[derive(Deserialize)]
struct FileJson {
    name: String,
    size: u32,
    sha256: String,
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

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn unhex32(s: &str) -> Option<[u8; 32]> {
    let v: Option<Vec<u8>> = (0..32).map(|i| u8::from_str_radix(s.get(2 * i..2 * i + 2)?, 16).ok()).collect();
    v?.try_into().ok()
}

impl Offer {
    /// As in `updates/status`.
    pub fn to_json(&self) -> J {
        json!({
            "tag": self.tag,
            "version": self.version,
            "current": self.current,
            "newer": self.newer,
            "notes_url": self.notes_url,
            "file": {"name": self.file.name, "size": self.file.size, "sha256": hex(&self.file.sha256)},
            "signature": self.signature.as_str(),
        })
    }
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

/// `offered` is newer than `running` (dotted numbers; a pre-release is older
/// than its release; unparsable: not newer).
pub fn newer(running: &str, offered: &str) -> bool {
    let (Some((a, ap)), Some((b, bp))) = (parse_version(running), parse_version(offered)) else { return false };
    for i in 0..a.len().max(b.len()) {
        let (x, y) = (a.get(i).copied().unwrap_or(0), b.get(i).copied().unwrap_or(0));
        if x != y {
            return y > x;
        }
    }
    match (ap, bp) {
        (Some(_), None) => true,
        (Some(x), Some(y)) => y > x,
        _ => false,
    }
}

/// Checks `manifest` against its signature file (`None`: the release has
/// none) with `keys`; `Err`: a signature that does not verify, or one by a
/// key this firmware does not trust.
pub fn verify_manifest(manifest: &[u8], sig: Option<&[u8]>, keys: &[[u8; 32]]) -> Result<Signature, String> {
    if keys.is_empty() {
        return Ok(Signature::Unchecked);
    }
    let Some(sig) = sig else { return Ok(Signature::Unsigned) };
    let v: J = serde_json::from_slice(sig).map_err(|e| format!("{SIGNATURE}: {e}"))?;
    if v["alg"] != "ed25519" {
        return Err(format!("{SIGNATURE}: algorithm {} (ed25519 expected)", v["alg"]));
    }
    let raw = v["signature"]
        .as_str()
        .and_then(|s| base64::engine::general_purpose::STANDARD.decode(s).ok())
        .ok_or_else(|| format!("{SIGNATURE}: no base64 signature"))?;
    let signature = ed25519_compact::Signature::from_slice(&raw).map_err(|_| format!("{SIGNATURE}: not a 64-byte signature"))?;
    let wanted = v["key_id"].as_str();
    for key in keys {
        let id = zdef::sign::key_id(key);
        if wanted.is_some_and(|w| w != hex(&id)) {
            continue;
        }
        return match ed25519_compact::PublicKey::new(*key).verify(manifest, &signature) {
            Ok(()) => Ok(Signature::Verified(id)),
            Err(_) => Err(format!("{SIGNATURE}: the signature does not verify (key {})", hex(&id))),
        };
    }
    Err(format!("{SIGNATURE}: signed with key {}, which this firmware does not trust", wanted.unwrap_or("?")))
}

fn parse<T: for<'de> Deserialize<'de>>(what: &str, b: &[u8]) -> Result<T, String> {
    serde_json::from_slice(b).map_err(|e| format!("{what}: {e}"))
}

/// The newest release of `spec.repo` with `spec.prefix` (no draft, no
/// pre-release).
fn release(f: &dyn Fetch, spec: &Spec<'_>) -> Result<ReleaseJson, String> {
    let accept = "application/vnd.github+json";
    let latest: ReleaseJson =
        parse("releases/latest", &f.get_all(&format!("{API}/repos/{}/releases/latest", spec.repo), accept, API_MAX)?)?;
    if latest.tag_name.starts_with(spec.prefix) && !latest.draft && !latest.prerelease {
        return Ok(latest);
    }
    let list: Vec<ReleaseJson> =
        parse("releases", &f.get_all(&format!("{API}/repos/{}/releases?per_page=5", spec.repo), accept, API_MAX)?)?;
    list.into_iter()
        .find(|r| r.tag_name.starts_with(spec.prefix) && !r.draft && !r.prerelease)
        .ok_or_else(|| format!("no {}* release of {}", spec.prefix, spec.repo))
}

/// One check (see the module docs).
pub fn check(f: &dyn Fetch, spec: &Spec<'_>, keys: &[[u8; 32]]) -> Result<Offer, String> {
    let rel = release(f, spec)?;
    let asset = |name: &str| rel.assets.iter().find(|a| a.name == name).map(|a| a.browser_download_url.clone());
    let url = asset(MANIFEST).ok_or_else(|| format!("{}: no {MANIFEST}", rel.tag_name))?;
    let manifest = f.get_all(&url, "application/octet-stream", MANIFEST_MAX)?;
    let sig = match asset(SIGNATURE) {
        Some(u) => Some(f.get_all(&u, "application/octet-stream", SIG_MAX)?),
        None => None,
    };
    let signature = verify_manifest(&manifest, sig.as_deref(), keys).map_err(|e| format!("{}: {e}", rel.tag_name))?;
    let m: ManifestJson = parse(MANIFEST, &manifest)?;
    if !m.tag.is_empty() && m.tag != rel.tag_name {
        return Err(format!("{MANIFEST} of {} names {}", rel.tag_name, m.tag));
    }
    let board = m.boards.iter().find(|b| b.id == spec.board).ok_or_else(|| format!("{}: no board {}", rel.tag_name, spec.board))?;
    let app = board.files.app.as_ref().ok_or_else(|| format!("{}: no app file for {}", rel.tag_name, spec.board))?;
    let sha256 = unhex32(&app.sha256).ok_or_else(|| format!("{MANIFEST}: {}: bad sha256", app.name))?;
    let file_url = asset(&app.name).ok_or_else(|| format!("{}: no asset {}", rel.tag_name, app.name))?;
    // The release's plain version (`0.4.5`; a hub board's `app_version` is `tbr-hub-0.4.5`).
    let version = Some(m.version.clone()).filter(|v| !v.is_empty()).or_else(|| board.app_version.clone()).unwrap_or_default();
    let current = spec.current.map(str::to_string);
    let newer = current.as_deref().is_none_or(|c| newer(c, &version));
    let notes_url =
        if rel.html_url.is_empty() { format!("https://github.com/{}/releases/tag/{}", spec.repo, rel.tag_name) } else { rel.html_url.clone() };
    Ok(Offer {
        tag: rel.tag_name.clone(),
        version,
        current,
        newer,
        notes_url,
        file: File { name: app.name.clone(), url: file_url, size: app.size, sha256 },
        signature,
    })
}

#[cfg(test)]
mod tests;
