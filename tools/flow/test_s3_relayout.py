"""tools/flow/s3_relayout.py: the old NVS read, hubdata's areas moved."""

import struct
import unittest

import s3_relayout as r


def page(seq, entries):
    """An NVS page (full) holding `entries` as (ns, type, key, value)."""
    body, bitmap, n = b"", bytearray(b"\xff" * 32), 0
    for ns, ty, key, value in entries:
        k = key.encode().ljust(16, b"\0")
        if ty == r.T_STR:
            data = value.encode() + b"\0"
            span = 1 + (len(data) + 31) // 32
            body += bytes([ns, ty, span, 0xFF]) + b"\0" * 4 + k + struct.pack("<HHI", len(data), 0, 0)
            body += data.ljust((span - 1) * 32, b"\xff")
        else:
            span = 1
            body += bytes([ns, ty, 1, 0xFF]) + b"\0" * 4 + k + struct.pack("<B", value).ljust(8, b"\xff")
        for i in range(n, n + span):
            bitmap[i // 4] &= ~(1 << ((i % 4) * 2)) & 0xFF  # 2 = written: clear the low bit
        n += span
    head = struct.pack("<II", r.PAGE_FULL, seq) + b"\xfe" + b"\xff" * 23
    return (head + bytes(bitmap) + body).ljust(r.SECTOR, b"\xff")


class RelayoutTests(unittest.TestCase):
    def test_the_hub_namespace_is_read_newest_first(self):
        nvs = page(1, [(0, r.T_U8, "hub", 1), (0, r.T_U8, "phy", 2), (1, r.T_STR, "api_token", "old"),
                       (2, r.T_STR, "cal", "x" * 40), (1, r.T_U8, "mode", 1)])
        nvs += page(2, [(1, r.T_STR, "api_token", "tok-123"), (1, r.T_STR, "wifi_ssid", "home")])
        s = r.hub_settings(nvs + b"\xff" * r.SECTOR)
        self.assertEqual(s, {"api_token": ("string", "tok-123"), "mode": ("u8", 1), "wifi_ssid": ("string", "home")})
        csv = r.nvs_csv(s)
        self.assertIn("hub,namespace,,", csv)
        self.assertIn("mode,data,u8,1", csv)
        with self.assertRaisesRegex(r.Refused, "no `hub` namespace"):
            r.hub_settings(page(1, [(0, r.T_U8, "phy", 2)]))

    def test_hubdata_keeps_the_journal_and_the_fetched_definitions(self):
        old = bytes((i // 4096) % 251 for i in range(r.OLD_HUBDATA[1]))
        new = r.moved_hubdata(old)
        self.assertEqual(len(new), r.NEW_HUBDATA[1])
        self.assertEqual(new[:160 * 1024], old[:160 * 1024], "journal, catalog state and manifest stay")
        self.assertEqual(new[160 * 1024:224 * 1024], old[672 * 1024:736 * 1024], "local definitions moved")
        self.assertEqual(new[224 * 1024:], b"\xff" * (32 * 1024), "scratch blank")


def flash_with(table):
    """A 4 MB image with `table` at 0x8000 (its MD5 entry after it)."""
    pt = b"".join(b"\xaa\x50" + struct.pack("<BBII", ty, sub, off, size) + label.encode().ljust(16, b"\0") + b"\0" * 4
                  for label, ty, sub, off, size in table)
    pt += b"\xeb\xeb" + b"\xff" * 14 + b"\0" * 16
    flash = bytearray(b"\xff" * (4 << 20))
    flash[r.PT_OFFSET:r.PT_OFFSET + len(pt)] = pt
    return bytes(flash)


class TableTests(unittest.TestCase):
    def test_only_the_04x_table_is_moved(self):
        self.assertEqual(r.partition_table(flash_with(r.OLD_TABLE)), r.OLD_TABLE)
        r.check_table(flash_with(r.OLD_TABLE))
        with self.assertRaisesRegex(r.Refused, "already migrated"):
            r.check_table(flash_with(r.NEW_TABLE))
        half = r.OLD_TABLE[:4] + [("hubdata", 1, 0x40, 0x3C0000, 0x40000)]
        with self.assertRaisesRegex(r.Refused, "not the 0.4.x 4 MB table.*hubdata 0x3c0000/0x40000"):
            r.check_table(flash_with(half))
        with self.assertRaisesRegex(r.Refused, "table.*: none"):
            r.check_table(b"\xff" * (4 << 20))
        # main() refuses before it writes anything.
        import tempfile, pathlib
        with tempfile.TemporaryDirectory() as d:
            backup = pathlib.Path(d) / "b.bin"
            backup.write_bytes(flash_with(r.NEW_TABLE))
            self.assertEqual(r.main([str(backup), str(pathlib.Path(d) / "out")]), 1)
            self.assertFalse((pathlib.Path(d) / "out" / "hubdata.bin").exists())


if __name__ == "__main__":
    unittest.main()
