#!/usr/bin/env python3
"""Release notes of a hub release (.github/workflows/hub-release.yml).

The notes are the release's section of CHANGELOG.md (`## X.Y.Z`; a
pre-release X.Y.Z-rc.N uses its own section if there is one, else X.Y.Z's),
then the install part generated from the release's full manifest
(release-manifest-full.json, which release-manifest.json names): the asset table,
the esptool commands, when the release has them, the SONOFF Dongle Max,
the HMG-01 Plus (lite edition), Zigbee Bridge Pro, AVATTO GW90-TI,
eWeLink ZB-GW03, Egony S3-MG21 and SONOFF ZBBridge-PR2 parts, and the Home Assistant
integration to use with it. GitHub's
generated list of merged pull requests follows them
(`gh release create --generate-notes`).

    tools/release-notes.py --manifest dist/release-manifest.json [--changelog CHANGELOG.md] [--require-changelog]
    tools/release-notes.py --changelog CHANGELOG.md --check 0.3.0
"""

from __future__ import annotations

import argparse
import importlib.util
import json
from pathlib import Path
import re
import sys

ROOT = Path(__file__).resolve().parent.parent
HEADING = re.compile(r"^## \[?v?([0-9][0-9A-Za-z.+-]*)\]?(?:\s.*)?$")
# The Home Assistant integration has its own repository and releases (HACS);
# the notes name the version to use with this hub release. Raise it when a
# hub release needs a newer integration.
HA_INTEGRATION_REPO = "faronov/ha-zigbee-rs-hub"
HA_INTEGRATION_VERSION = "0.13.0"
# The Linux hub's Home Assistant add-on (its image is this release's).
HA_ADDONS_REPO = "faronov/ha-addons"
REPO = "https://github.com/faronov/zigbee-rs-hub"
# A manifest marked `"signature": "unsigned"` (release-images.py --unsigned): a development build
# (`-dev.N`; hub-release.yml publishes no other release unsigned).
UNSIGNED = ("**Development build, unsigned:** `release-manifest.json` has no signature and no image statements; "
            "Home Assistant, the web UI and the updaters with a release key do not offer or install it as an update. "
            "Install it over USB or as a local upload (labelled `unauthenticated`); check downloads against `SHA256SUMS` "
            "([docs/release-signing.md](https://github.com/faronov/zigbee-rs-hub/blob/main/docs/release-signing.md)).")
# A signed release (hub-release.yml signs every release but a development build).
SIGNED = ("**Signed:** `release-manifest.json.sig` (Ed25519, by a release key its images trust: {keys}; the "
          "signature names its key id) signs the manifest, which names the app files' SHA-256 and that of "
          "`release-manifest-full.json`, which names every file's; `image-signatures.json` signs each file for the hub's own updaters. Verify with "
          "`tools/sign-manifest.py --verify --pubkey keys/release-manifest-ed25519.pub.pem --manifest release-manifest.json` "
          "([docs/release-signing.md](https://github.com/faronov/zigbee-rs-hub/blob/main/docs/release-signing.md)).")


class NotesError(Exception):
    pass


def changelog_section(text: str, version: str) -> str | None:
    """Body of `## <version>` (or of the base version for a pre-release), without its heading."""
    sections: dict[str, list[str]] = {}
    current = None
    for line in text.splitlines():
        m = HEADING.match(line)
        if m:
            current = m.group(1)
            sections.setdefault(current, [])
        elif line.startswith("## "):
            current = None
        elif current is not None:
            sections[current].append(line)
    for wanted in (version, version.split("-", 1)[0]):
        if wanted in sections:
            body = "\n".join(sections[wanted]).strip()
            return body or None
    return None


# Board ids of the release manifest (tools/release-images.py LITE, ZBBP, GW90, GW03, S3MG21, S3MG21_USJ, MP10, PR2,
# PR2_MATTER).
HMG01_IDS = ("hmg01-plus", "hmg01-plus-znp")
ZBBP_ID = "zbbridge-pro"
GW90_ID = "avatto-gw90"
GW03_ID = "eachen-zb-gw03"
S3MG21_ID = "s3-mg21"
S3MG21_USJ_ID = "s3-mg21-usj"
MP10_ID = "sonoff-dongle-mp10"
PR2_ID = "sonoff-zbbridge-pr2"
PR2_MATTER_ID = "sonoff-zbbridge-pr2-matter"


