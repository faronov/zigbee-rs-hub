//! Signed image statements: one small signed text per release file, for
//! the updaters that cannot hold a whole `release-manifest.json` (44 KB for
//! hub 0.5.0, more than a WebSocket frame of the ESP hubs) but must still
//! check an upload against the release keys compiled in
//! ([`crate::release::RELEASE_KEYS`]): the hub's own A/B update
//! (`firmware/begin`) and its NCP updaters (`ncp/update/begin`: the
//! Thread BR board's H2, the Dongle Max's MG24, the lite edition's TI
//! radio). docs/release-signing.md has the design.
//!
//! The release workflows sign, with the key that signs the manifest, one
//! statement per file the manifest lists (`tools/sign-manifest.py
//! --images`), and publish them as [`ASSET`]:
//!
//! ```text
//! zigbee-rs-release-image 1
//! repository faronov/zigbee-rs
//! tag ncp-v0.1.8
//! board thread-br-h2-ncp
//! role app
//! name zrhp-ncp-h2-br-0.1.8-app.bin
//! size 760160
//! sha256 38f8d840e5deaf3e6e95c9eef02197766722b11ec95ead53981e61f35fc7d931
//! ```
//!
//! Exactly these eight lines, in this order, each ending in `\n`; values
//! without spaces (`-`: a file of no board). The signature is the detached
//! object of the manifest's (`{"alg": "ed25519", "key_id", "signature"}`)
//! over the statement's bytes. A client (Home Assistant, the hub's web UI)
//! sends the statement and its signature with the upload's first request;
//! the updater checks them ([`Provenance::check`]) before it writes
//! anything and the upload's SHA-256 against the statement at the end
//! ([`Provenance::finish`]). An upload without a statement stays possible
//! (the offline and local recovery path): it is labelled
//! [`Authenticity::Local`], never `verified`.

use crate::release::{key_id, verify_detached};
use crate::{hex, unhex32};

/// The release asset with the statements of every file.
pub const ASSET: &str = "image-signatures.json";
/// A statement's first line.
pub const MAGIC: &str = "zigbee-rs-release-image 1";
/// Longest statement accepted.
pub const MAX_LEN: usize = 1024;
/// The board of a file of no board (`extra_files`).
pub const NO_BOARD: &str = "-";

/// What a statement says about one release file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Statement {
    /// `owner/name` of the release's repository.
    pub repository: String,
    /// The release's tag (`hub-v0.6.0`, `ncp-v0.1.8`).
    pub tag: String,
    /// The manifest's board (or image) id of the file ([`NO_BOARD`]: none).
    pub board: String,
    /// The file's role there (`app`, `bootloader`, `file`, `bin`, ...).
    pub role: String,
    /// Asset name.
    pub name: String,
    /// Size in bytes.
    pub size: u32,
    /// SHA-256.
    pub sha256: [u8; 32],
}

fn value_ok(v: &str) -> bool {
    !v.is_empty()
        && v.len() <= 200
        && v.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._+/-".contains(&b))
}

impl Statement {
    /// The statement's text (what is signed).
    pub fn text(&self) -> String {
        format!(
            "{MAGIC}\nrepository {}\ntag {}\nboard {}\nrole {}\nname {}\nsize {}\nsha256 {}\n",
            self.repository,
            self.tag,
            self.board,
            self.role,
            self.name,
            self.size,
            hex(&self.sha256)
        )
    }

    /// Reads a statement's text; anything else than the eight lines in
    /// their order is refused.
    pub fn parse(text: &str) -> Result<Statement, String> {
        if text.len() > MAX_LEN {
            return Err(format!("statement of {} B (at most {MAX_LEN})", text.len()));
        }
        let body = text
            .strip_suffix('\n')
            .ok_or("statement: no final newline")?;
        let mut lines = body.split('\n');
        if lines.next() != Some(MAGIC) {
            return Err(format!("statement: not a {MAGIC:?}"));
        }
        let mut field = |key: &str| -> Result<String, String> {
            let line = lines.next().ok_or_else(|| format!("statement: no {key}"))?;
            let v = line
                .strip_prefix(key)
                .and_then(|r| r.strip_prefix(' '))
                .ok_or_else(|| format!("statement: {key} expected, got {line:?}"))?;
            if !value_ok(v) {
                return Err(format!("statement: bad {key} {v:?}"));
            }
            Ok(v.to_string())
        };
        let s = Statement {
            repository: field("repository")?,
            tag: field("tag")?,
            board: field("board")?,
            role: field("role")?,
            name: field("name")?,
            size: field("size")?
                .parse()
                .map_err(|_| "statement: bad size".to_string())?,
            sha256: unhex32(&field("sha256")?).ok_or("statement: bad sha256")?,
        };
        if lines.next().is_some() {
            return Err("statement: more than eight lines".into());
        }
        // Canonical only: one text per statement (no leading zeros, lowercase hex).
        if s.text() != text {
            return Err("statement: not in its canonical form".into());
        }
        Ok(s)
    }
}

/// What an updater accepts a statement for.
#[derive(Debug, Clone, Copy)]
pub struct Expect<'a> {
    /// The repository (`faronov/zigbee-rs-hub`, `faronov/zigbee-rs`).
    pub repository: &'a str,
    /// Tag prefix (`hub-v`, `ncp-v`).
    pub prefix: &'a str,
    /// Board ids this updater installs.
    pub boards: &'a [&'a str],
    /// File roles it takes here.
    pub roles: &'a [&'a str],
}

