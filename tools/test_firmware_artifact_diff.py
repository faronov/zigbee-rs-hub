from __future__ import annotations

import importlib.util
from pathlib import Path
import struct
import tempfile
import unittest


spec = importlib.util.spec_from_file_location("artifact_diff", Path(__file__).with_name("firmware-artifact-diff.py"))
diff = importlib.util.module_from_spec(spec)
spec.loader.exec_module(diff)

COMMIT_A = b"db0adc08c6a4443aa4ab4c90ce1dd71bb9aa7b2e"
COMMIT_B = b"eeeddad6bbf3e3671fa411c7a1d0c5e2f0d4b6a1"


def appdesc(time: bytes = b"19:18:43", date: bytes = b"Dec  9 2026", version: bytes = b"zrh-gw90-0.6.0") -> bytes:
    d = bytearray(256)
    d[0:4] = struct.pack("<I", 0xABCD5432)
    d[0x10 : 0x10 + len(version)] = version
    d[0x50 : 0x50 + len(time)] = time
    d[0x60 : 0x60 + len(date)] = date
    return bytes(d)


def rodata(commit: bytes = COMMIT_A, message: bytes = b"NCP lines not configured", table: bytes = b"\x01\x02\x03\x04") -> bytes:
    return b"\x00" * 16 + message + commit + b"\x00" * 8 + table + b"\x00" * 16


def make_elf(sections: list[tuple[str, bytes | int]]) -> bytes:
    """A little-endian ELF32 with these allocated sections (an int: NOBITS
    of that size) and its section name table."""
    names = b"\0"
    offsets = []
    for name, _ in sections + [(".shstrtab", b"")]:
        offsets.append(len(names))
        names += name.encode() + b"\0"
    body = b""
    placed = []
    data_start = 52
    for (name, data), name_off in zip(sections, offsets):
        if isinstance(data, int):
            placed.append((name_off, 8, 0x2, data_start + len(body), data))
        else:
            placed.append((name_off, 1, 0x2 | 0x4, data_start + len(body), len(data)))
            body += data
    placed.append((offsets[-1], 3, 0, data_start + len(body), len(names)))
    body += names
    shoff = data_start + len(body)
    header = bytearray(52)
    header[0:4] = b"\x7fELF"
    header[4], header[5], header[6] = 1, 1, 1
    struct.pack_into("<HHI", header, 16, 2, 94, 1)
    struct.pack_into("<I", header, 0x20, shoff)
    struct.pack_into("<HHHHHH", header, 0x28, 52, 0, 0, 40, len(placed) + 1, len(placed))
    shdrs = b"\0" * 40
    for name_off, kind, flags, off, size in placed:
        shdrs += struct.pack("<IIIIIIIIII", name_off, kind, flags, 0, off, size, 0, 0, 1, 0)
    return bytes(header) + body + shdrs


def image(**kw) -> bytes:
    return make_elf(
        [
            (".flash.appdesc", appdesc(**{k: v for k, v in kw.items() if k in ("time", "date", "version")})),
            (".flash.rodata", rodata(**{k: v for k, v in kw.items() if k in ("commit", "message", "table")})),
            (".flash.text", kw.get("text", b"\x36\x41\x00\x1d\xf0" * 8)),
            (".dram0.bss", kw.get("bss", 0x400)),
        ]
    )