def install_notes(m: dict) -> list[str]:
    out = []
    s3 = [b for b in m["boards"] if b.get("web_install", True) and "merged" in b["files"]]
    dongle = [b for b in m["boards"] if b["id"] == "sonoff-dongle-max"]
    dongle_dev = [b for b in m["boards"] if b["id"] == "sonoff-dongle-max-devtools"]
    if s3:
        out.append("## Install\n")
        out.append("**Web flasher:** https://faronov.github.io/zigbee-rs/flasher/ (Chrome or Edge; updates keep "
                   "Wi-Fi settings and `hubdata` unless you choose to erase).\n")
        out.append("| Board | Layout | Full flash image (offset 0x0, erases everything) | App |")
        out.append("|---|---|---|---|")
        for b in s3:
            app = b["files"]["app"]
            out.append(f"| {b['title']} | `{b['layout']}` | `{b['files']['merged']['name']}` | "
                       f"`{app['name']}` at 0x{app['offset']:X} |")
        out.append("\nBoth flash sizes have the **safeboot layout** (docs/safeboot.md): the updater (`zrh-safeboot`) "
                   "in `factory`, the hub in its one app slot; the hub installs updates through the updater (an "
                   "upload, or the release from GitHub). Both include the Zigbee2MQTT-compatible MQTT "
                   "bridge and the Zigbee device OTA server (Updates tab; on 4 MB for images the web UI or Home "
                   "Assistant streams, on 8 MB with an image store too). The 8 MB images also include the advanced "
                   "ZCL/Tuya console and read the device records of 0.4.x; the 4 MB images do neither (to keep "
                   "a 0.4.x board's devices with tools/flow/s3_relayout.py, start 0.5.0's app first) and have no "
                   "core dump partition.")
        if any(b.get("edition") == "devtools" for b in s3):
            out.append("\n**Developer edition** (`-8mb-devtools` files; its own entry in the web flasher): the 8 MB "
                       "image with the web UI's developer tools always on, without the developer mode switch. Same "
                       "layout as the 8 MB image: switching between the two keeps `nvs` and `hubdata`. For "
                       "developers; everyone else takes the standard image.")
        out.append("\nWith esptool, a first install (erases the S3):")
        out.append("```\nesptool --chip esp32s3 --port <PORT> write-flash 0x0 tbr-hub-<v>-<8mb|4mb>[-opi]-merged.bin\n```")
        out.append("`-opi` images: modules with octal PSRAM (`esptool chip-id` shows \"Embedded PSRAM 8MB\" or 16MB: "
                   "WROOM-1 N4R8/N8R8/N16R8); the others: quad PSRAM (\"Embedded PSRAM 2MB\"/4MB: N4R2/N8R2, "
                   "S3FH4R2) or none. A wrong choice boots without PSRAM.")
        out.append("From a release before 0.5.0 (another table): back the network up (Settings › Backup), install the "
                   "merged image (erases), set Wi-Fi again and restore the backup. Between safeboot releases, the "
                   "hub updates itself (Settings › Firmware), or over USB keeping `nvs` and `hubdata` (4 MB; on "
                   "8 MB the offsets are 0xF000, 0x20000 and 0x120000):")
        out.append("```\nesptool --chip esp32s3 --port <PORT> write-flash 0x0 <...-bootloader.bin> 0x8000 "
                   "<...-partition-table.bin> 0xE000 <...-otadata.bin> 0x10000 <zrh-safeboot-...-4mb.bin> 0xE0000 "
                   "<...-app.bin>\n```")
    for b in dongle:
        app, otadata = b["files"]["app"], b["files"]["otadata_ota1"]
        out.append(f"\n## SONOFF Dongle Max (experimental: {b['hardware_status']})\n")
        out.append("The hub application on SONOFF's stock EmberZNet NCP, in `ota_1` of SONOFF's unchanged "
                   "partition table; SONOFF's bootloader, `nvs` and application (`ota_0`) stay. **Not offered "
                   "by the web flasher** (its erase option would wipe SONOFF's firmware and factory data).\n")
        doc = f"https://github.com/{m['repository']}/blob/{m['tag']}/docs/dongle-max.md"
        precheck = "\n".join(b.get("precheck", []))
        out.append("- **First, for either route** (over USB): back up the whole flash and check `otadata` and the "
                   "start of `ota_1`. Continue only if the check prints `OK`: sector 0 holds SONOFF's seq 1 (its "
                   "application in `ota_0`) and sector 1 is blank, or holds this release's otadata sector with a "
                   "`zrh-donglem` image in `ota_1` after a USB install. "
                   "Anything else (SONOFF's own updater moved its application to `ota_1`, `stock confirm`, a hub "
                   f"self-update): stop, see [docs/dongle-max.md]({doc}).")
        out.append("```\n"
                   "esptool --chip esp32 --port <PORT> read-flash 0 ALL dongle-max-backup.bin   # keep it private\n"
                   f"{precheck}\n"
                   "```")
        out.append(f"- **SONOFF's web console** (recommended): Firmware > ESP32-D0WDR2-V3 > Upload & Flash "
                   f"Firmware with `{app['name']}` (a plain ESP32 app image, like ESPHome's `.ota.bin`; SONOFF's "
                   "firmware writes it into the other slot, `ota_1`; not yet verified on hardware).")
        out.append("- **Or USB with esptool**: the app first, then the otadata sector; never erase the chip or "
                   "write a merged image:")
        out.append("```\n"
                   f"esptool --chip esp32 --port <PORT> write-flash 0x{app['offset']:X} {app['name']}\n"
                   f"esptool --chip esp32 --port <PORT> write-flash 0x{otadata['offset']:X} {otadata['name']}\n"
                   "```")
        out.append(f"  `{app['name']}` goes into `ota_1` (0x{app['offset']:X}); `{otadata['name']}` is `otadata` "
                   f"sector 1 (0x{otadata['offset']:X}, seq 2), which makes SONOFF's bootloader boot `ota_1`. "
                   "Back to SONOFF's firmware: console `stock confirm`, or the backup's 4 KiB at "
                   f"0x{otadata['offset']:X} written back. A hub already running is updated through Settings > "
                   "Hub firmware.")
        for d in dongle_dev:
            out.append(f"- **Developer edition:** `{d['files']['app']['name']}` instead of `{app['name']}`, the same "
                       "way (web console, or USB with the same otadata sector).")
        out.append("- First boot: the hub claims SONOFF's `files` partition for its data after copying SONOFF's "
                   "files aside (`stock confirm` writes them back); console at 115200 8N1 on the dongle's USB port "
                   f"(`token` prints the API token). Details: {doc}")
    # The HMG-01 Plus's images only: they share its bootloader and updater (Ethernet on its pins, `zrh-lite-`
    # images only); the Zigbee Bridge Pro has its own (below).
    lite = [b for b in m["boards"] if b.get("edition") == "lite" and b["id"] in HMG01_IDS]
    if lite:
        doc = f"https://github.com/{m['repository']}/blob/{m['tag']}/docs/hmg01-plus.md"
        shared = [lite[0]["files"][r] for r in ("bootloader", "partition_table", "otadata", "safeboot")
                  if r in lite[0]["files"]]
        out.append("\n## HamGeek HMG-01 Plus: lite edition (untested on hardware)\n")
        out.append("The lite edition for 4 MB classic ESP32 gateways without PSRAM, first for the HamGeek HMG-01 "
                   "Plus (LAN8720 Ethernet or Wi-Fi, CC2652P7). **Untested on hardware**: no unit has run it yet. "
                   "Not offered by the web flasher: install it over USB as "
                   f"[docs/hmg01-plus.md]({doc}) describes, after a backup of the whole flash (XZG's settings, "
                   "the way back). One image per radio firmware:\n")
        out.append("| Image | Radio firmware | Full flash image (0x0, after erase-flash) | App |")
        out.append("|---|---|---|---|")
        for b in lite:
            app = b["files"]["app"]
            out.append(f"| `{b['firmware']}` | {b['radio']} | `{b['files']['full']['name']}` | "
                       f"`{app['name']}` at 0x{app['offset']:X} |")
        out.append("\nShared parts: " + ", ".join(f"`{f['name']}` (0x{f['offset']:X})" for f in shared) + ".")
        if "safeboot" in lite[0]["files"]:
            out.append("The full image holds the safeboot layout with its updater: after the USB install the hub "
                       "updates through it (the web UI's Settings › Firmware, Home Assistant's update entity), "
                       "keeping its settings and data.")
            out.append(f"**A unit still on 0.5.0** (its interim table, no updater) has no online update, and its "
                       f"0.5.0 web UI has no Firmware section to say so: one USB install of this release moves it "
                       f"to the updater layout without an erase, keeping its settings and data "
                       f"([from 0.5.0's interim table]({doc}#from-050s-interim-table)).")
        out.append("```\n"
                   "esptool --chip esp32 -p <PORT> -b 460800 read-flash 0 ALL hmg01-esp32-a.bin   # keep it private\n"
                   "esptool --chip esp32 -p <PORT> erase-flash\n"
                   f"esptool --chip esp32 -p <PORT> -b 460800 write-flash 0x0 {lite[0]['files']['full']['name']}\n"
                   "```")
    for b in (b for b in m["boards"] if b["id"] == ZBBP_ID):
        doc = f"https://github.com/{m['repository']}/blob/{m['tag']}/docs/zbbridge-pro.md"
        files = b["files"]
        parts = [files[r] for r in ("bootloader", "partition_table", "otadata", "safeboot", "app") if r in files]
        out.append("\n## SONOFF Zigbee Bridge Pro: lite edition with PSRAM support (experimental, field-tested)\n")
        out.append(f"`{b['firmware']}` for the ZBBridge-P (ESP32-D0WD-V3 with 2 MB PSRAM, 4 MB flash, Wi-Fi only, "
                   "CC2652P1F). **Field-tested**: a tester's unit runs the hub (0.7.x; its 0.6.0 PSRAM failure after a "
                   "software reset was fixed in #201); no full checklist yet. Listed by the web flasher without "
                   "an install button: the board has no USB-serial chip, so it is installed with a 3.3 V USB-UART "
                   f"adapter on its header J3 (GPIO0 held low at power-up), as [docs/zbbridge-pro.md]({doc}) "
                   "describes, after a backup of the whole flash. Its bootloader and updater are its own (Wi-Fi "
                   "only, its pins), never the HMG-01 Plus's (whose updater drives this board's radio pins). "
                   f"Radio: {b['radio']}.\n")
        out.append(f"Full flash image (0x0, after erase-flash): `{files['full']['name']}`; or the parts: "
                   + ", ".join(f"`{f['name']}` (0x{f['offset']:X})" for f in parts) + ".")
        out.append("```\n"
                   "esptool --chip esp32 -p <PORT> -b 460800 read-flash 0 0x400000 zbbp-esp32-a.bin   # twice, compare; keep it private\n"
                   "esptool --chip esp32 -p <PORT> erase-flash\n"
                   f"esptool --chip esp32 -p <PORT> -b 460800 write-flash 0x0 {files['full']['name']}\n"
                   "```")
    for b in (b for b in m["boards"] if b["id"] == GW90_ID):
        doc = f"https://github.com/{m['repository']}/blob/{m['tag']}/docs/avatto-gw90.md"
        files = b["files"]
        parts = [files[r] for r in ("bootloader", "partition_table", "otadata", "safeboot", "app") if r in files]
        out.append("\n## AVATTO GW90-TI: the lite edition's ZNP image on 16 MB (experimental, field-tested)\n")
        out.append(f"`{b['firmware']}` for the GW90-TI (ESP32-D0WDR2-V3 with its PSRAM unused, 16 MB flash, LAN8720 "
                   "Ethernet with PoE or Wi-Fi, CC2652P). **Field-tested**: a tester's unit runs the hub (0.7.x, updated "
                   "online through its updater); no full checklist yet. The web "
                   "flasher installs the full image with an erase, after a backup of the whole flash (the stock "
                   f"firmware's settings, the way back), as [docs/avatto-gw90.md]({doc}) describes. Its bootloader "
                   "(16 MB) and updater (`zrh-gw90-` images only) are its own, never the HMG-01 Plus's. Its 16 MB "
                   "table has room for the full catalog's bank slots and the Zigbee OTA image store. "
                   f"Radio: {b['radio']}.\n")
        out.append(f"Full flash image (0x0, after erase-flash): `{files['full']['name']}`; or the parts: "
                   + ", ".join(f"`{f['name']}` (0x{f['offset']:X})" for f in parts) + ".")
        out.append("```\n"
                   "esptool --chip esp32 -p <PORT> -b 460800 read-flash 0 ALL gw90-esp32-a.bin   # twice, compare; keep it private\n"
                   "esptool --chip esp32 -p <PORT> erase-flash\n"
                   f"esptool --chip esp32 -p <PORT> -b 460800 write-flash 0x0 {files['full']['name']}\n"
                   "```")
    for b in (b for b in m["boards"] if b["id"] == GW03_ID):
        doc = f"https://github.com/{m['repository']}/blob/{m['tag']}/docs/zb-gw03.md"
        files = b["files"]
        parts = [files[r] for r in ("bootloader", "partition_table", "otadata", "safeboot", "app") if r in files]
        out.append("\n## eWeLink ZB-GW03: the lite edition's EZSP image (experimental, field-tested)\n")
        out.append(f"`{b['firmware']}` for the ZB-GW03 (EACHEN ZbBridge Pro Ethernet: ESP32-D0WDQ6-V3 without PSRAM, "
                   "4 MB flash, LAN8720 Ethernet or Wi-Fi, an EFR32MG21 on the EZSP backend). **Field-tested**: a "
                   "tester's unit runs the hub (0.7.x); no full checklist yet. Listed by the web flasher without an install button: the "
                   "board has no USB-serial chip, so it is installed with a 3.3 V USB-UART adapter on its debug "
                   f"pads (GPIO0 held low at power-up), as [docs/zb-gw03.md]({doc}) describes, after a backup of "
                   "the whole flash. The radio needs an EmberZNet image signed for the board's bootloader first (V1.2: "
                   "Tasmota's 6.7.8, EZSP 8; V1.4: CoolKit's 7.4.5), flashed through Tasmota. "
                   f"Radio: {b['radio']}.\n")
        out.append(f"Full flash image (0x0, after erase-flash): `{files['full']['name']}`; or the parts: "
                   + ", ".join(f"`{f['name']}` (0x{f['offset']:X})" for f in parts) + ".")
        out.append("```\n"
                   "esptool --chip esp32 -p <PORT> -b 460800 read-flash 0 0x400000 gw03-esp32-a.bin   # twice, compare; keep it private\n"
                   "esptool --chip esp32 -p <PORT> erase-flash\n"
                   f"esptool --chip esp32 -p <PORT> -b 460800 write-flash 0x0 {files['full']['name']}\n"
                   "```")
    for b in (b for b in m["boards"] if b["id"] == S3MG21_ID):
        doc = f"https://github.com/{m['repository']}/blob/{m['tag']}/docs/egony-s3-mg21.md"
        files = b["files"]
        parts = [files[r] for r in ("bootloader", "partition_table", "otadata", "safeboot", "app") if r in files]
        out.append("\n## Egony S3-MG21: the hub on EmberZNet for its ESP32-S3 (untested on hardware)\n")
        out.append(f"`{b['firmware']}` for the Egony S3-MG21 coordinator (an ESP32-S3FH4R2 Super Mini with 4 MB flash "
                   "and 2 MB quad PSRAM, Wi-Fi only, on the V5LAN carrier with an EFR32MG21 on the EZSP backend). "
                   "**Untested on hardware**: no unit has run it yet. The web flasher installs the full image with "
                   "an erase over the V5LAN's USB-C port (its CH340C on the S3's UART0; the harness has no DTR/RTS "
                   "reset: hold BOOT and press RESET for the ROM loader), after a backup of the whole flash "
                   f"([docs/egony-s3-mg21.md]({doc})). Its bootloader and updater (`zrh-s3-mg21-` images only) are "
                   f"its own, never the Thread BR board's. Radio: {b['radio']}.\n")
        out.append(f"Full flash image (0x0, after erase-flash): `{files['full']['name']}`; or the parts: "
                   + ", ".join(f"`{f['name']}` (0x{f['offset']:X})" for f in parts) + ".")
        out.append("```\n"
                   "esptool --chip esp32s3 -p <PORT> -b 460800 read-flash 0 ALL s3mg21-a.bin   # twice, compare\n"
                   "esptool --chip esp32s3 -p <PORT> erase-flash\n"
                   f"esptool --chip esp32s3 -p <PORT> -b 460800 write-flash 0x0 {files['full']['name']}\n"
                   "```")
    for b in (b for b in m["boards"] if b["id"] == S3MG21_USJ_ID):
        doc = f"https://github.com/{m['repository']}/blob/{m['tag']}/docs/egony-s3-mg21.md"
        files = b["files"]
        parts = [files[r] for r in ("bootloader", "partition_table", "otadata", "safeboot", "app") if r in files]
        out.append("\n## Egony S3-MG21 on a V5LAN rev1.1S: the console on the Super Mini's USB-C (experimental, "
                   "field-reported)\n")
        out.append(f"`{b['firmware']}`: `zrh-s3-mg21` for the S3-MG21 on a V5LAN rev1.1S carrier, which has no "
                   "CH340C (its USB-C is power only): the console, the logs and the USB install on the Super Mini's "
                   "own USB-C (the S3's USB-Serial-JTAG), its updater's too. **Field-reported**: a tester's rev1.1S "
                   "ran this build (the hub, and its console on the Super Mini's USB-C); no full checklist yet. The "
                   "web flasher installs the full image with an erase over that port, after a backup of the whole "
                   f"flash ([docs/egony-s3-mg21.md]({doc}#v5lan-rev11s-without-the-ch340c)). Its board id is "
                   "`s3-mg21-usj` (host name `zrh-s3-mg21-usj-xxxx`), its bootloader and updater its own. "
                   f"Radio: {b['radio']}.\n")
        out.append(f"Full flash image (0x0, after erase-flash): `{files['full']['name']}`; or the parts: "
                   + ", ".join(f"`{f['name']}` (0x{f['offset']:X})" for f in parts) + ".")
        out.append("```\n"
                   "esptool --chip esp32s3 -p <PORT> -b 460800 read-flash 0 ALL s3mg21-a.bin   # twice, compare\n"
                   "esptool --chip esp32s3 -p <PORT> erase-flash\n"
                   f"esptool --chip esp32s3 -p <PORT> -b 460800 write-flash 0x0 {files['full']['name']}\n"
                   "```")
    for b in (b for b in m["boards"] if b["id"] == MP10_ID):
        doc = f"https://github.com/{m['repository']}/blob/{m['tag']}/docs/sonoff-dongle-mp10.md"
        files = b["files"]
        parts = [files[r] for r in ("bootloader", "partition_table", "otadata", "safeboot", "app") if r in files]
        out.append("\n## SONOFF Dongle-MP10: the hub on Z-Stack for its ESP32-S3 (untested on hardware)\n")
        out.append(f"`{b['firmware']}` for the SONOFF Dongle Max CC2674P10 (an ESP32-S3R8 with 16 MB flash and 8 MB "
                   "octal PSRAM, the CH390 SPI Ethernet with PoE and Wi-Fi, a CC2674P10 on the ZNP backend). "
                   "**Untested on hardware**: no unit has run it yet. The web flasher installs the full image with "
                   "an erase over the dongle's USB-C port (the S3's USB-Serial-JTAG; under SONOFF's firmware hold "
                   "the button while you plug it in for the ROM loader), after a backup of the whole flash; "
                   f"SONOFF's factory image is the way back ([docs/sonoff-dongle-mp10.md]({doc})). Its bootloader "
                   "(16 MB) and updater (`zrh-mp10-` images only, the CH390 too) are its own. "
                   f"Radio: {b['radio']}.\n")
        out.append(f"Full flash image (0x0, after erase-flash): `{files['full']['name']}`; or the parts: "
                   + ", ".join(f"`{f['name']}` (0x{f['offset']:X})" for f in parts) + ".")
        out.append("```\n"
                   "esptool --chip esp32s3 -p <PORT> -b 921600 read-flash 0 ALL mp10-a.bin   # twice, compare\n"
                   "esptool --chip esp32s3 -p <PORT> erase-flash\n"
                   f"esptool --chip esp32s3 -p <PORT> -b 921600 write-flash 0x0 {files['full']['name']}\n"
                   "```")
    for b in (b for b in m["boards"] if b["id"] == PR2_ID):
        doc = f"https://github.com/{m['repository']}/blob/{m['tag']}/docs/sonoff-zbbridge-pr2.md"
        files = b["files"]
        parts = [files[r] for r in ("bootloader", "partition_table", "otadata", "safeboot", "app") if r in files]
        out.append("\n## SONOFF ZBBridge-PR2: the hub on its ESP32-S3 (experimental)\n")
        out.append(f"`{b['firmware']}` for the Zigbee Bridge Pro Gen2 (ESP32-S3 with 16 MB flash and 8 MB octal "
                   "PSRAM, Wi-Fi, an ESP32-H2). The web flasher installs the full image with an erase over the "
                   "PR2's USB-C port, after a backup of the whole flash: it holds SONOFF's firmware and the "
                   "device's own eWeLink and Matter credentials, the only way back; back up the H2 too before "
                   f"its first NCP update ([docs/sonoff-zbbridge-pr2.md]({doc})). Its bootloader (16 MB) and "
                   "updater (`zrh-pr2-` images only) are its own, never the Thread BR board's. The hub then writes "
                   f"the H2's zigbee-rs NCP from its web UI. Radio: {b['radio']}.\n")
        out.append(f"Full flash image (0x0, after erase-flash): `{files['full']['name']}`; or the parts: "
                   + ", ".join(f"`{f['name']}` (0x{f['offset']:X})" for f in parts) + ".")
        out.append("```\n"
                   "esptool --chip esp32s3 -p <PORT> -b 921600 read-flash 0 ALL pr2-s3-a.bin   # twice, compare; keep it private\n"
                   "esptool --chip esp32s3 -p <PORT> erase-flash\n"
                   f"esptool --chip esp32s3 -p <PORT> -b 921600 write-flash 0x0 {files['full']['name']}\n"
                   "```")
    for b in (b for b in m["boards"] if b["id"] == PR2_MATTER_ID):
        doc = f"https://github.com/{m['repository']}/blob/{m['tag']}/docs/matter-bridge.md"
        files = b["files"]
        out.append("\n## SONOFF ZBBridge-PR2 with the Matter bridge (experimental, opt-in)\n")
        out.append(f"`{b['firmware']}`: zrh-pr2 with the Matter bridge ([docs/matter-bridge.md]({doc})), the hub's "
                   "Zigbee devices as bridged devices in Matter controllers over Wi-Fi, commissioned on the network "
                   "with the setup code (Settings › Matter). **Matter test certificates** (development attestation, "
                   "vendor 0xFFF1): not certified, for trying out only. Home Assistant: turn on the Matter Server "
                   "app's test-net DCL option first (Settings › Apps › Matter Server › Configuration: "
                   "`enable_test_net_dcl`); Apple Home warns about an uncertified accessory; "
                   "Google Home needs the test vendor and product in a Google Home Developer Console project.\n")
        out.append("Its own update channel: a hub running it is offered `zrh-pr2-matter` releases only, a zrh-pr2 "
                   "hub never is. Switch either way by uploading the other image's app file (Settings › "
                   f"Firmware; Wi-Fi, the network and the devices stay): `{files['app']['name']}`, then wait until "
                   "Settings › Firmware shows it as *Last good* (version and board id, about a minute after it "
                   "started healthy) before uploading anything else: until then the updater's recovery puts the "
                   "previous channel's last good release back. A new install: "
                   f"the full image `{files['full']['name']}` as zrh-pr2's above (the same bootloader, table, "
                   "otadata and updater).")
    for f in m.get("extra_files", []):
        out.append(f"\n`{f['name']}`: {f['role']}.")
    v = m["version"]
    out.append(f"\n**Linux** (x86_64, aarch64, armv7; mips and mipsel when their best-effort build succeeded; "
               f"[docs/linux.md]({REPO}/blob/main/docs/linux.md)): "
               f"the static binaries `zigbee-rs-hub-{v}-linux-<arch>` with a systemd unit, the container image "
               f"`ghcr.io/faronov/zigbee-rs-hub:{v}` (amd64, arm64, arm/v7), and the Home Assistant add-on from "
               f"[{HA_ADDONS_REPO}](https://github.com/{HA_ADDONS_REPO}).")
    ha = f"https://github.com/{HA_INTEGRATION_REPO}"
    out.append(f"\n**Home Assistant integration:** install via HACS from [{HA_INTEGRATION_REPO}]({ha}) "
               f"(HACS > Custom repositories, type Integration), version "
               f"[{HA_INTEGRATION_VERSION}]({ha}/releases/tag/v{HA_INTEGRATION_VERSION}) or newer.")
    out.append("\nVerify downloads with `SHA256SUMS`; `release-manifest.json` describes every image.")
    return out


