"""One zigbee-rs revision in every Cargo.toml and Cargo.lock of the repository.

firmware/s31hub and fuzz/ are workspaces of their own, with the hub's crates as
path dependencies: a pin moved in the root workspace alone left the ESP32-S31
image unbuildable (#519), and a pull request does not build that image for a
change elsewhere.
"""

from __future__ import annotations

import re
import subprocess
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
# A git dependency or a lock file's source: its revision, empty when it names none.
PIN = re.compile(r'git(?: = "|\+)https://github\.com/faronov/zigbee-rs(?![\w-])(?:\.git)?/*(?:(?:\?rev=|", rev = ")([0-9a-f]+))?')


def pins(text: str) -> set[str]:
    return set(PIN.findall(text))


class ZigbeeRsPin(unittest.TestCase):
    def test_one_revision_everywhere(self) -> None:
        files = subprocess.run(
            ["git", "ls-files", "*Cargo.toml", "*Cargo.lock"], cwd=ROOT, check=True, capture_output=True, text=True
        ).stdout.split()
        found = {f: p for f in files if (p := pins((ROOT / f).read_text()))}
        self.assertIn("firmware/s31hub/Cargo.lock", found)
        root = found["Cargo.toml"]
        self.assertEqual(len(root), 1, root)
        behind = {f: p for f, p in found.items() if p != root}
        self.assertEqual(behind, {}, f"not at the root workspace's zigbee-rs revision {root}: move the pin there too, "
                         "then `cargo metadata` in that directory for its Cargo.lock")

    def test_it_finds_a_pin_left_behind(self) -> None:
        a, b = "a" * 40, "b" * 40
        self.assertEqual(pins(f'x = {{ git = "https://github.com/faronov/zigbee-rs", rev = "{a}" }}'), {a})
        self.assertEqual(pins(f'x = {{ git = "https://github.com/faronov/zigbee-rs//", rev = "{b}" }}'), {b})
        self.assertEqual(pins(f'source = "git+https://github.com/faronov/zigbee-rs?rev={a}#{a}"'), {a})
        self.assertEqual(pins('x = { git = "https://github.com/faronov/zigbee-rs", branch = "master" }'), {""})
        self.assertEqual(pins('repository = "https://github.com/faronov/zigbee-rs-hub"'), set())


if __name__ == "__main__":
    unittest.main()
