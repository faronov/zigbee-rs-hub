#!/usr/bin/env python3
"""Signs a release's `release-manifest.json` (Ed25519, OpenSSL 3).

Writes `release-manifest.json.sig` next to it, a JSON object the hub's
online update check and its updater verify (`hub_update::release::verify_manifest`):

    {"alg": "ed25519", "key_id": "<16 hex digits>", "signature": "<base64>"}

`signature` is the Ed25519 signature of the manifest's exact bytes;
`key_id` the first 8 bytes of the SHA-256 of the raw 32-byte public key
(as zdef's catalog key ids). With `--sums` the signature file's line is
appended to SHA256SUMS. The release workflows (hub-release.yml here,
ncp-release.yml in faronov/zigbee-rs) run it when their secret
RELEASE_MANIFEST_SIGNING_KEY (a PEM private key: `openssl genpkey
-algorithm ed25519`) exists.

    tools/sign-manifest.py --key key.pem --manifest dist/release-manifest.json [--sums dist/SHA256SUMS]
    tools/sign-manifest.py --verify --pubkey keys/release-manifest-ed25519.pub.pem --manifest dist/release-manifest.json
    tools/sign-manifest.py --pubkey-hex --key key.pem      # the hub's RELEASE_KEYS entry
"""

from __future__ import annotations

import argparse
import base64
import hashlib
import json
import os
import subprocess
import sys
import tempfile
from pathlib import Path

OPENSSL = os.environ.get("OPENSSL", "openssl")
SIG_SUFFIX = ".sig"


class SignError(Exception):
    pass


def _run(args: list[str], data: bytes | None = None) -> bytes:
    p = subprocess.run([OPENSSL, *args], input=data, capture_output=True)
    if p.returncode != 0:
        raise SignError(f"openssl {' '.join(args[:2])}: {p.stderr.decode(errors='replace').strip()}")
    return p.stdout


def raw_public_key(key: Path, public: bool = False) -> bytes:
    """The raw 32-byte Ed25519 public key of a PEM private (or public) key."""
    der = _run(["pkey", *(["-pubin"] if public else []), "-in", str(key), "-pubout", "-outform", "DER"])
    # SubjectPublicKeyInfo of Ed25519: a 12-byte prefix, then the key.
    if len(der) != 44 or not der.startswith(bytes.fromhex("302a300506032b6570032100")):
        raise SignError(f"{key}: not an Ed25519 key")
    return der[12:]


def key_id(raw: bytes) -> str:
    return hashlib.sha256(raw).digest()[:8].hex()


def sign(key: Path, manifest: Path) -> dict:
    sig = _run(["pkeyutl", "-sign", "-inkey", str(key), "-rawin", "-in", str(manifest)])
    if len(sig) != 64:
        raise SignError(f"openssl gave a {len(sig)}-byte signature")
    return {"alg": "ed25519", "key_id": key_id(raw_public_key(key)), "signature": base64.b64encode(sig).decode()}


def verify(pubkey: Path, manifest: Path, sigfile: Path) -> str:
    """The key id of a valid signature; raises otherwise."""
    s = json.loads(sigfile.read_text())
    if s.get("alg") != "ed25519":
        raise SignError(f"{sigfile}: algorithm {s.get('alg')}")
    raw = raw_public_key(pubkey, public=True)
    if s.get("key_id") != key_id(raw):
        raise SignError(f"{sigfile}: key {s.get('key_id')}, not {key_id(raw)}")
    with tempfile.TemporaryDirectory() as d:
        sig = Path(d, "sig")
        sig.write_bytes(base64.b64decode(s["signature"]))
        try:
            _run(["pkeyutl", "-verify", "-pubin", "-inkey", str(pubkey), "-rawin", "-in", str(manifest), "-sigfile", str(sig)])
        except SignError as e:
            raise SignError(f"{sigfile}: the signature does not verify") from e
    return s["key_id"]


def main() -> int:
    p = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    p.add_argument("--manifest", type=Path)
    p.add_argument("--key", type=Path, help="PEM Ed25519 private key")
    p.add_argument("--sums", type=Path, help="SHA256SUMS to append the signature's line to")
    p.add_argument("--verify", action="store_true")
    p.add_argument("--pubkey", type=Path, help="PEM Ed25519 public key (--verify)")
    p.add_argument("--pubkey-hex", action="store_true", help="print the raw public key of --key as hex")
    a = p.parse_args()
    try:
        if a.pubkey_hex:
            print(raw_public_key(a.key).hex())
            return 0
        if a.manifest is None:
            p.error("--manifest is required")
        sigfile = a.manifest.with_name(a.manifest.name + SIG_SUFFIX)
        if a.verify:
            print(f"{sigfile}: verified, key {verify(a.pubkey, a.manifest, sigfile)}")
            return 0
        s = sign(a.key, a.manifest)
        sigfile.write_text(json.dumps(s) + "\n")
        if a.sums:
            digest = hashlib.sha256(sigfile.read_bytes()).hexdigest()
            lines = [l for l in a.sums.read_text().splitlines() if not l.endswith(f"  {sigfile.name}")]
            lines.append(f"{digest}  {sigfile.name}")
            a.sums.write_text("".join(f"{l}\n" for l in sorted(lines, key=lambda l: l.split("  ", 1)[-1])))
        print(f"{sigfile}: key {s['key_id']}")
        return 0
    except SignError as e:
        print(f"error: {e}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    sys.exit(main())