def notes(m: dict, changelog: str | None, require: bool) -> str:
    zrhp = f", ZRHP {m['zrhp']['protocol']}" if m.get("zrhp") else ""
    out = [f"zigbee-rs hub {m['version']}{zrhp}, commit `{m['commit'][:12]}`; "
           + ", ".join(f"{k} {v}" for k, v in m["components"].items()) + ".\n"]
    if m.get("signature") == "unsigned":
        out.append(UNSIGNED + "\n")
    elif (m.get("trust") or {}).get("release_keys"):
        keys = m["trust"]["release_keys"]
        roles = ["current", "next"] if len(keys) == 2 else [""] * len(keys)
        out.append(SIGNED.format(keys=", ".join(f"`{k}`" + (f" ({r})" if r else "") for k, r in zip(keys, roles))) + "\n")
    body = changelog_section(changelog, m["version"]) if changelog is not None else None
    if body is None and require:
        raise NotesError(f"CHANGELOG.md has no section for {m['version']}")
    if body:
        out += [body, ""]
    out += install_notes(m)
    return "\n".join(out) + "\n"


def load_manifest(path: Path) -> dict:
    """The full manifest of `path` (tools/release-images.py load_manifest: a signed manifest names it)."""
    spec = importlib.util.spec_from_file_location("release_images", Path(__file__).with_name("release-images.py"))
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module.load_manifest(path)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--manifest")
    parser.add_argument("--changelog", default=str(ROOT / "CHANGELOG.md"))
    parser.add_argument("--require-changelog", action="store_true")
    parser.add_argument("--check", metavar="VERSION", help="only check that CHANGELOG.md has the version's section")
    args = parser.parse_args()
    try:
        path = Path(args.changelog)
        changelog = path.read_text() if path.is_file() else None
        if args.check:
            if changelog is None or changelog_section(changelog, args.check) is None:
                raise NotesError(f"{args.changelog} has no section for {args.check}")
            print(f"{args.changelog}: section for {args.check} found")
            return
        if not args.manifest:
            parser.error("--manifest is required")
        sys.stdout.write(notes(load_manifest(Path(args.manifest)), changelog, args.require_changelog))
    except (NotesError, OSError, KeyError, json.JSONDecodeError) as error:
        sys.exit(f"release-notes: {error}")


if __name__ == "__main__":
    main()
