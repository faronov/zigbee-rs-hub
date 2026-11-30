import hashlib
import importlib.util
import json
import pathlib
import shutil
import subprocess
import tempfile
import unittest

spec = importlib.util.spec_from_file_location("sign_manifest", pathlib.Path(__file__).with_name("sign-manifest.py"))
sm = importlib.util.module_from_spec(spec)
spec.loader.exec_module(sm)


def openssl_has_ed25519() -> bool:
    if shutil.which(sm.OPENSSL) is None:
        return False
    p = subprocess.run([sm.OPENSSL, "genpkey", "-algorithm", "ed25519"], capture_output=True)
    return p.returncode == 0 and b"PRIVATE KEY" in p.stdout


@unittest.skipUnless(openssl_has_ed25519(), "OpenSSL with Ed25519 (3.x) needed")
class SignManifestTest(unittest.TestCase):
    def setUp(self):
        self.dir = pathlib.Path(tempfile.mkdtemp())
        self.key = self.dir / "key.pem"
        subprocess.run([sm.OPENSSL, "genpkey", "-algorithm", "ed25519", "-out", str(self.key)], check=True)
        self.pub = self.dir / "pub.pem"
        subprocess.run([sm.OPENSSL, "pkey", "-in", str(self.key), "-pubout", "-out", str(self.pub)], check=True)
        self.manifest = self.dir / "release-manifest.json"
        self.manifest.write_text(json.dumps({"tag": "hub-v9.9.9", "boards": []}, indent=2) + "\n")
        self.sums = self.dir / "SHA256SUMS"
        self.sums.write_text("00  a.bin\n11  z.bin\n")

    def tearDown(self):
        shutil.rmtree(self.dir)

    def test_signs_verifies_and_lists_the_signature(self):
        s = sm.sign(self.key, self.manifest)
        raw = sm.raw_public_key(self.key)
        self.assertEqual(len(raw), 32)
        self.assertEqual(s["key_id"], hashlib.sha256(raw).digest()[:8].hex())
        self.assertEqual(s["alg"], "ed25519")
        sig = self.dir / "release-manifest.json.sig"
        sig.write_text(json.dumps(s))
        self.assertEqual(sm.verify(self.pub, self.manifest, sig), s["key_id"])
        # Any change of the manifest breaks it.
        self.manifest.write_text(self.manifest.read_text().replace("9.9.9", "9.9.8"))
        with self.assertRaises(sm.SignError):
            sm.verify(self.pub, self.manifest, sig)

    def test_cli_appends_the_sums_line_in_order(self):
        script = pathlib.Path(__file__).with_name("sign-manifest.py")
        for _ in range(2):
            subprocess.run(["python3", str(script), "--key", str(self.key), "--manifest", str(self.manifest), "--sums", str(self.sums)], check=True, capture_output=True)
        lines = self.sums.read_text().splitlines()
        self.assertEqual([l.split("  ")[1] for l in lines], ["a.bin", "release-manifest.json.sig", "z.bin"])
        sig = self.dir / "release-manifest.json.sig"
        self.assertEqual(lines[1].split("  ")[0], hashlib.sha256(sig.read_bytes()).hexdigest())

    def test_a_key_of_another_type_is_refused(self):
        rsa = self.dir / "rsa.pem"
        subprocess.run([sm.OPENSSL, "genpkey", "-algorithm", "rsa", "-pkeyopt", "rsa_keygen_bits:1024", "-out", str(rsa)], check=True, capture_output=True)
        with self.assertRaises(sm.SignError):
            sm.raw_public_key(rsa)


if __name__ == "__main__":
    unittest.main()
