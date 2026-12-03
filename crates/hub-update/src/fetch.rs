//! Downloads: an HTTPS client the platform supplies ([`Fetch`]; on the
//! ESP hubs `zrh_espupdate::https::Https`: a certificate bundle, redirects
//! followed, e.g. a GitHub release asset to
//! `release-assets.githubusercontent.com`) and [`download`], which streams
//! a file into a sink in fixed-size pieces with a size cap and its SHA-256
//! computed on the fly, then checks the size and digest.
//!
//! Users: the hub's online update (the release manifest, the NCP's file
//! into RAM), the updater (safeboot: the hub's image into its app slot),
//! and the catalog's own download (`hub_app::catalog::sync`: its signed
//! manifest and shards into RAM, a bank into the inactive slot, resumed
//! with [`Fetch::get_from`]): the manifest names each file's size and
//! SHA-256, the file goes into staging, and the caller activates it only
//! after both matched.

use sha2::{Digest, Sha256};

/// An HTTPS client (the platform's): GET with redirects followed.
pub trait Fetch {
    /// GETs `url` (`accept`: the Accept header); the body goes to `sink`
    /// in the pieces it arrives in (an error from it ends the transfer);
    /// more than `max` bytes (by the Content-Length or as they arrive) is
    /// an error. The body's length.
    fn get(
        &self,
        url: &str,
        accept: &str,
        max: u64,
        sink: &mut dyn FnMut(&[u8]) -> Result<(), String>,
    ) -> Result<u64, String>;

    /// GETs `url` from byte `from` on (a resumed download): the body
    /// from there goes to `sink`, at most `max` bytes of it. A client
    /// that can sends `Range: bytes=from-` and takes a 206; this default
    /// (and a server that answers the whole file, 200) reads the first
    /// `from` bytes and drops them. The bytes after `from`.
    fn get_from(
        &self,
        url: &str,
        accept: &str,
        from: u64,
        max: u64,
        sink: &mut dyn FnMut(&[u8]) -> Result<(), String>,
    ) -> Result<u64, String> {
        let mut skip = from;
        let n = self.get(url, accept, from.saturating_add(max), &mut |b| {
            let drop = skip.min(b.len() as u64) as usize;
            skip -= drop as u64;
            if drop < b.len() {
                sink(&b[drop..])
            } else {
                Ok(())
            }
        })?;
        Ok(n.saturating_sub(from))
    }

    /// Whether a download may start now (the caller asks before it starts
    /// the thread that downloads): a platform short of memory says why not.
    /// The ESP hubs load their pinned roots here.
    fn ready(&self) -> Result<(), String> {
        Ok(())
    }

    /// The thread that downloaded ends (called on it): what the platform
    /// held for the downloads goes (the ESP hubs free their parsed roots).
    fn finished(&self) {}

    /// The whole body (at most `max` bytes), for small files (an API
    /// answer, a manifest).
    fn get_all(&self, url: &str, accept: &str, max: u64) -> Result<Vec<u8>, String> {
        let mut v = Vec::new();
        self.get(url, accept, max, &mut |b| {
            v.extend_from_slice(b);
            Ok(())
        })?;
        Ok(v)
    }
}

/// Where [`download`] puts a file: `(offset, bytes)`; an error ends the
/// transfer.
pub type PieceSink<'a> = dyn FnMut(u64, &[u8]) -> Result<(), String> + 'a;

/// What a [`download`] must be.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Expect {
    /// The exact size (a manifest's); also the cap.
    pub size: Option<u64>,
    /// The cap without an exact size.
    pub max: u64,
    /// The SHA-256 (a manifest's).
    pub sha256: Option<[u8; 32]>,
}

impl Expect {
    /// A file a manifest describes: exactly `size` bytes with `sha256`.
    pub fn exact(size: u64, sha256: [u8; 32]) -> Self {
        Self {
            size: Some(size),
            max: size,
            sha256: Some(sha256),
        }
    }