/// Where an upload came from, as far as this firmware can tell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Authenticity {
    /// A statement of this file, signed with a release key this firmware
    /// trusts: the release's own file.
    Verified {
        /// The release.
        tag: String,
        /// The key that signed it.
        key_id: [u8; 8],
    },
    /// A statement came, but this firmware has no release key: not checked.
    Unchecked {
        /// The release it names.
        tag: String,
    },
    /// No statement: a local upload, authorized by the API token, of a
    /// file nothing vouches for (the offline and recovery path).
    Local,
}

impl Authenticity {
    /// As in the API (`authenticity`).
    pub fn as_str(&self) -> &'static str {
        match self {
            Authenticity::Verified { .. } => "verified",
            Authenticity::Unchecked { .. } => "unchecked",
            Authenticity::Local => "unauthenticated",
        }
    }

    /// The release named, if any.
    pub fn tag(&self) -> Option<&str> {
        match self {
            Authenticity::Verified { tag, .. } | Authenticity::Unchecked { tag } => Some(tag),
            Authenticity::Local => None,
        }
    }

    /// The signing key's id, when verified.
    pub fn key_id(&self) -> Option<String> {
        match self {
            Authenticity::Verified { key_id, .. } => Some(hex(key_id)),
            _ => None,
        }
    }

    /// One line for logs and status texts.
    pub fn text(&self) -> String {
        match self {
            Authenticity::Verified { tag, key_id } => {
                format!("verified: {tag}, release key {}", hex(key_id))
            }
            Authenticity::Unchecked { tag } => {
                format!("unchecked: names {tag}, but this firmware has no release key")
            }
            Authenticity::Local => {
                "unauthenticated: a local upload no release statement vouches for".into()
            }
        }
    }
}

/// An upload's statement, checked at its start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Provenance {
    claim: Option<(Statement, Option<[u8; 8]>)>,
}

impl Provenance {
    /// No statement: a local upload.
    pub const LOCAL: Provenance = Provenance { claim: None };

    /// Checks `text` (a statement) and `sig` (its detached signature
    /// object) against `keys` and `expect`, for an upload of `size` bytes
    /// (and `sha256`, when the client announced it). With `keys` empty
    /// nothing can be checked: [`Authenticity::Unchecked`] at the end.
    pub fn check(
        text: &str,
        sig: &[u8],
        keys: &[[u8; 32]],
        expect: &Expect<'_>,
        size: u32,
        sha256: Option<[u8; 32]>,
    ) -> Result<Provenance, String> {
        let s = Statement::parse(text)?;
        let id = if keys.is_empty() {
            None
        } else {
            Some(verify_detached(
                text.as_bytes(),
                sig,
                keys,
                "release statement",
            )?)
        };
        if s.repository != expect.repository || !s.tag.starts_with(expect.prefix) {
            return Err(format!(
                "release statement of {} {}: this updater takes {}* releases of {}",
                s.repository, s.tag, expect.prefix, expect.repository
            ));
        }
        if !expect.boards.contains(&s.board.as_str()) {
            return Err(format!(
                "release statement for board {}: this updater installs {}",
                s.board,
                expect.boards.join(", ")
            ));
        }
        if !expect.roles.contains(&s.role.as_str()) {
            return Err(format!(
                "release statement for the {} file {}: {} expected here",
                s.role,
                s.name,
                expect.roles.join(" or ")
            ));
        }
        if s.size != size {
            return Err(format!(
                "release statement: {} is {} B, the upload {size} B",
                s.name, s.size
            ));
        }
        if sha256.is_some_and(|h| h != s.sha256) {
            return Err(format!(
                "release statement: the upload's announced SHA-256 is not the one of {}",
                s.name
            ));
        }
        Ok(Provenance {
            claim: Some((s, id)),
        })
    }

    /// A file whose size and SHA-256 `s` names, from a release manifest
    /// that verified with the release key `key_id` (`None`: this firmware
    /// has no release key, [`Authenticity::Unchecked`]): the updater's own
    /// download, where the manifest is the statement.
    pub fn vouched(s: Statement, key_id: Option<[u8; 8]>) -> Provenance {
        Provenance {
            claim: Some((s, key_id)),
        }
    }

    /// The statement, if any.
    pub fn statement(&self) -> Option<&Statement> {
        self.claim.as_ref().map(|(s, _)| s)
    }

    /// The SHA-256 the statement names (the upload must have it).
    pub fn sha256(&self) -> Option<[u8; 32]> {
        self.statement().map(|s| s.sha256)
    }

    /// The upload ended with `size` bytes of `sha256`: its authenticity, or
    /// `Err` when it is not the file the statement names.
    pub fn finish(&self, size: u32, sha256: &[u8; 32]) -> Result<Authenticity, String> {
        let Some((s, id)) = &self.claim else {
            return Ok(Authenticity::Local);
        };
        if s.size != size || s.sha256 != *sha256 {
            return Err(format!(
                "the upload is not {} of {} (its SHA-256 or size differs from the release statement)",
                s.name, s.tag
            ));
        }
        Ok(match id {
            Some(key_id) => Authenticity::Verified {
                tag: s.tag.clone(),
                key_id: *key_id,
            },
            None => Authenticity::Unchecked { tag: s.tag.clone() },
        })
    }

    /// What [`Provenance::finish`] gives for the statement's own file.
    pub fn expected(&self) -> Authenticity {
        match &self.claim {
            None => Authenticity::Local,
            Some((s, Some(id))) => Authenticity::Verified {
                tag: s.tag.clone(),
                key_id: *id,
            },
            Some((s, None)) => Authenticity::Unchecked { tag: s.tag.clone() },
        }
    }
}

/// The ids (hex) of `keys`.
pub fn key_ids(keys: &[[u8; 32]]) -> Vec<String> {
    keys.iter().map(|k| hex(&key_id(k))).collect()
}

#[cfg(test)]
mod tests;
