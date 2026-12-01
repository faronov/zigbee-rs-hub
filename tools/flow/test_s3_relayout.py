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


if __name__ == "__main__":
    unittest.main()