class FirmwareArtifactDiffTests(unittest.TestCase):
    def run_dirs(self, base: dict[str, bytes], new: dict[str, bytes]) -> int:
        with tempfile.TemporaryDirectory() as t:
            for side, files in (("base", base), ("new", new)):
                for rel, data in files.items():
                    p = Path(t, side, rel)
                    p.parent.mkdir(parents=True, exist_ok=True)
                    p.write_bytes(data)
            import contextlib, io

            with contextlib.redirect_stdout(io.StringIO()), contextlib.redirect_stderr(io.StringIO()):
                return diff.main([str(Path(t, "base")), str(Path(t, "new"))])

    def test_sections_are_read_from_the_elf(self):
        s = diff.elf_sections(image())
        self.assertEqual(sorted(s), [".dram0.bss", ".flash.appdesc", ".flash.rodata", ".flash.text"])
        self.assertEqual(s[".dram0.bss"], 0x400)
        self.assertEqual(s[".flash.appdesc"][0x50:0x58], b"19:18:43")

    def test_build_time_and_commit_hash_are_stamps(self):
        changes, stamps = diff.compare_elf(image(), image(time=b"22:21:07", date=b"Dec 10 2026", commit=COMMIT_B))
        self.assertEqual(changes, [])
        self.assertEqual(len(stamps), 3)
        self.assertEqual(self.run_dirs({"gw90/zrh-gw90.elf": image()}, {"gw90/zrh-gw90.elf": image(commit=COMMIT_B)}), 0)

    def test_code_data_and_size_changes_are_changes(self):
        cases = [
            image(text=b"\x36\x41\x00\x1d\xf1" * 8),  # one instruction
            image(table=b"\x01\x02\x03\x05"),  # a constant (e.g. a pin number)
            image(message=b"NCP lines not configurex"),  # text next to the hash, not in it
            image(version=b"zrh-gw90-0.6.1"),  # the app version is not a stamp
            image(bss=0x408),  # a NOBITS size
        ]
        for new in cases:
            changes, _ = diff.compare_elf(image(), new)
            self.assertTrue(changes, new)
        grown = make_elf([(".flash.appdesc", appdesc()), (".flash.rodata", rodata() + b"\0" * 4)])
        self.assertTrue(any("size" in c for c in diff.compare_elf(make_elf([(".flash.appdesc", appdesc()), (".flash.rodata", rodata())]), grown)[0]))
        gone = make_elf([(".flash.appdesc", appdesc())])
        self.assertTrue(any("only in base" in c for c in diff.compare_elf(image(), gone)[0]))
        self.assertEqual(self.run_dirs({"x/fw": image()}, {"x/fw": cases[0]}), 1)

    def test_tables_must_be_identical_and_bootloaders_are_not_compared(self):
        same = {"a/x-partitions.bin": b"\xaa\x50" + b"\xff" * 30, "a/x-otadata.bin": b"\x01" * 32, "a/x-bootloader.bin": b"one"}
        new = dict(same, **{"a/x-bootloader.bin": b"two"})
        self.assertEqual(self.run_dirs(same, new), 0)
        self.assertEqual(self.run_dirs(same, dict(new, **{"a/x-partitions.bin": b"\xaa\x50" + b"\xfe" * 30})), 1)

    def test_app_images_must_keep_their_size(self):
        self.assertEqual(self.run_dirs({"a/x-app.bin": b"\xe9" * 64}, {"a/x-app.bin": b"\xe9" * 60 + b"\x00" * 4}), 0)
        self.assertEqual(self.run_dirs({"a/x-app.bin": b"\xe9" * 64}, {"a/x-app.bin": b"\xe9" * 68}), 1)

    def test_image_header_settings_are_compared_in_apps_updaters_and_bootloaders(self):
        def header(mode=2, size_freq=0x40, chip=0, min_rev=b"\x00\x2c\x01"):
            h = bytearray(24)
            h[0], h[1], h[2], h[3] = 0xE9, 5, mode, size_freq
            h[12:14] = struct.pack("<H", chip)
            h[14:17] = min_rev
            return bytes(h)

        body = b"\x11" * 40
        for name in ("a/x-app.bin", "a/zrh-safeboot-0.2.0-gw90.bin", "a/x-bootloader.bin"):
            with self.subTest(name=name):
                base = {name: header() + body}
                # Other bytes (stamps, checksums; a bootloader's build time) are no change.
                self.assertEqual(self.run_dirs(base, {name: header() + b"\x22" * 40}), 0)
                self.assertEqual(self.run_dirs(base, {name: header(mode=3) + body}), 1)  # QIO, not DIO
                self.assertEqual(self.run_dirs(base, {name: header(size_freq=0x20) + body}), 1)  # 4 MB, not 16 MB
                self.assertEqual(self.run_dirs(base, {name: header(min_rev=b"\x00\x00\x00") + body}), 1)
        self.assertEqual(diff.compare_image_header(header(), header(chip=9)), ["header chip id: 0000 -> 0900"])

    def test_effective_sdkconfigs_must_have_the_same_options(self):
        cfg = "#\n# Automatically generated file. DO NOT EDIT.\n#\nCONFIG_ESPTOOLPY_FLASHSIZE_16MB=y\nCONFIG_ESPTOOLPY_FLASHSIZE=\"16MB\"\n# CONFIG_SPIRAM is not set\n"
        self.assertEqual(self.run_dirs({"s/zrh-gw90.sdkconfig": cfg.encode()}, {"s/zrh-gw90.sdkconfig": cfg.encode()}), 0)
        spiram = cfg.replace("# CONFIG_SPIRAM is not set", "CONFIG_SPIRAM=y")
        self.assertEqual(self.run_dirs({"s/zrh-gw90.sdkconfig": cfg.encode()}, {"s/zrh-gw90.sdkconfig": spiram.encode()}), 1)
        self.assertEqual(diff.compare_sdkconfig(cfg, spiram), ["CONFIG_SPIRAM: n -> y"])
        self.assertEqual(diff.compare_sdkconfig(cfg, cfg + "CONFIG_X=1\n"), ["CONFIG_X: (absent) -> 1"])
        # Text that differs only outside the options is still a change, named as such.
        self.assertEqual(diff.compare_sdkconfig(cfg, cfg + "# comment\n"), ["the text differs (comments or order), the options do not"])

    def test_nothing_to_compare_is_an_error(self):
        self.assertEqual(self.run_dirs({"a/readme.txt": b"x"}, {"a/readme.txt": b"y"}), 2)


if __name__ == "__main__":
    unittest.main()