    fn cap(&self) -> u64 {
        self.size.unwrap_or(self.max)
    }
}

/// A finished [`download`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Downloaded {
    /// Bytes.
    pub size: u64,
    /// Their SHA-256.
    pub sha256: [u8; 32],
}

/// Streams `url` into `sink` as `(offset, bytes)` pieces of exactly
/// `piece` bytes (the last one may be shorter), the shape of
/// `firmware/chunk`, `catalog/upload_chunk` and flash writes, hashing them
/// as they pass. Bytes beyond the cap of `expect` end the transfer before
/// the sink sees them; at the end the size and the SHA-256 are checked.
///
/// The sink sees every byte before the digest is known: it writes to
/// staging (an inactive app slot or catalog bank, RAM), and the caller
/// commits only on `Ok` and discards on `Err`.
pub fn download(
    f: &dyn Fetch,
    url: &str,
    accept: &str,
    expect: &Expect,
    piece: usize,
    sink: &mut PieceSink<'_>,
) -> Result<Downloaded, String> {
    assert!(piece > 0, "download: piece of 0 bytes");
    let cap = expect.cap();
    let mut buf: Vec<u8> = Vec::with_capacity(piece.min(cap as usize).max(1));
    let mut sha = Sha256::new();
    let mut at = 0u64;
    let mut seen = 0u64;
    f.get(url, accept, cap, &mut |mut b: &[u8]| {
        seen += b.len() as u64;
        if seen > cap {
            return Err(format!("{url}: more than {cap} B"));
        }
        while !b.is_empty() {
            let n = (piece - buf.len()).min(b.len());
            buf.extend_from_slice(&b[..n]);
            b = &b[n..];
            if buf.len() == piece {
                sha.update(&buf);
                sink(at, &buf)?;
                at += piece as u64;
                buf.clear();
            }
        }
        Ok(())
    })?;
    if !buf.is_empty() {
        sha.update(&buf);
        sink(at, &buf)?;
        at += buf.len() as u64;
    }
    if let Some(size) = expect.size
        && at != size
    {
        return Err(format!("{url}: {at} of {size} B"));
    }
    let sha256: [u8; 32] = sha.finalize().into();
    if expect.sha256.is_some_and(|want| want != sha256) {
        return Err(format!("{url}: the SHA-256 differs from the manifest's"));
    }
    Ok(Downloaded { size: at, sha256 })
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    /// Answers from memory in pieces of `step` bytes, as a server would,
    /// enforcing `max` as it arrives (no Content-Length).
    struct Fake {
        files: HashMap<&'static str, Vec<u8>>,
        step: usize,
    }

    impl Fetch for Fake {
        fn get(
            &self,
            url: &str,
            _accept: &str,
            max: u64,
            sink: &mut dyn FnMut(&[u8]) -> Result<(), String>,
        ) -> Result<u64, String> {
            let body = self
                .files
                .get(url)
                .ok_or_else(|| format!("{url}: HTTP 404"))?;
            let mut n = 0u64;
            for c in body.chunks(self.step) {
                n += c.len() as u64;
                if n > max {
                    return Err(format!("{url}: more than {max} B"));
                }
                sink(c)?;
            }
            Ok(n)
        }
    }

    fn data(len: usize) -> Vec<u8> {
        (0..len).map(|i| (i * 7 % 251) as u8).collect()
    }

    fn fake(body: Vec<u8>, step: usize) -> Fake {
        Fake {
            files: HashMap::from([("u", body)]),
            step,
        }
    }

    /// A download's result, the pieces the sink got (offset, length) and
    /// the bytes.
    struct Run {
        r: Result<Downloaded, String>,
        pieces: Vec<(u64, usize)>,
        out: Vec<u8>,
    }

    fn run(f: &Fake, expect: &Expect, piece: usize) -> Run {
        let (mut pieces, mut out) = (Vec::new(), Vec::new());
        let r = download(f, "u", "*/*", expect, piece, &mut |at, b| {
            pieces.push((at, b.len()));
            out.extend_from_slice(b);
            Ok(())
        });
        Run { r, pieces, out }
    }

    #[test]
    fn a_file_arrives_in_whole_pieces_and_is_checked() {
        let body = data(10_000);
        let sha: [u8; 32] = Sha256::digest(&body).into();
        // The network's pieces (1000 B) are not the sink's (4096 B).
        let Run { r, pieces, out } =
            run(&fake(body.clone(), 1000), &Expect::exact(10_000, sha), 4096);
        assert_eq!(
            r,
            Ok(Downloaded {
                size: 10_000,
                sha256: sha
            })
        );
        assert_eq!(pieces, [(0, 4096), (4096, 4096), (8192, 1808)]);
        assert_eq!(out, body);
        // Without a size or digest: the cap only; the digest reported.
        let r = run(
            &fake(body, 333),
            &Expect {
                size: None,
                max: 20_000,
                sha256: None,
            },
            4096,
        )
        .r;
        assert_eq!(r.unwrap().sha256, sha);
    }

    #[test]
    fn a_wrong_digest_or_size_is_refused() {
        let body = data(5000);
        let sha: [u8; 32] = Sha256::digest(&body).into();
        let Run { r, out, .. } = run(
            &fake(body.clone(), 1000),
            &Expect::exact(5000, [0; 32]),
            4096,
        );
        assert!(r.unwrap_err().contains("SHA-256"));
        assert_eq!(out.len(), 5000, "the sink saw it all: the caller discards");
        // Short.
        let r = run(
            &fake(body[..4000].to_vec(), 1000),
            &Expect::exact(5000, sha),
            4096,
        )
        .r;
        assert!(r.unwrap_err().contains("4000 of 5000 B"));
    }

    #[test]
    fn a_resumed_get_skips_what_the_server_sends_again() {
        let body = data(9000);
        let f = fake(body.clone(), 1000);
        let mut out = Vec::new();
        let n = f
            .get_from("u", "*/*", 4096, 10_000, &mut |b| {
                out.extend_from_slice(b);
                Ok(())
            })
            .unwrap();
        assert_eq!((n, &out[..]), (9000 - 4096, &body[4096..]));
        // The cap counts from `from`.
        let r = f.get_from("u", "*/*", 1000, 100, &mut |_| Ok(()));
        assert!(r.unwrap_err().contains("more than 1100 B"));
    }

    #[test]
    fn bytes_beyond_the_cap_never_reach_the_sink() {
        let body = data(9000);
        // A server that ignores the cap: the transfer ends at it.
        let lax = |b: Vec<u8>| Fake {
            files: HashMap::from([("u", b)]),
            step: 1000,
        };
        struct Lax(Fake);
        impl Fetch for Lax {
            fn get(
                &self,
                url: &str,
                a: &str,
                _max: u64,
                sink: &mut dyn FnMut(&[u8]) -> Result<(), String>,
            ) -> Result<u64, String> {
                self.0.get(url, a, u64::MAX, sink)
            }
        }
        let (mut out, f) = (Vec::new(), Lax(lax(body.clone())));
        let r = download(
            &f,
            "u",
            "*/*",
            &Expect {
                size: Some(5000),
                max: 0,
                sha256: None,
            },
            4096,
            &mut |_, b| {
                out.extend_from_slice(b);
                Ok(())
            },
        );
        assert!(r.unwrap_err().contains("more than 5000 B"));
        assert!(out.len() <= 5000, "{}", out.len());
        // The sink's error ends the transfer.
        let r = download(
            &lax(body),
            "u",
            "*/*",
            &Expect {
                size: None,
                max: 9000,
                sha256: None,
            },
            4096,
            &mut |at, _| {
                if at > 0 {
                    Err("flash full".into())
                } else {
                    Ok(())
                }
            },
        );
        assert_eq!(r.unwrap_err(), "flash full");
    }
}
