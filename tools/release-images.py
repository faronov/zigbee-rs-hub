#!/usr/bin/env python3
"""Release images of the hub firmware: tbr-hub (ESP32-S3 of the Thread
Border Router board) for both flash layouts and zrh-donglem (SONOFF Dongle
Max, classic ESP32).

Used by .github/workflows/hub-release.yml after `cargo build --release` of
firmware/bridge, firmware/hub, firmware/safeboot and firmware/donglem.
Writes, for each S3 board (the safeboot layout, docs/safeboot.md), the
bootloader (the ESP-IDF build's, with the board's flash size in its
header), the partition table, the otadata that selects the hub's slot, the
updater (`zrh-safeboot`, the factory slot), the app (`ota_0`; also the file
the updater installs) and a full flash image padded to the flash size. For the Dongle Max
(SONOFF's partition table and bootloader are never written) only the app
for `ota_1` (also the file for SONOFF's web console) and the `otadata`
sector 1 that selects it. With --lite, the lite edition for the HamGeek
HMG-01 Plus (4 MB classic ESP32 without PSRAM, docs/hmg01-plus.md; untested
on hardware) on its safeboot table: per image (`zrh-lite`, `zrh-lite-znp`)
the app (`ota_0`; also the file its updater installs) and a full flash
image padded to 4 MB, and what they share: the bootloader, the partition
table, the otadata that selects the hub's slot and the updater
(`zrh-safeboot` for the classic ESP32, the factory slot); the web flasher
installs the full image with an erase only (`usb_erase`: after the backup
it asks for) and then offers Improv Serial's Wi-Fi setup (`improv`). With --zbbp, the SONOFF Zigbee
Bridge Pro (docs/zbbridge-pro.md; field-tested, experimental): `zrh-zbbp`, the lite edition's ZNP image with
PSRAM support, on the same table with its own bootloader (a PSRAM build for chip revision 3) and
updater (Wi-Fi only), listed by the web flasher with its manual steps (`web_install: false`: no USB
bridge on the board, an adapter on its header). With --gw90, the AVATTO GW90-TI (docs/avatto-gw90.md;
field-tested, experimental): `zrh-gw90`, the lite edition's ZNP image with the full catalog's bank slots and the
Zigbee OTA image store, on the classic ESP32 gateways' 16 MB safeboot table with its own bootloader (16 MB)
and updater; a full flash image padded to 16 MB and its parts, installed by the web flasher like the HMG-01
Plus's (`usb_erase`, after the backup; then Improv). With --gw03, the eWeLink ZB-GW03 (docs/zb-gw03.md;
field-tested, experimental): `zrh-gw03`, the lite edition's EZSP image, on the lite safeboot table with its own
bootloader and updater, listed by the web flasher with its manual steps (`web_install: false`: no USB
bridge on the board, an adapter on its debug pads). With --s3mg21, the Egony S3-MG21 coordinator (docs/egony-s3-mg21.md; untested on hardware): `zrh-s3-mg21`, the
gateway firmware with the EZSP backend alone for its ESP32-S3 Super Mini (4 MB, quad PSRAM) and EFR32MG21, on the
S3's 4 MB safeboot table with its own bootloader and updater (`zrh-s3-mg21-` images only, its console on UART0); a
full flash image padded to 4 MB and its parts, installed by the web flasher over the V5LAN's CH340C with an erase,
after the backup; then Improv. With it `zrh-s3-mg21-usj` for the S3-MG21 on a V5LAN rev1.1S without the CH340C
(field-reported): the same image with its console, and its updater's, on the S3's USB-Serial-JTAG (the Super
Mini's USB-C), installed by the web flasher over that port with an erase, after the backup. With --pr2, the SONOFF Zigbee Bridge Pro Gen2
(docs/sonoff-zbbridge-pr2.md): `zrh-pr2`, tbr-hub built for its ESP32-S3 (feature board-pr2: its pins, octal
PSRAM) on the 16 MB safeboot table with its own bootloader and updater (`zrh-pr2-` images only); a full flash
image padded to 16 MB and its parts, installed by the web flasher over the S3's USB-Serial-JTAG with an erase,
after the backup. With --mp10, the SONOFF Dongle Max CC2674P10 (docs/sonoff-dongle-mp10.md; untested on
hardware): `zrh-mp10`, the gateway firmware with the ZNP backend for its ESP32-S3R8 (16 MB, octal PSRAM),
CC2674P10 and CH390 Ethernet, on the S3's 16 MB safeboot table with its own bootloader and updater (`zrh-mp10-`
images only, the CH390 too); a full flash image padded to 16 MB and its parts, installed by the web flasher over
the S3's USB-Serial-JTAG with an erase, after the backup. With --pr2-matter (and the PR2), the PR2's
experimental Matter image (docs/matter-bridge.md):
`zrh-pr2-matter`, zrh-pr2 with the Matter bridge (test certificates), its own board id and so its own update
channel; its app and full flash image on zrh-pr2's bootloader, partition table, otadata and updater. Only it
carries the Matter bridge. With --elf-archive, the ELFs the app images
were made from (`zigbee-rs-hub-<version>-elf.tar.zst`: a crash report's
ELF SHA-256 names its file in ELF-SHA256SUMS, to decode its backtrace and
core dump). Then the manifests and `SHA256SUMS` for the GitHub release:
`release-manifest-full.json` (everything) and `release-manifest.json`, the
signed one, which names the full one by its SHA-256 and stays within the
32 KiB the deployed classic ESP32 updaters can hold (FULL_MANIFEST,
UPDATER_MANIFEST_MAX; with --unsigned it says `"signature": "unsigned"`: no
`release-manifest.json.sig` will follow). The manifest names the release's
`channel` (`stable`; `prerelease` for `-rc.N` and the like; `dev` for a
`-dev.N` development build, never signed) and `trust.release_keys`: the ids
of the release keys in `keys/` that every image of it checks signatures
with (docs/release-signing.md); every updater image must carry them in its
trust marker (`hub_update::release::TRUST_MARKER`, checked here). The full manifest's format is the web flasher's input,
shared with zigbee-rs (book: Getting Started / Web Flasher); a board with
`"web_install": false` is listed by the flasher, never installed with ESP
Web Tools (whose erase option would wipe the dongle's stock firmware).

    tools/release-images.py --version 0.1.0 --commit SHA --tag hub-v0.1.0 --out dist
    tools/release-images.py ... --boards tbr      # S3 images and tbr-bridge only
    tools/release-images.py ... --boards donglem  # Dongle Max only
    tools/release-images.py ... --elf-archive     # also the ELFs (needs zstd)
    tools/release-images.py ... --lite            # also the lite edition (built into target-lite/, its updater into target-safeboot/)
    tools/release-images.py ... --boards lite     # the lite edition only (CI's dry run)
    tools/release-images.py ... --zbbp            # also the Zigbee Bridge Pro (built into target-zbbp/, its updater into target-safeboot-zbbp/)
    tools/release-images.py ... --boards zbbp     # the Zigbee Bridge Pro only (CI's dry run)
    tools/release-images.py ... --gw90            # also the AVATTO GW90-TI (built into target-gw90/, its updater into target-safeboot-gw90/)
    tools/release-images.py ... --boards gw90     # the AVATTO GW90-TI only (CI's dry run)
    tools/release-images.py ... --gw03            # also the eWeLink ZB-GW03 (built into target-gw03/, its updater into target-safeboot-gw03/)
    tools/release-images.py ... --boards gw03     # the eWeLink ZB-GW03 only (CI's dry run)
    tools/release-images.py ... --s3mg21          # also the Egony S3-MG21 (built into target-s3mg21/, its updater into target-safeboot-s3mg21/;
                                                  # zrh-s3-mg21-usj into target-s3mg21-usj/, its updater into target-safeboot-s3mg21-usj/)
    tools/release-images.py ... --boards s3mg21   # the Egony S3-MG21's two images only (CI's dry run)
    tools/release-images.py ... --mp10            # also the SONOFF Dongle-MP10 (built into target-mp10/, its updater into target-safeboot-mp10/)
    tools/release-images.py ... --boards mp10     # the SONOFF Dongle-MP10 only (CI's dry run)
    tools/release-images.py ... --pr2             # also the ZBBridge-PR2 (built into target-pr2/, its updater into target-safeboot-pr2/)
    tools/release-images.py ... --boards pr2      # the ZBBridge-PR2 only (CI's dry run)
    tools/release-images.py ... --pr2-matter      # also zrh-pr2-matter (built into target-pr2-matter/; with the PR2)
    tools/release-images.py ... --unsigned        # a release without a signature (a -dev.N development build, dry runs)
    tools/release-images.py --add-linux linux --version 0.6.0 --out dist  # the Linux binaries into the set (hub-release.yml assemble)
"""

from __future__ import annotations

import argparse
import base64
import datetime
import glob
import hashlib
import importlib.util
import io
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tarfile
import tomllib

ROOT = Path(__file__).resolve().parent.parent
SCHEMA = 1
APP_DESC_MAGIC = 0xABCD5432

# The updater (firmware/safeboot): one ELF for every S3 board (no PSRAM),
# an image per flash size (the header's), in the layout's `factory` slot.
SAFEBOOT_PARTITION = "safeboot"
# The release tables (BOARDS, DONGLE, LITE, ZBBP, GW90, GW03, S3MG21, MP10, PR2, PR2_MATTER and their target dirs, CSVs, headers,
# hardware status; CONNECT, CONNECT_STEPS, SAFEBOOT_TARGET: TABLES) are the board registry's images
# (boards/images/*.toml, RFC 0001), resolved by tools/boardc into boards/generated/images.json and set from it
# when this module loads (tables_from_images, below). The S3 images: BOARDS, in the order full before the
# developer edition, 8 MB before 4 MB, quad before octal PSRAM. ESP-IDF fixes the PSRAM mode at build time; the
# web flasher picks the variant by the chip's embedded PSRAM (eFuse PSRAM_CAP, esptool's "Embedded PSRAM 8MB",
# the image's `match`); a wrong pick boots without PSRAM: the hub core keeps the network, the application is
# not started and the web page says which image to flash.


def has_feature(manifest: str, feature: str) -> bool:
    """Whether a firmware's Cargo.toml declares a feature (the developer edition: `dev`)."""
    return feature in tomllib.loads((ROOT / manifest).read_text()).get("features", {})


def dongle_devtools() -> bool:
    """Whether the Dongle Max's developer edition is released: its crate has the feature it needs."""
    return has_feature(f"{DONGLE_DEVTOOLS['crate']}/Cargo.toml", DONGLE_DEVTOOLS["requires_feature"])


def s3_boards() -> list[dict]:
    """The S3 board entries this tree builds: the developer edition once tbr-hub has `dev`."""
    return [b for b in BOARDS if "requires_feature" not in b or has_feature("firmware/hub/Cargo.toml", b["requires_feature"])]


# Zigbee device OTA (tbr-hub feature `ota`) is in every S3 image; its image
# store (`ota-store`, implies `ota`) in the 8 MB images and the ZBBridge-PR2's (16 MB) only.
OTA_STORE_LAYOUTS = {"safeboot-8mb", "safeboot-16mb"}
PRESERVED = {
    "nvs": "Wi-Fi credentials, boot mode, API token",
    "hubdata": "device registry, settings, ZRHP host store (network backup)",
}


# SONOFF Dongle Max (docs/dongle-max.md): the hub in `ota_1` of SONOFF's
# unchanged partition table, booted by SONOFF's bootloader.
DONGLE_STOCK_TABLE_SHA256 = "639d27a0418b260e0242fa6d4c93514bf5273c2ffd22f6229066ebac21f3ca66"
DONGLE_TABLE_SIZE = 0xC00


# The lite edition (docs/lite-edition.md, docs/hmg01-plus.md): the HamGeek
# HMG-01 Plus, 4 MB classic ESP32 without PSRAM, an untested board profile.
# Two images, one per radio firmware, on the safeboot table
# (firmware/lite/partitions-safeboot.csv, docs/safeboot.md: the updater in
# `factory`, the hub in `ota_0` at 0xF0000), with the bootloader (with app
# rollback), partition table, otadata and updater they share. hub-release.yml
# builds both into target-lite/ (not target/: the Dongle Max's ESP-IDF build
# is there), the updater for the classic ESP32 into target-safeboot/
# (tools/build-hub-firmware.sh --layout safeboot-lite).


# The SONOFF Zigbee Bridge Pro (docs/zbbridge-pro.md): `zrh-zbbp`, the lite edition's ZNP image built
# with PSRAM support (its ESP32-D0WD-V3 has 2 MB on GPIO18/GPIO5), a field-tested board profile, on the lite
# safeboot table with a bootloader of its own (the PSRAM build: chip revision 3) and its own updater
# (Wi-Fi only: tools/build-hub-firmware.sh --layout safeboot-zbbp). hub-release.yml builds it into
# target-zbbp/ (another sdkconfig than target-lite/'s).
# CONFIG_ESP32_REV_MIN_3 (no PSRAM cache workaround): chip v3.0 up to ESP-IDF's maximum.


# The AVATTO GW90-TI (docs/avatto-gw90.md): `zrh-gw90`, the lite edition's ZNP image with the full catalog's
# bank slots and the Zigbee OTA image store, a field-tested board profile, on the classic ESP32 gateways' 16 MB
# safeboot table (firmware/gw90/partitions.csv: the updater in `factory`, the hub in `ota_0` at 0x200000,
# hubdata of 8 MiB) with a bootloader of its own (16 MB in its header) and its own updater (the HMG-01
# Plus's, built with this board's profile: `zrh-gw90-` images for 16 MB; tools/build-hub-firmware.sh
# --layout safeboot-gw90). Installed by the web flasher like the HMG-01 Plus's images (the full image at 0x0
# with an erase, after the backup its page asks for; then Improv Serial): its USB bridge resets the ESP32 into
# the ROM loader. hub-release.yml builds it into target-gw90/ (another sdkconfig than target-lite/'s).


# The eWeLink ZB-GW03 (docs/zb-gw03.md): `zrh-gw03`, the lite edition's EZSP image (the EZSP backend alone,
# `Resources::LITE_EZSP`) for its EFR32MG21 with EmberZNet ≥ 7.4, a field-tested board profile, on the lite
# safeboot table with a bootloader of its own build (the lite settings: no PSRAM, app rollback) and its own
# updater (its LAN8720's address and power line: tools/build-hub-firmware.sh --layout safeboot-gw03). No
# USB-serial chip (UART0 on debug pads), so listed by the web flasher with its manual steps, as the Zigbee
# Bridge Pro. hub-release.yml builds it into target-gw03/ (another sdkconfig than target-lite/'s).


# The Egony S3-MG21 coordinator (docs/egony-s3-mg21.md): `zrh-s3-mg21`, the gateway firmware (firmware/s3mg21)
# for its ESP32-S3FH4R2 Super Mini (4 MB flash, 2 MB quad PSRAM, Wi-Fi only) with the EZSP backend alone for the
# carrier's EFR32MG21 (EmberZNet NCP, RTS/CTS), an untested board profile, on the S3's 4 MB safeboot table
# (firmware/hub/partitions-4mb.csv) with a bootloader of its own build (quad PSRAM, app rollback, the console on
# UART0) and its own updater (firmware/safeboot with board-s3mg21: `zrh-s3-mg21-` images for 4 MB;
# tools/build-hub-firmware.sh --layout safeboot-s3mg21). Installed by the web flasher over the V5LAN's CH340C
# (the full image with an erase, after the backup; the BOOT button by hand: no DTR/RTS reset on the harness),
# then Improv Serial. hub-release.yml builds it into target-s3mg21/. Released with it, `zrh-s3-mg21-usj`
# (firmware/s3mg21-usj) for the S3-MG21 on a V5LAN rev1.1S, which has no CH340C: the same image but ESP-IDF's
# console on the S3's USB-Serial-JTAG (the Super Mini's USB-C), its own bootloader (that console) and updater
# (board-s3mg21-usj: the board id s3-mg21-usj, the console on USB-Serial-JTAG; --layout safeboot-s3mg21-usj),
# installed by the web flasher over that port with an erase, after the backup (no Improv: the port
# re-enumerates when the S3 resets). hub-release.yml builds it into target-s3mg21-usj/.


# The SONOFF Dongle Max CC2674P10 (Dongle-MP10, docs/sonoff-dongle-mp10.md): `zrh-mp10`, the gateway firmware
# (firmware/mp10) for its ESP32-S3R8 (16 MB flash, 8 MB octal PSRAM) with the ZNP backend for its CC2674P10
# (SONOFF's Z-Stack coordinator), the CH390 SPI Ethernet and Wi-Fi, an untested board profile, on the S3's 16 MB
# safeboot table (firmware/hub/partitions-16mb.csv, the ZBBridge-PR2's) with a bootloader of its own build (octal
# PSRAM, app rollback, the console on USB-Serial-JTAG) and its own updater (firmware/safeboot with board-mp10:
# `zrh-mp10-` images for 16 MB, the CH390 and Wi-Fi; tools/build-hub-firmware.sh --layout safeboot-mp10).
# Installed by the web flasher over the S3's USB-Serial-JTAG (the full image with an erase, after the backup).
# hub-release.yml builds it into target-mp10/.


# The SONOFF Zigbee Bridge Pro Gen2 (ZBBridge-PR2, docs/sonoff-zbbridge-pr2.md): `zrh-pr2`, tbr-hub with the
# feature board-pr2 (the PR2's pins: the Thread BR board's UART swapped, no RTS/CTS; its LED and buzzer; hub
# mode by default) and the 8 MB images' features, for its octal PSRAM, with firmware/hub/sdkconfig.pr2 (app
# version `zrh-pr2-<version>`, 16 MB, no core dump writer), on the 16 MB safeboot table
# (firmware/hub/partitions-16mb.csv, the GW90-TI's) with a bootloader of its own (16 MB in its header) and its
# own updater (firmware/safeboot with board-pr2: `zrh-pr2-` images for 16 MB with octal PSRAM). Built by
# tools/build-hub-firmware.sh --layout pr2 into target-pr2/ and --layout safeboot-pr2 into target-safeboot-pr2/.
# Installed by the web flasher like the GW90-TI's images (the full image at 0x0 with an erase, after the backup
# its page asks for): the USB-C port is the S3's USB-Serial-JTAG, whose DTR/RTS reset starts the ROM loader.

# The ZBBridge-PR2 with the Matter bridge (docs/matter-bridge.md): `zrh-pr2-matter`, zrh-pr2 with the feature
# matter-bridge (firmware/hub/sdkconfig.matter after sdkconfig.pr2: IPv6; app version `zrh-pr2-matter-<version>`),
# built by tools/build-hub-firmware.sh --layout pr2-matter into target-pr2-matter/. Experimental and opt-in, with
# rs-matter's test attestation (vendor 0xFFF1, the Matter SDK's development DAC): not certified. Its own board id
# is its update channel: the hub's update check and Home Assistant's update entity look up the running image's
# board id, so a zrh-pr2 hub is never offered it and it is never offered zrh-pr2; switching is an explicit upload
# of the other image's app file (the updater takes `zrh-pr2-` images, both) or a USB install. It shares zrh-pr2's
# bootloader, partition table, otadata and updater (the same files), with its own app and full flash image.


def edition_field(spec: dict) -> dict:
    """The manifest's `edition`: only for an image of another edition than the full one."""
    return {"edition": spec["edition"]} if spec["edition"] != "full" else {}


def usb_erase_field(spec: dict) -> dict:
    """`usb_erase` only where the web flasher erases first (absent means it does not)."""
    return {"usb_erase": True} if spec["usb_erase"] else {}


def improv_field(spec: dict) -> dict:
    """`improv`: Improv Serial's Wi-Fi setup after the install, where the image has it."""
    return {"improv": {"firmware": spec["firmware"], "wait_time": spec["improv"]}} if spec["improv"] else {}


# esp_app_desc_t.version in an app image: after the 24-byte image header and the first segment's
# 8-byte header (the app description is the first segment's start), at offset 16 of the description.
APP_DESC_VERSION = 0x30


def dongle_precheck(otadata_off: int, otadata_size: int, ota1_off: int, ota1_file: str) -> list[str]:
    """Commands that check the dongle before either install route. Sector 0 of otadata must hold
    SONOFF's seq 1 (its application in ota_0), and sector 1 be blank, or hold this release's
    sector with a zrh-donglem image in ota_1 (a hub installed with the USB parts). SONOFF's own
    updater puts its application into ota_1 with seq 2: once that application confirmed itself
    the entry is byte-identical to ours, so the app version at the start of ota_1 tells them
    apart. Stock confirm or a hub self-update (seq 3 and up) leave other entries. In those states
    the parts would overwrite the running application or not be booted."""
    return [
        f"esptool --chip esp32 --port <PORT> read-flash 0x{otadata_off:X} 0x{otadata_size:X} otadata.bin",
        f"esptool --chip esp32 --port <PORT> read-flash 0x{ota1_off:X} 0x100 ota1.bin",
        "python3 -c \"d=open('otadata.bin','rb').read(); s=open('" + ota1_file + "','rb').read(); "
        "a=open('ota1.bin','rb').read(); "
        "print('OK' if d[:4]==bytes([1,0,0,0]) and (d[4096:]==bytes([255])*4096 or "
        f"(d[4096:]==s and a[{APP_DESC_VERSION:#x}:{APP_DESC_VERSION + 12:#x}]==b'" + DONGLE["firmware"] + "-')) "
        "else 'STOP: not the stock otadata or no hub in ota_1, see docs/dongle-max.md')\"",
    ]


def dongle_install_steps(precheck: list[str]) -> list[str]:
    """Shown by the web flasher instead of an install button (it renders the esptool writes from `flash`)."""
    return [
        "First, for either route, over USB: back up the whole flash (esptool read-flash 0 ALL; it holds "
        "the dongle's credentials, keep it private) and check otadata and the start of ota_1: "
        + "; then ".join(precheck) + ". "
        "Continue only on OK (sector 0: SONOFF's seq 1, its application in ota_0; sector 1 blank, or this "
        "release's otadata sector with a zrh-donglem image in ota_1 after a USB install). Anything else "
        "(SONOFF's own updater moved its application to ota_1, stock confirm, a hub self-update): stop, "
        "see docs/dongle-max.md.",
        "Recommended: SONOFF's web console of the dongle (http://<dongle address>/), Firmware > "
        "ESP32-D0WDR2-V3 > Upload & Flash Firmware, with the app file. SONOFF's firmware writes it into "
        "the other slot, ota_1, and selects it (not yet verified on hardware).",
        "Or over USB with esptool (below): write the app first, then the otadata sector. Never erase the "
        "chip and never write a merged image: SONOFF's bootloader, partition table, nvs and files must stay.",
        "SONOFF's firmware comes back with the console command stock confirm, or by writing the backup's "
        "otadata sector 1 (0x5D000, 4 KiB) back. A hub already running is updated through Settings > Hub "
        "firmware in its web UI.",
        "First boot: console on the same port at 115200 8N1 (token prints the API token); the web UI "
        "is at http://<address>/ once Ethernet (DHCP) or Wi-Fi (wifi set <ssid> <password>) is up.",
    ]


# What the Dongle Max install leaves alone: (name, partition or (offset, size), what).
PRESERVED_DONGLE = [
    ("bootloader", (0x1000, 0x7000), "SONOFF's ESP-IDF v5.2.1 second-stage bootloader"),
    ("partition_table", (0x8000, 0x1000), "SONOFF's stock table, unchanged"),
    ("nvs", "nvs", "SONOFF's settings and credentials; the hub adds its own namespace zrh"),
    ("otadata sector 0", "otadata", "SONOFF's entry selecting ota_0"),
    ("phy_init", "phy_init", "RF calibration data"),
    ("ota_0", "ota_0", "SONOFF's application, kept until the hub's first self-update"),
    ("files", "files", "SONOFF's LittleFS (config, device info, MG24 factory data); at its first boot "
     "the hub copies SONOFF's blocks into a reserved area of it and keeps its own data there "
     "(stock confirm writes them back)"),
]
OTADATA_SECTOR = 0x1000


class ReleaseError(Exception):
    pass


# The release keys (docs/release-signing.md): slot 0 the current key, slot 1 the next one
# (crates/hub-update/build.rs reads the same files).
KEY_FILES = ("keys/release-manifest-ed25519.pub.pem", "keys/release-manifest-ed25519-2.pub.pem")
SPKI_ED25519 = bytes.fromhex("302a300506032b6570032100")
# hub_update::release: the trust marker in the updater's custom app description.
TRUST_OFFSET = 24 + 8 + 256
TRUST_MAGIC = b"ZRH-TRUST/1\n"
TRUST_LEN = 12 + 4 + 64


def release_keys(root: Path = ROOT) -> list[bytes | None]:
    """The raw public keys of `keys/` per slot (`None`: no file)."""
    out = []
    for name in KEY_FILES:
        path = root / name
        if not path.exists():
            out.append(None)
            continue
        body = "".join(l for l in path.read_text().splitlines() if not l.startswith("-----"))
        der = base64.b64decode(body)
        if len(der) != 44 or not der.startswith(SPKI_ED25519):
            raise ReleaseError(f"{name}: not an Ed25519 public key (openssl pkey -pubout)")
        out.append(der[12:])
    return out


def key_id(raw: bytes) -> str:
    return hashlib.sha256(raw).digest()[:8].hex()


def trust_marker(image: bytes) -> list[bytes | None] | None:
    """The release keys an app image's trust marker names (slot 0, slot 1); `None`: no marker."""
    m = image[TRUST_OFFSET:TRUST_OFFSET + TRUST_LEN]
    if len(m) < TRUST_LEN or m[:12] != TRUST_MAGIC:
        return None
    return [m[16 + 32 * i:48 + 32 * i] if m[12] & (1 << i) else None for i in range(2)]


def check_trust(name: str, image: bytes, keys: list[bytes | None]) -> None:
    """An updater image carries the trust marker of `keys` (those of keys/): it checks signatures with them."""
    found = trust_marker(image)
    if found is None:
        raise ReleaseError(f"{name}: no trust marker at 0x{TRUST_OFFSET:X} (the updater's .rodata_custom_desc)")
    if found != keys:
        ids = lambda ks: [key_id(k) if k else None for k in ks]
        raise ReleaseError(f"{name}: its trust marker names keys {ids(found)}, keys/ has {ids(keys)}")


# The Linux binaries (hub-release.yml jobs linux and linux-mips): the tier-2 ones are required.
LINUX_ARCHES = {"x86_64": True, "aarch64": True, "armv7": True, "mips": False, "mipsel": False}


# The release's manifests (docs/release-signing.md, "Two manifests"). `release-manifest-full.json` is everything
# this tool knows about the release: every board's files and offsets, its install steps, notes, radio and checks
# (the web flasher's input, the passport's and the release notes'). `release-manifest.json`, the one the release
# key signs, is what the hub's updaters, Home Assistant and the hub read: the release's identity and per board its
# id, family, edition, PSRAM variant, versions and its app (and in-band update) file, plus the full manifest's
# size and SHA-256 in `extra_files`, so the signature covers that too.
FULL_MANIFEST = "release-manifest-full.json"
MANIFEST = "release-manifest.json"
# The signed manifest's size limit, the smallest reader's: zrh-safeboot up to 0.2.0 (the classic ESP32's updater,
# no PSRAM) reads it whole into one buffer that doubles from 4 KiB, so 32 KiB stays one 32 KiB block; the next
# doubling asks for 128 KiB, more than that chip's largest free block (110 592 B before the download, 47 104 B
# at 68 KB on the lab unit): hub 0.7.0's 83 601 B manifest restarted those updaters. Updaters from 0.2.1 on read
# it as it streams (`hub_update::release::ManifestScan`).
UPDATER_MANIFEST_MAX = 32 * 1024
# The signed manifest's `extra_files` role of the full one.
FULL_ROLE = "full release manifest"
# What the signed manifest keeps of the release and of each board (the rest is in the full manifest).
LEAN_TOP = ("schema", "product", "name", "repository", "tag", "version", "prerelease", "channel", "commit",
            "build_id", "date", "zrhp", "components", "toolchain", "trust", "signature")
LEAN_BOARD = ("id", "product", "firmware", "edition", "chip_family", "chip", "flash_size", "psram", "features",
              "app_version", "safeboot_version", "layout", "experimental", "hardware_tested", "fw_update")
LEAN_FILE = ("name", "size", "sha256", "offset", "partition")


def lean_manifest(full: dict, full_entry: dict) -> dict:
    """The signed manifest of `full` (written as `full_entry`): see FULL_MANIFEST."""
    lean = {k: full[k] for k in LEAN_TOP if k in full}
    lean["extra_files"] = [{"role": FULL_ROLE, **full_entry}]
    boards = []
    for b in full["boards"]:
        entry = {k: b[k] for k in LEAN_BOARD if k in b}
        app = (b.get("files") or {}).get("app")
        if isinstance(app, dict):
            entry["files"] = {"app": {k: app[k] for k in LEAN_FILE if k in app}}
        boards.append(entry)
    lean["boards"] = boards
    return lean


def write_manifests(out: Path, manifest: dict) -> int:
    """The full manifest, then the signed one that names it; the signed one's size (UPDATER_MANIFEST_MAX)."""
    full = out / FULL_MANIFEST
    full.write_text(json.dumps(manifest, indent=2) + "\n")
    text = json.dumps(lean_manifest(manifest, file_entry(full, None)), indent=1) + "\n"
    size = len(text.encode())
    if size > UPDATER_MANIFEST_MAX:
        raise ReleaseError(f"{MANIFEST}: {size} B, more than the {UPDATER_MANIFEST_MAX} B the deployed updaters "
                           "can hold (UPDATER_MANIFEST_MAX): move fields to the full manifest")
    (out / MANIFEST).write_text(text)
    return size


def read_full_manifest(out: Path) -> dict:
    """The release set's full manifest (a set from before the split: its one manifest)."""
    full = out / FULL_MANIFEST
    return json.loads((full if full.is_file() else out / MANIFEST).read_text())


def load_manifest(path: Path) -> dict:
    """The full manifest of `path`: the file itself, or, for a signed manifest that names one (`extra_files`
    role "full release manifest"), that file next to it, checked against the entry's size and SHA-256."""
    m = json.loads(path.read_text())
    entry = next((f for f in m.get("extra_files") or [] if isinstance(f, dict) and f.get("role") == FULL_ROLE), None)
    if entry is None:
        return m
    full = path.with_name(str(entry.get("name")))
    data = full.read_bytes() if full.is_file() else b""
    if len(data) != entry.get("size") or hashlib.sha256(data).hexdigest() != entry.get("sha256"):
        raise ReleaseError(f"{path}: names {entry.get('name')}, which is not there or another file")
    return json.loads(data)


# Made from the manifest after it (tools/passport.py), so listed with the Linux binaries.
PASSPORT = "compat-passport.json"


def add_linux(out: Path, linux: Path, version: str) -> list[str]:
    """The Linux binaries of `linux/` (`zigbee-rs-hub-<arch>`) into the release set `out/`: copied as
    `zigbee-rs-hub-<version>-linux-<arch>`, listed in the manifest's `extra_files` (so its signature and
    the image statements cover them) and in SHA256SUMS; so is the compatibility passport when `out/` has
    it. The architectures added."""
    m = read_full_manifest(out)
    if m.get("version") != version:
        raise ReleaseError(f"{out / FULL_MANIFEST} is for {m.get('version')}, not {version}")
    passport = out / PASSPORT
    if passport.is_file() and not any(f.get("name") == PASSPORT for f in m.get("extra_files", [])):
        m.setdefault("extra_files", []).append({"role": "compatibility passport", **file_entry(passport, None)})
    added = []
    for arch, required in LINUX_ARCHES.items():
        src = linux / f"zigbee-rs-hub-{arch}"
        if not src.is_file():
            if required:
                raise ReleaseError(f"no {arch} binary ({src})")
            continue
        dst = out / f"zigbee-rs-hub-{version}-linux-{arch}"
        dst.write_bytes(src.read_bytes())
        dst.chmod(0o755)
        m.setdefault("extra_files", []).append({"role": f"Linux {arch} static binary", **file_entry(dst, None)})
        added.append(arch)
    write_manifests(out, m)
    names = sorted(p.name for p in out.iterdir() if p.is_file() and p.name != "SHA256SUMS")
    (out / "SHA256SUMS").write_text("".join(f"{sha256(out / n)}  {n}\n" for n in names))
    return added


def channel(version: str) -> str:
    """`stable`, `prerelease` (`-rc.1`, `-beta.2`) or `dev` (`-dev.1`: a development build, never signed)."""
    pre = version.partition("-")[2]
    if not pre:
        return "stable"
    return "dev" if pre.split(".")[0].startswith("dev") else "prerelease"


def run(*cmd: str, env: dict | None = None) -> None:
    print("+", " ".join(cmd), flush=True)
    subprocess.run(cmd, check=True, cwd=ROOT, env={**os.environ, **(env or {})})


def sha256(path: Path) -> str:
    return hashlib.sha256(path.read_bytes()).hexdigest()


def file_entry(path: Path, offset: int | None) -> dict:
    entry = {"name": path.name, "size": path.stat().st_size, "sha256": sha256(path)}
    if offset is not None:
        entry["offset"] = offset
    return entry


def partitions(csv: Path) -> dict[str, tuple[int, int]]:
    out = {}
    for line in csv.read_text().splitlines():
        line = line.split("#", 1)[0].strip()
        if line:
            f = [x.strip() for x in line.split(",")]
            out[f[0]] = (int(f[3], 0), int(f[4], 0))
    return out


def app_version(image: bytes) -> str:
    desc = 24 + 8
    if image[0] != 0xE9 or int.from_bytes(image[desc:desc + 4], "little") != APP_DESC_MAGIC:
        raise ReleaseError("no esp_app_desc_t in the app image")
    return image[desc + 16:desc + 48].split(b"\0", 1)[0].decode()


# esp_app_desc_t.app_elf_sha256 in an app image (make-app-image.sh --elf-sha256-offset 0xb0).
APP_ELF_SHA256 = 0xB0
ELF_SUMS = "ELF-SHA256SUMS"
# A board entry's (archive name, ELF), taken out before the manifest is written.
ELF_KEY = "_elf"


# The Matter bridge (tbr-hub's feature matter-bridge, with the test attestation) in an ELF: its
# thread (tbr_hub::matter::matter_thread) and its crates' symbols (hub_matter, rs-matter's crates,
# whose test device holds the test DAC).
MATTER_SYMBOLS = (b"matter_thread", b"hub_matter", b"rs_matter")


def check_matter(board: str, elf: Path, matter: bool) -> None:
    """The Matter bridge in `zrh-pr2-matter` (`matter`), all of it; in no other released image."""
    data = elf.read_bytes()
    found = [s.decode() for s in MATTER_SYMBOLS if s in data]
    if matter and len(found) != len(MATTER_SYMBOLS):
        missing = [s.decode() for s in MATTER_SYMBOLS if s.decode() not in found]
        raise ReleaseError(f"{board}: {elf} lacks the Matter bridge ({', '.join(missing)}): build it with "
                           "tools/build-hub-firmware.sh --layout pr2-matter")
    if not matter and found:
        raise ReleaseError(f"{board}: {elf} has the Matter bridge ({', '.join(found)}); only zrh-pr2-matter "
                           "is released with it")


def check_elf(board: str, image: bytes, elf: Path, matter: bool = False) -> str:
    """The SHA-256 of `elf`, the ELF the app `image` was made from (the image carries it: a
    crash record names its firmware by it); the Matter bridge in it exactly when `matter`
    (zrh-pr2-matter)."""
    want = sha256(elf)
    if image[APP_ELF_SHA256:APP_ELF_SHA256 + 32].hex() != want:
        raise ReleaseError(f"{board}: the app image was not made from {elf} (ELF SHA-256)")
    check_matter(board, elf, matter)
    return want


def elf_archive(elfs: list[tuple[str, Path]], out: Path, version: str, epoch: int) -> dict:
    """`zigbee-rs-hub-<version>-elf.tar.zst` in `out`: each (name, ELF) as `name`, and
    ELF-SHA256SUMS; reproducible (sorted, mtime `epoch`, no owner), `zstd -19`."""
    name = f"zigbee-rs-hub-{version}-elf.tar.zst"
    tar_path = out / f".{name}.tar"
    elfs = sorted(elfs)
    sums = {n: sha256(p) for n, p in elfs}

    def info(arcname: str, size: int) -> tarfile.TarInfo:
        i = tarfile.TarInfo(arcname)
        i.size, i.mtime, i.mode, i.uid, i.gid, i.uname, i.gname = size, epoch, 0o644, 0, 0, "", ""
        return i

    with tarfile.open(tar_path, "w", format=tarfile.GNU_FORMAT) as tar:
        text = "".join(f"{sums[n]}  {n}\n" for n, _ in elfs).encode()
        tar.addfile(info(ELF_SUMS, len(text)), io.BytesIO(text))
        for n, p in elfs:
            with p.open("rb") as f:
                tar.addfile(info(n, p.stat().st_size), f)
    run("zstd", "-q", "-19", "-T0", "-f", "--rm", str(tar_path), "-o", str(out / name))
    return {"role": "the ELFs of the hub images with ELF-SHA256SUMS, to decode crash reports "
                    "(backtraces, core dumps): match the report's ELF SHA-256",
            **file_entry(out / name, None), "elf_sha256": sums}


def app_build_time(image: bytes) -> str:
    """esp_app_desc_t time and date (empty with CONFIG_APP_COMPILE_TIME_DATE=n)."""
    desc = 24 + 8
    return " ".join(image[desc + o:desc + o + 16].split(b"\0", 1)[0].decode() for o in (80, 96)).strip()


BUILD_MARKER = re.compile(rb"tbr-hub-build:features=([a-z0-9,-]*);psram=(quad|octal);coredump=(flash|none);")
# Any tbr-hub marker (also an older one without `coredump=`): never in another firmware's image.
ANY_BUILD_MARKER = re.compile(rb"tbr-hub-build:features=")


def build_marker(image: bytes) -> tuple[list[str], str, str]:
    """Features, PSRAM mode and core dump writer (`flash`, `none`) tbr-hub
    marks in its image (src/resources.rs)."""
    found = set(BUILD_MARKER.findall(image))
    if len(found) != 1:
        raise ReleaseError(f"expected one tbr-hub build marker in the app image, found {len(found)}")
    features, psram, coredump = found.pop()
    return [f for f in features.decode().split(",") if f], psram.decode(), coredump.decode()


def coredump_partition(spec: dict) -> bool:
    """Whether the board's table has a `coredump` partition (data, subtype coredump)."""
    for line in (ROOT / spec["csv"]).read_text().splitlines():
        f = [x.strip() for x in line.split("#", 1)[0].split(",")]
        if len(f) > 2 and f[1] == "data" and f[2] == "coredump":
            return True
    return False


def check_build(spec: dict, features: list[str], psram: str, coredump: str) -> None:
    """The features, PSRAM mode and core dump writer marked in an image
    against its board entry: the writer (`coredump=flash`) exactly when the
    board's table has its partition (the 4 MB images are built with
    firmware/hub/sdkconfig.4mb, without it)."""
    if "ota" not in features and "ota-store" not in features:
        raise ReleaseError(f"{spec['id']}: image built without Zigbee device OTA (features {features}); "
                           "every S3 image has it")
    store = "ota-store" in features
    if store != (spec["layout"] in OTA_STORE_LAYOUTS):
        raise ReleaseError(f"{spec['id']}: image built {'with' if store else 'without'} the OTA image store "
                           f"(features {features}); it belongs to the 8 MB and 16 MB images only")
    if sorted(features) != sorted(spec["features"]) or psram != spec["psram"]:
        raise ReleaseError(f"{spec['id']}: image built with features {features} for {psram} PSRAM, "
                           f"the board entry says {spec['features']} for {spec['psram']} "
                           "(rebuild with tools/build-hub-firmware.sh)")
    want = "flash" if coredump_partition(spec) else "none"
    if coredump != want:
        raise ReleaseError(f"{spec['id']}: image built with core dump writer {coredump!r}, its table "
                           f"({spec['csv']}) wants {want!r} (rebuild with tools/build-hub-firmware.sh)")


def idf_bootloader() -> Path:
    """The bootloader of the tbr-hub ESP-IDF build (the esp-idf-sys output
    whose sdkconfig names the hub)."""
    found = []
    for out in glob.glob(str(TARGET / "build/esp-idf-sys-*/out")):
        sdkconfig = Path(out, "sdkconfig")
        boot = Path(out, "build/bootloader/bootloader.bin")
        if boot.is_file() and sdkconfig.is_file() and f'CONFIG_APP_PROJECT_VER="{BOARDS[0]["firmware"]}-' in sdkconfig.read_text():
            found.append(boot)
    if len(found) != 1:
        raise ReleaseError(f"expected one tbr-hub ESP-IDF bootloader, found {found}")
    return found[0]


def cargo_version(manifest: str) -> str:
    return re.search(r'^version = "([^"]+)"', (ROOT / manifest).read_text(), re.M).group(1)


def otadata_ota0(size: int) -> bytes:
    """The `otadata` of a USB install: sector 0 selects `ota_0` (seq 1, valid: no trial), sector 1
    blank. Without it the bootloader would start the updater (`factory`)."""
    spec = importlib.util.spec_from_file_location("make_otadata", ROOT / "tools/make-otadata.py")
    otadata = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(otadata)
    if otadata.slot(1, ota_slots=1) != 0:
        raise ReleaseError("otadata seq 1 must select ota_0")
    data = otadata.sector(1) + b"\xff" * (size - OTADATA_SECTOR)
    if len(data) != size:
        raise ReleaseError(f"otadata of {size} B")
    return data


def build_safeboot(out: Path, flash_size: str, slot: int, suffix: str) -> tuple[Path, str, Path]:
    """The updater's image for `flash_size` (its header), checked against its slot; (image, version, ELF)."""
    version = cargo_version("firmware/safeboot/Cargo.toml")
    image = out / f"zrh-safeboot-{version}-{suffix}.bin"
    elf = ROOT / SAFEBOOT_TARGET / BOARDS[0]["rust_target"] / "release" / "zrh-safeboot"
    if not image.exists():
        run("tools/make-app-image.sh", "release", str(image), "zrh-safeboot",
            env={"FLASH_SIZE": flash_size, "MAX_APP_BYTES": str(slot), "TARGET_DIR": str(ROOT / SAFEBOOT_TARGET)})
    data = image.read_bytes()
    if app_version(data) != f"zrh-safeboot-{version}":
        raise ReleaseError(f"zrh-safeboot reports {app_version(data)!r}, Cargo.toml {version}")
    if app_build_time(data):
        raise ReleaseError("zrh-safeboot carries a build time: CONFIG_APP_COMPILE_TIME_DATE must stay off")
    if ANY_BUILD_MARKER.search(data):
        raise ReleaseError("the updater image carries a tbr-hub build marker")
    check_trust(image.name, data, release_keys())
    return image, version, elf


def build_board(spec: dict, version: str, out: Path, boot_src: Path) -> dict:
    # The S3 entries have no experimental, web_install, usb_erase or improv field: the flasher's defaults
    # (installable, no erase, no Improv), and no hardware status. An image that says otherwise has no field here.
    implied = {"experimental": False, "web_install": True, "usb_erase": False, "improv": None}
    if any(spec[k] != v for k, v in implied.items()):
        raise ReleaseError(f"{spec['id']}: an S3 entry has no field for "
                           + ", ".join(f"{k}={spec[k]!r}" for k, v in implied.items() if spec[k] != v))
    stem = f"{spec['firmware']}-{version}-{spec['id'].removeprefix('thread-br-s3-hub-')}"
    size = spec["flash_size"]
    parts = partitions(ROOT / spec["csv"])
    app_off, slot = parts[spec["app_partition"]]
    if slot < spec["max_app"]:
        raise ReleaseError(f"{spec['id']}: slot {slot} smaller than the checked limit")
    app = out / f"{stem}-app.bin"
    table = out / f"{stem}-partition-table.bin"
    boot = out / f"{stem}-bootloader.bin"
    merged = out / f"{stem}-merged.bin"
    env = {"FLASH_SIZE": size, "MAX_APP_BYTES": str(slot), "TARGET_DIR": str(ROOT / spec["target"])}
    elf = ROOT / spec["target"] / spec["rust_target"] / "release" / spec["package"]
    if "elf" in spec:
        # In the variant's target directory (built first, see hub-release.yml).
        elf = ROOT / spec["target"] / spec["elf"]
        if not elf.is_file():
            raise ReleaseError(f"{spec['id']}: {elf.relative_to(ROOT)} missing (build it first, see hub-release.yml)")
        env["ELF"] = str(elf)
    run("tools/make-app-image.sh", "release", str(app), spec["package"], env={**env, "CHIP": spec["chip"]})
    run("tools/make-partition-table.sh", spec["csv"], str(table), size)
    # The bootloader configures the flash from its own header: give it the board's size.
    run("esptool", "--chip", spec["chip"], "merge-bin", "--flash-size", size, "-o", str(boot), "0x0", str(boot_src))
    files = {
        "bootloader": file_entry(boot, 0),
        "partition_table": file_entry(table, 0x8000),
    }
    flash = ["bootloader", "partition_table"]
    images = ["0x0", str(boot), "0x8000", str(table)]
    otadata = out / f"{stem}-otadata.bin"
    otadata.write_bytes(otadata_ota0(parts["otadata"][1]))
    files["otadata"] = file_entry(otadata, parts["otadata"][0])
    flash.append("otadata")
    images += [hex(parts["otadata"][0]), str(otadata)]
    sb_off, sb_slot = parts[SAFEBOOT_PARTITION]
    safeboot, safeboot_version, safeboot_elf = build_safeboot(out, size, sb_slot, spec["updater_suffix"])
    files["safeboot"] = file_entry(safeboot, sb_off)
    flash.append("safeboot")
    images += [hex(sb_off), str(safeboot)]
    files["app"] = file_entry(app, app_off)
    flash.append("app")
    images += [hex(app_off), str(app)]
    run("esptool", "--chip", spec["chip"], "merge-bin", "--flash-size", size, "--pad-to-size", size,
        "-o", str(merged), *images)
    files = {"merged": file_entry(merged, 0), **files}

    data = merged.read_bytes()
    for role in flash:
        item = files[role]
        piece = (out / item["name"]).read_bytes()
        if data[item["offset"]:item["offset"] + len(piece)] != piece:
            raise ReleaseError(f"{spec['id']}: {role} differs inside the merged image")
    reported = app_version(app.read_bytes())
    if reported != f"{spec['firmware']}-{version}":
        raise ReleaseError(f"app reports {reported!r}, the tag says {spec['firmware']}-{version}")
    check_build(spec, *build_marker(app.read_bytes()))
    return {
        "id": spec["id"],
        "elf_sha256": check_elf(spec["id"], app.read_bytes(), elf),
        ELF_KEY: (f"{stem}.elf", elf),
        "title": spec["title"],
        "product": "zigbee-rs-hub",
        "firmware": spec["firmware"],
        "chip": spec["chip"],
        "chip_family": spec["chip_family"],
        "flash_size": size,
        "layout": spec["layout"],
        "psram": spec["psram"],
        "features": spec["features"],
        **{k: spec[k] for k in ("edition", "size_group", "size_group_title") if k in spec},
        "match": spec["match"],
        # RFC 0001 decision Q2 (from the board's status: a unit ran the hub).
        "hardware_tested": spec["hardware_tested"],
        "note": spec["note"],
        "connect": spec["connect"],
        "connect_steps": CONNECT_STEPS,
        "app_version": reported,
        "safeboot_version": f"zrh-safeboot-{safeboot_version}",
        "safeboot_elf_sha256": check_elf(spec["id"] + " updater", safeboot.read_bytes(), safeboot_elf),
        "files": files,
        "flash": flash,
        "preserved": [{"name": name, "offset": parts[name][0], "size": parts[name][1], "what": what}
                      for name, what in PRESERVED.items()],
        "fw_update": None,
    }


# esptool's image header fields (esp_image_header_t).
FLASH_MODES = {0: "qio", 1: "qout", 2: "dio", 3: "dout"}
FLASH_SIZES = {0: "1MB", 1: "2MB", 2: "4MB", 3: "8MB", 4: "16MB", 5: "32MB", 6: "64MB", 7: "128MB"}
FLASH_FREQS = {0: "40m", 1: "26m", 2: "20m", 0xF: "80m"}
CHIP_IDS = {0: "esp32", 9: "esp32s3"}


def image_header(image: bytes) -> dict:
    """Chip, flash parameters and revision range in an ESP app image header."""
    if len(image) < 24 or image[0] != 0xE9:
        raise ReleaseError("not an ESP app image")
    return {
        "chip": CHIP_IDS.get(int.from_bytes(image[12:14], "little"), f"id {int.from_bytes(image[12:14], 'little')}"),
        "flash_mode": FLASH_MODES.get(image[2], f"mode {image[2]}"),
        "flash_size": FLASH_SIZES.get(image[3] >> 4, f"size {image[3] >> 4}"),
        "flash_freq": FLASH_FREQS.get(image[3] & 0xF, f"freq {image[3] & 0xF}"),
        "min_rev_full": int.from_bytes(image[15:17], "little"),
        "hash_appended": image[23] == 1,
    }


def check_dongle_app(image: bytes, version: str) -> None:
    """What SONOFF's bootloader and its web console upload need (docs/dongle-max.md)."""
    reported = app_version(image)
    if reported != f"{DONGLE['firmware']}-{version}":
        raise ReleaseError(f"{DONGLE['firmware']} reports {reported!r}, the release is {version}")
    if ANY_BUILD_MARKER.search(image):
        raise ReleaseError("the Dongle Max image carries a tbr-hub build marker")
    header = image_header(image)
    want = {"chip": DONGLE["chip"], "flash_mode": "dio", "flash_size": DONGLE["flash_size"],
            "flash_freq": DONGLE["flash_freq"], "min_rev_full": DONGLE["min_rev_full"], "hash_appended": True}
    if header != want:
        raise ReleaseError(f"{DONGLE['firmware']} image header {header}, SONOFF's bootloader needs {want}")


def dongle_otadata() -> bytes:
    """The otadata sector 1 entry that selects ota_1 over SONOFF's seq 1 in sector 0 (tools/make-otadata.py)."""
    spec = importlib.util.spec_from_file_location("make_otadata", ROOT / "tools/make-otadata.py")
    otadata = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(otadata)
    if otadata.slot(2) != 1 or otadata.slot(1) != 0:
        raise ReleaseError("otadata seq 2 must select ota_1")
    return otadata.sector(2)


def build_dongle(version: str, out: Path, devtools: bool = False) -> dict:
    """The Dongle Max entry; `devtools`: its developer edition (zrh-donglem feature `dev`, built
    into target-devtools/ by hub-release.yml), sharing the otadata sector."""
    spec = DONGLE
    if cargo_version("firmware/donglem/Cargo.toml") != version:
        raise ReleaseError(f"firmware/donglem/Cargo.toml is at {cargo_version('firmware/donglem/Cargo.toml')}, "
                           f"the release is {version} (the hub images of one release share its version)")
    parts = partitions(ROOT / spec["csv"])
    app_off, slot = parts[spec["app_partition"]]
    otadata_off, otadata_size = parts["otadata"]
    if otadata_size != 2 * OTADATA_SECTOR:
        raise ReleaseError(f"Dongle Max otadata is {otadata_size} B, expected two sectors")
    table = ROOT / DONGLE["target_dir"] / f"partitions-{DONGLE['firmware'].removeprefix('zrh-')}.bin"
    table.parent.mkdir(parents=True, exist_ok=True)
    run("tools/make-partition-table.sh", spec["csv"], str(table), spec["flash_size"])
    if sha256(table) != DONGLE_STOCK_TABLE_SHA256 or table.stat().st_size != DONGLE_TABLE_SIZE:
        raise ReleaseError(f"{spec['csv']} no longer generates SONOFF's stock partition table")
    stem = f"{DONGLE['firmware']}-{version}"
    app = out / f"{stem}{DONGLE_DEVTOOLS['id'].removeprefix(DONGLE['id']) if devtools else ''}-app.bin"
    env = {"CHIP": DONGLE["chip"], "FLASH_SIZE": spec["flash_size"], "FLASH_FREQ": spec["flash_freq"],
           "MIN_REV_FULL": str(spec["min_rev_full"]), "MAX_APP_BYTES": str(slot)}
    elf = ROOT / DONGLE["target_dir"] / DONGLE["rust_target"] / "release" / DONGLE["package"]
    if devtools:
        elf = ROOT / DONGLE_DEVTOOLS["target_dir"] / DONGLE["rust_target"] / "release" / DONGLE["package"]
        if not elf.is_file():
            raise ReleaseError(f"{elf.relative_to(ROOT)} missing (build {DONGLE['firmware']} --features {DONGLE_DEVTOOLS['requires_feature']} first, see hub-release.yml)")
        env["TARGET_DIR"] = str(ROOT / DONGLE_DEVTOOLS["target_dir"])
    run("tools/make-app-image.sh", "release", str(app), DONGLE["package"], env=env)
    check_dongle_app(app.read_bytes(), version)
    otadata = out / f"{stem}-otadata-ota1.bin"
    otadata.write_bytes(dongle_otadata())
    entry = dongle_entry(version, parts, file_entry(app, app_off), file_entry(otadata, otadata_off + OTADATA_SECTOR),
                         devtools)
    entry["elf_sha256"] = check_elf(entry["id"], app.read_bytes(), elf)
    entry[ELF_KEY] = (app.name.removesuffix("-app.bin") + ".elf", elf)
    return entry


def dongle_entry(version: str, parts: dict[str, tuple[int, int]], app: dict, otadata: dict,
                 devtools: bool = False) -> dict:
    spec = DONGLE
    # The developer edition: its own image (id, title, features, edition), on the standard one's table.
    own = {**spec, **DONGLE_DEVTOOLS} if devtools else spec
    preserved = []
    for name, where, what in PRESERVED_DONGLE:
        offset, size = where if isinstance(where, tuple) else parts[where]
        if name.startswith("otadata"):
            size = OTADATA_SECTOR
        preserved.append({"name": name, "offset": offset, "size": size, "what": what})
    otadata_off, otadata_size = parts["otadata"]
    precheck = dongle_precheck(otadata_off, otadata_size, parts[spec["app_partition"]][0], otadata["name"])
    return {
        "id": own["id"],
        "title": own["title"],
        "product": "zigbee-rs-hub",
        "firmware": spec["firmware"],
        "chip": spec["chip"],
        "chip_family": spec["chip_family"],
        "flash_size": spec["flash_size"],
        "layout": spec["layout"],
        "psram": spec["psram"],
        "features": own["features"],
        **edition_field(own),
        "experimental": spec["experimental"],
        # RFC 0001 decision Q2: the web flasher asks before installing an image no unit has run.
        "hardware_tested": spec["hardware_tested"],
        "hardware_status": spec["hardware_status"],
        # Never through ESP Web Tools: its "Erase device" (and the erase manifest) wipes the
        # whole chip, SONOFF's bootloader, table, nvs and factory data with it.
        "web_install": spec["web_install"],
        **usb_erase_field(spec),
        **improv_field(spec),
        "note": spec["note"],
        "connect": spec["connect"],
        "install_steps": dongle_install_steps(precheck),
        # Before either route: read otadata and go on only on OK (dongle_precheck).
        "precheck": precheck,
        "app_version": f"{spec['firmware']}-{version}",
        "files": {
            "app": {**app, "partition": spec["app_partition"],
                    "use": "SONOFF's web console (Upload & Flash Firmware) or USB"},
            "otadata_ota1": {**otadata, "partition": "otadata",
                             "use": "USB only: otadata sector 1, seq 2, selects ota_1"},
        },
        # USB write order: the app first, so a failed write leaves SONOFF's application selected.
        "flash": ["app", "otadata_ota1"],
        "stock_partition_table": {"offset": 0x8000, "size": DONGLE_TABLE_SIZE, "sha256": DONGLE_STOCK_TABLE_SHA256},
        "preserved": preserved,
        "fw_update": None,
    }


def check_lite_sdkconfig(text: str) -> None:
    """The lite ESP-IDF build: no PSRAM, no TLS, 4 MB flash, a bootloader with app rollback (the
    updater's trial; as ci.yml checks), no ESP-IDF error name table (codes as hex)."""
    lines = set(text.splitlines())
    if "CONFIG_SPIRAM=y" in lines:
        raise ReleaseError("PSRAM support in the lite build")
    for want in ("CONFIG_MBEDTLS_TLS_DISABLED=y", 'CONFIG_ESPTOOLPY_FLASHSIZE="4MB"',
                 "CONFIG_BOOTLOADER_APP_ROLLBACK_ENABLE=y", "# CONFIG_ESP_ERR_TO_NAME_LOOKUP is not set"):
        if want not in lines:
            raise ReleaseError(f"the lite build's sdkconfig lacks {want}")
    check_iram_heap_sdkconfig(lines)


def check_iram_heap_sdkconfig(lines: set[str]) -> None:
    """The IRAM heap (firmware/gateway/sdkconfig.iram-heap): one core, and no RTC memory among the DRAM."""
    if "CONFIG_ESP32_IRAM_AS_8BIT_ACCESSIBLE_MEMORY=y" in lines:
        for want in ("CONFIG_FREERTOS_UNICORE=y", "# CONFIG_ESP_SYSTEM_ALLOW_RTC_FAST_MEM_AS_HEAP is not set"):
            if want not in lines:
                raise ReleaseError(f"an IRAM heap's sdkconfig lacks {want}")


def has_iram_heap(sdkconfig: str, firmware: str) -> bool:
    """Whether an ESP-IDF build has the IRAM heap exactly if `firmware` has it (docs/iram-heap.md). A target
    directory that is kept also holds builds of older settings, whose bootloader runs two cores."""
    images = json.loads(IMAGES_JSON.read_text())["images"]
    own = {"firmware/gateway/sdkconfig.iram-heap" in i.get("sdkconfig", []) for i in images if i["firmware"] == firmware}
    return own == {"CONFIG_ESP32_IRAM_AS_8BIT_ACCESSIBLE_MEMORY=y" in sdkconfig.splitlines()}


def lite_bootloader(target: str | None = None) -> Path:
    """The bootloader of the lite ESP-IDF build (zrh-lite and zrh-lite-znp share it)."""
    target = target if target is not None else LITE_TARGET  # at call time: --tables may replace it
    found = []
    for out in glob.glob(str(ROOT / target / f"{LITE[0]['rust_target']}/release/build/esp-idf-sys-*/out")):
        sdkconfig = Path(out, "sdkconfig")
        boot = Path(out, "build/bootloader/bootloader.bin")
        if boot.is_file() and sdkconfig.is_file() and f'CONFIG_APP_PROJECT_VER="{LITE[0]["firmware"]}-' in sdkconfig.read_text() \
                and has_iram_heap(sdkconfig.read_text(), LITE[0]["firmware"]):
            check_lite_sdkconfig(sdkconfig.read_text())
            found.append(boot)
    if not found:
        raise ReleaseError(f"no lite ESP-IDF bootloader in {target}/ (build firmware/lite first, see hub-release.yml)")
    if len({b.read_bytes() for b in found}) != 1:
        raise ReleaseError(f"the lite builds' bootloaders differ: {found}")
    return found[0]


def check_lite_app(image: bytes, firmware: str, version: str, min_rev_full: int = 0,
                   flash: dict | None = None) -> None:
    """A lite app image (or `zrh-safeboot`, the lite updater): its version, no tbr-hub marker, the
    HMG-01 Plus's flash settings (`min_rev_full`: `zrh-zbbp`'s chip revision 3; `flash`: the GW90-TI's
    16 MB)."""
    flash = flash if flash is not None else LITE_HEADER  # at call time: --tables may replace it
    reported = app_version(image)
    if reported != f"{firmware}-{version}":
        raise ReleaseError(f"{firmware} reports {reported!r}, the release is {version}")
    if ANY_BUILD_MARKER.search(image):
        raise ReleaseError(f"the {firmware} image carries a tbr-hub build marker")
    header = image_header(image)
    want = {**flash, "min_rev_full": min_rev_full, "hash_appended": True}
    if header != want:
        raise ReleaseError(f"{firmware} image header {header}, expected {want}")


def lite_install_steps(full: str, parts: list[tuple[int, str]], app: str) -> list[str]:
    """Shown by the web flasher instead of an install button (docs/hmg01-plus.md has the whole procedure)."""
    return [
        "Experimental: a first HMG-01 Plus ran zrh-lite-znp 0.5.0; the rest is untested. Follow docs/hmg01-plus.md "
        "(which image for which radio firmware, the radio, the first boot). esptool 5; esptool 4.x spells "
        "the commands with underscores (read_flash, erase_flash, write_flash).",
        "First, over USB (the CH340C's port; esptool resets the ESP32 into its ROM loader by itself): back "
        "up the whole flash twice and compare the copies (esptool --chip esp32 -p PORT -b 460800 read-flash "
        "0 ALL hmg01-esp32-a.bin, then -b.bin); the backup holds the gateway's firmware and settings (XZG's) "
        "and is the way back.",
        f"Install: esptool --chip esp32 -p PORT erase-flash, then esptool --chip esp32 -p PORT -b 460800 "
        f"write-flash 0x0 {full} (the whole 4 MB: bootloader, partition table, otadata, the updater and the "
        "hub; or the parts: write-flash " + " ".join(f"0x{off:X} {name}" for off, name in parts) + ").",
        "Updates keep the settings and the data: Settings › Firmware in the hub's web UI, or Home "
        "Assistant's update entity (the hub reboots into its updater, which installs the release from "
        f"GitHub or the uploaded app file). The other lite image is the same upload of its app file ({app} "
        "names this one; the radio's firmware has to match).",
        "First boot: console on the same port at 115200 8N1 (token prints the API token); the web UI "
        "is at http://<address>/ once Ethernet (DHCP) or Wi-Fi (wifi set <ssid> <password>) is up.",
    ]


def lite_entry(spec: dict, version: str, full: dict, shared: dict[str, dict], app: dict,
               safeboot_version: str) -> dict:
    """`shared`: the bootloader, partition_table, otadata and safeboot files of both images."""
    parts = sorted((f["offset"], f["name"]) for f in [*shared.values(), app])
    return {
        "id": spec["id"],
        "title": spec["title"],
        "product": "zigbee-rs-hub",
        "firmware": spec["firmware"],
        **edition_field(spec),
        "chip": spec["chip"],
        "chip_family": spec["chip_family"],
        "flash_size": LITE_HEADER["flash_size"],
        "layout": spec["layout"],
        "psram": spec["psram"],
        "features": spec["features"],
        "experimental": spec["experimental"],
        # RFC 0001 decision Q2: the web flasher asks before installing an image no unit has run.
        "hardware_tested": spec["hardware_tested"],
        "hardware_status": LITE_HARDWARE_STATUS,
        # Installed by the web flasher: the full image with an erase only (`usb_erase`: XZG's table,
        # nvs and data must not stay), after the backup its page asks for; the same over USB.
        "web_install": spec["web_install"],
        **usb_erase_field(spec),
        # After the install ESP Web Tools offers Wi-Fi through Improv Serial on the console (the
        # firmware reports its image family as the Improv firmware name).
        **improv_field(spec),
        "note": spec["note"],
        "connect": spec["connect"],
        "install_steps": lite_install_steps(full["name"], parts, app["name"]),
        "radio": spec["radio"],
        "app_version": f"{spec['firmware']}-{version}",
        "safeboot_version": f"zrh-safeboot-{safeboot_version}",
        "files": {
            "full": {**full, "use": "after erase-flash, at 0x0: the whole 4 MB (bootloader, partition table, "
                     "otadata, the updater, the app)"},
            "bootloader": {**shared["bootloader"], "use": "shared by zrh-lite and zrh-lite-znp (app rollback)"},
            "partition_table": {**shared["partition_table"], "use": "shared by zrh-lite and zrh-lite-znp"},
            "otadata": {**shared["otadata"], "partition": "otadata",
                        "use": "a USB install: selects the hub's slot (ota_0), no trial"},
            "safeboot": {**shared["safeboot"], "partition": SAFEBOOT_PARTITION,
                         "use": "the updater (factory slot), shared by zrh-lite and zrh-lite-znp"},
            "app": {**app, "partition": LITE_APP_PARTITION,
                    "use": "ota_0; also the file the updater installs (an upload, or the online install)"},
        },
        # The full image at 0x0 after the erase (the parts: the same bytes, for a manual install).
        "flash": ["full"],
        "preserved": [],
        "fw_update": None,
    }


def build_lite_safeboot(out: Path, slot: int) -> tuple[Path, str, Path]:
    """The updater for the classic ESP32 (tools/build-hub-firmware.sh --layout safeboot-lite), checked
    against the lite table's factory slot; (image, version, ELF)."""
    version = cargo_version("firmware/safeboot/Cargo.toml")
    image = out / f"zrh-safeboot-{version}-{LITE[0]['updater_suffix']}.bin"
    elf = ROOT / SAFEBOOT_TARGET / LITE_SAFEBOOT_ELF
    if not elf.is_file():
        raise ReleaseError(f"{elf.relative_to(ROOT)} missing (tools/build-hub-firmware.sh --layout safeboot-lite)")
    run("tools/make-app-image.sh", "release", str(image), "zrh-safeboot",
        env={"CHIP": LITE[0]["chip"], "FLASH_SIZE": LITE_HEADER["flash_size"], "FLASH_FREQ": LITE_HEADER["flash_freq"],
             "MAX_APP_BYTES": str(slot), "TARGET_DIR": str(ROOT / SAFEBOOT_TARGET)})
    data = image.read_bytes()
    check_lite_app(data, "zrh-safeboot", version)
    check_trust(image.name, data, release_keys())
    if app_build_time(data):
        raise ReleaseError("zrh-safeboot (lite) carries a build time: CONFIG_APP_COMPILE_TIME_DATE must stay off")
    return image, version, elf


def build_lite(version: str, out: Path, target: str | None = None) -> tuple[list[dict], list[tuple[str, Path]]]:
    """The HMG-01 Plus entries (`zrh-lite` and `zrh-lite-znp`, built into `target`, target-lite/ by
    default; their updater in target-safeboot/) and the updater's ELF for the archive."""
    target = target if target is not None else LITE_TARGET  # at call time: --tables may replace it
    for spec in LITE:
        if cargo_version(f"{spec['crate']}/Cargo.toml") != version:
            raise ReleaseError(f"{spec['crate']}/Cargo.toml is at {cargo_version(spec['crate'] + '/Cargo.toml')}, "
                               f"the release is {version} (the hub images of one release share its version)")
    parts = partitions(ROOT / LITE_CSV)
    app_off, slot = parts[LITE_APP_PARTITION]
    otadata_off, otadata_size = parts["otadata"]
    sb_off, sb_slot = parts[SAFEBOOT_PARTITION]
    stem = f"{LITE[0]['firmware']}-{version}"
    boot = out / f"{stem}-bootloader.bin"
    boot.write_bytes(lite_bootloader(target).read_bytes())
    if {k: v for k, v in image_header(boot.read_bytes()).items() if k in LITE_HEADER} != LITE_HEADER:
        raise ReleaseError(f"the lite bootloader's header {image_header(boot.read_bytes())}, expected {LITE_HEADER}")
    table = out / f"{stem}-partitions.bin"
    run("tools/make-partition-table.sh", LITE_CSV, str(table), LITE_HEADER["flash_size"])
    otadata = out / f"{stem}-otadata.bin"
    otadata.write_bytes(otadata_ota0(otadata_size))
    safeboot, sb_version, sb_elf = build_lite_safeboot(out, sb_slot)
    shared = {"bootloader": file_entry(boot, 0x1000), "partition_table": file_entry(table, 0x8000),
              "otadata": file_entry(otadata, otadata_off), "safeboot": file_entry(safeboot, sb_off)}
    entries = []
    for spec in LITE:
        fw = spec["firmware"]
        app = out / f"{fw}-{version}-app.bin"
        full = out / f"{fw}-{version}-full.bin"
        run("tools/make-app-image.sh", "release", str(app), fw,
            env={"CHIP": LITE[0]["chip"], "FLASH_SIZE": LITE_HEADER["flash_size"], "FLASH_FREQ": LITE_HEADER["flash_freq"],
                 "MAX_APP_BYTES": str(slot), "TARGET_DIR": str(ROOT / target)})
        check_lite_app(app.read_bytes(), fw, version)
        # merge-bin keeps the bootloader's header (checked above): the parts are byte-identical inside.
        # Padded to the flash size, as the S3's: the whole flash written, nothing of XZG left behind.
        pieces = [(0x1000, boot), (0x8000, table), (otadata_off, otadata), (sb_off, safeboot), (app_off, app)]
        run("esptool", "--chip", LITE[0]["chip"], "merge-bin", "-o", str(full), "--flash-mode", "keep", "--flash-freq", "keep",
            "--flash-size", "keep", "--pad-to-size", LITE_HEADER["flash_size"],
            *[x for off, piece in pieces for x in (hex(off), str(piece))])
        data = full.read_bytes()
        if len(data) != 4 * 1024 * 1024:
            raise ReleaseError(f"{full.name}: {len(data)} B, not the 4 MB flash")
        for off, piece in pieces:
            if data[off:off + piece.stat().st_size] != piece.read_bytes():
                raise ReleaseError(f"{fw}: {piece.name} differs inside {full.name}")
        entry = lite_entry(spec, version, file_entry(full, 0), shared, file_entry(app, app_off), sb_version)
        elf = ROOT / target / LITE[0]["rust_target"] / "release" / fw
        entry["elf_sha256"] = check_elf(spec["id"], app.read_bytes(), elf)
        entry["safeboot_elf_sha256"] = check_elf(spec["id"] + " updater", safeboot.read_bytes(), sb_elf)
        entry[ELF_KEY] = (f"{fw}-{version}.elf", elf)
        entries.append(entry)
    return entries, [(f"zrh-safeboot-{sb_version}-{LITE[0]['updater_suffix']}.elf", sb_elf)]


def check_zbbp_sdkconfig(text: str) -> None:
    """The Zigbee Bridge Pro's ESP-IDF build: PSRAM support (found or not) on its pins, chip revision 3,
    no TLS, 4 MB flash, a bootloader with app rollback, no ESP-IDF error name table."""
    lines = set(text.splitlines())
    for want in ("CONFIG_SPIRAM=y", "CONFIG_SPIRAM_IGNORE_NOTFOUND=y", "CONFIG_D0WD_PSRAM_CS_IO=18",
                 "CONFIG_D0WD_PSRAM_CLK_IO=5", f"CONFIG_ESP32_REV_MIN_FULL={ZBBP_MIN_REV_FULL}",
                 "CONFIG_MBEDTLS_TLS_DISABLED=y", 'CONFIG_ESPTOOLPY_FLASHSIZE="4MB"',
                 "CONFIG_BOOTLOADER_APP_ROLLBACK_ENABLE=y", "# CONFIG_ESP_ERR_TO_NAME_LOOKUP is not set"):
        if want not in lines:
            raise ReleaseError(f"the zrh-zbbp build's sdkconfig lacks {want}")


def zbbp_bootloader(target: str | None = None) -> Path:
    """The bootloader of the Zigbee Bridge Pro's ESP-IDF build."""
    target = target if target is not None else ZBBP_TARGET  # at call time: --tables may replace it
    for out in glob.glob(str(ROOT / target / f"{ZBBP['rust_target']}/release/build/esp-idf-sys-*/out")):
        sdkconfig = Path(out, "sdkconfig")
        boot = Path(out, "build/bootloader/bootloader.bin")
        if boot.is_file() and sdkconfig.is_file() and f'CONFIG_APP_PROJECT_VER="{ZBBP["firmware"]}-' in sdkconfig.read_text():
            check_zbbp_sdkconfig(sdkconfig.read_text())
            return boot
    raise ReleaseError(f"no zrh-zbbp ESP-IDF bootloader in {target}/ (build firmware/zbbp first, see hub-release.yml)")


def zbbp_install_steps(full: str, parts: list[tuple[int, str]]) -> list[str]:
    """Shown by the web flasher instead of an install button (docs/zbbridge-pro.md has the whole
    procedure)."""
    return [
        "Experimental: a tester's Zigbee Bridge Pro runs the hub (0.7.x), no full checklist yet. Follow docs/zbbridge-pro.md (the "
        "radio's firmware first, the wiring, the first boot). esptool 5; esptool 4.x spells the commands "
        "with underscores (read_flash, erase_flash, write_flash).",
        "The board has no USB-serial chip (its micro-USB is power only): open it and wire a 3.3 V USB-UART "
        "adapter to header J3 (GND to GND, the adapter's TX to RXD0, RX to TXD0, 3V3 to 3V3), and hold GPIO0 "
        "to GND while it powers up (the ROM loader); repeat that for every esptool command below.",
        "First: back up the whole flash twice and compare the copies (esptool --chip esp32 -p PORT -b 460800 "
        "read-flash 0 0x400000 zbbp-esp32-a.bin, then -b.bin; cmp, or fc /b on Windows); the backup holds "
        "SONOFF's firmware and settings (or Tasmota's) and is the way back.",
        "The radio: a Z-Stack 3.x.0 coordinator on the CC2652P1F (SONOFF's own radio firmware is refused); "
        "docs/zbbridge-pro.md says how (from the hub's web UI after this install, or through Tasmota before it).",
        f"Install: esptool --chip esp32 -p PORT erase-flash, then esptool --chip esp32 -p PORT -b 460800 "
        f"write-flash 0x0 {full} (the whole 4 MB: bootloader, partition table, otadata, the updater and the "
        "hub; or the parts: write-flash " + " ".join(f"0x{off:X} {name}" for off, name in parts) + ").",
        "First boot: console on the same adapter at 115200 8N1 (token prints the API token); Wi-Fi with "
        "wifi set <ssid> <password>, or the setup access point zrh-zbbridge-pro-XXXX the hub opens after "
        "30 s without a network; the web UI at http://<address>/. Updates then come from the web UI or "
        "Home Assistant, without the adapter.",
    ]


def zbbp_entry(version: str, full: dict, parts: dict[str, dict], app: dict, safeboot_version: str) -> dict:
    """`parts`: the bootloader, partition_table, otadata and safeboot files."""
    spec = ZBBP
    offsets = sorted((f["offset"], f["name"]) for f in [*parts.values(), app])
    return {
        "id": spec["id"],
        "title": spec["title"],
        "product": "zigbee-rs-hub",
        "firmware": spec["firmware"],
        **edition_field(spec),
        "chip": spec["chip"],
        "chip_family": spec["chip_family"],
        "flash_size": ZBBP_HEADER["flash_size"],
        "layout": spec["layout"],
        "psram": spec["psram"],
        "features": spec["features"],
        "experimental": spec["experimental"],
        # RFC 0001 decision Q2: the web flasher asks before installing an image no unit has run.
        "hardware_tested": spec["hardware_tested"],
        "hardware_status": ZBBP_HARDWARE_STATUS,
        # Listed with its manual steps: no USB-serial chip on the board (an adapter on J3, GPIO0 held
        # low by hand), so no install button; no `usb_erase` (it would make it the flasher's erase-only
        # install).
        "web_install": spec["web_install"],
        **usb_erase_field(spec),
        **improv_field(spec),
        "note": spec["note"],
        "connect": spec["connect"],
        "install_steps": zbbp_install_steps(full["name"], offsets),
        "radio": spec["radio"],
        "app_version": f"{spec['firmware']}-{version}",
        "safeboot_version": f"zrh-safeboot-{safeboot_version}",
        "files": {
            "full": {**full, "use": "after erase-flash, at 0x0: the whole 4 MB (bootloader, partition table, "
                     "otadata, the updater, the app)"},
            "bootloader": {**parts["bootloader"], "use": "the PSRAM build's (chip revision 3, app rollback)"},
            "partition_table": {**parts["partition_table"], "use": "the lite safeboot table"},
            "otadata": {**parts["otadata"], "partition": "otadata",
                        "use": "a USB install: selects the hub's slot (ota_0), no trial"},
            "safeboot": {**parts["safeboot"], "partition": SAFEBOOT_PARTITION,
                         "use": "the updater for this board (factory slot; Wi-Fi only)"},
            "app": {**app, "partition": LITE_APP_PARTITION,
                    "use": "ota_0; also the file the updater installs (an upload, or the online install)"},
        },
        "flash": ["full"],
        "preserved": [],
        "fw_update": None,
    }


def build_zbbp(version: str, out: Path, target: str | None = None) -> tuple[dict, tuple[str, Path]]:
    """The Zigbee Bridge Pro's entry (`zrh-zbbp`, built into `target`, target-zbbp/ by default; its
    updater in target-safeboot-zbbp/) and the updater's ELF for the archive."""
    target = target if target is not None else ZBBP_TARGET  # at call time: --tables may replace it
    spec = ZBBP
    if cargo_version(f"{spec['crate']}/Cargo.toml") != version:
        raise ReleaseError(f"{spec['crate']}/Cargo.toml is at {cargo_version(spec['crate'] + '/Cargo.toml')}, "
                           f"the release is {version} (the hub images of one release share its version)")
    parts = partitions(ROOT / LITE_CSV)
    app_off, slot = parts[LITE_APP_PARTITION]
    otadata_off, otadata_size = parts["otadata"]
    sb_off, sb_slot = parts[SAFEBOOT_PARTITION]
    fw = spec["firmware"]
    stem = f"{fw}-{version}"
    boot = out / f"{stem}-bootloader.bin"
    boot.write_bytes(zbbp_bootloader(target).read_bytes())
    want = {**ZBBP_HEADER, "min_rev_full": ZBBP_MIN_REV_FULL}
    if {k: v for k, v in image_header(boot.read_bytes()).items() if k in want} != want:
        raise ReleaseError(f"the zrh-zbbp bootloader's header {image_header(boot.read_bytes())}, expected {want}")
    table = out / f"{stem}-partitions.bin"
    run("tools/make-partition-table.sh", LITE_CSV, str(table), ZBBP_HEADER["flash_size"])
    otadata = out / f"{stem}-otadata.bin"
    otadata.write_bytes(otadata_ota0(otadata_size))
    sb_version = cargo_version("firmware/safeboot/Cargo.toml")
    safeboot = out / f"zrh-safeboot-{sb_version}-{spec['updater_suffix']}.bin"
    sb_elf = ROOT / ZBBP_SAFEBOOT_TARGET / LITE_SAFEBOOT_ELF
    if not sb_elf.is_file():
        raise ReleaseError(f"{sb_elf.relative_to(ROOT)} missing (tools/build-hub-firmware.sh --layout safeboot-zbbp)")
    run("tools/make-app-image.sh", "release", str(safeboot), "zrh-safeboot",
        env={"CHIP": spec["chip"], "FLASH_SIZE": ZBBP_HEADER["flash_size"], "FLASH_FREQ": ZBBP_HEADER["flash_freq"],
             "MAX_APP_BYTES": str(sb_slot), "TARGET_DIR": str(ROOT / ZBBP_SAFEBOOT_TARGET)})
    check_lite_app(safeboot.read_bytes(), "zrh-safeboot", sb_version)
    check_trust(safeboot.name, safeboot.read_bytes(), release_keys())
    if app_build_time(safeboot.read_bytes()):
        raise ReleaseError("zrh-safeboot (zbbp) carries a build time: CONFIG_APP_COMPILE_TIME_DATE must stay off")
    app = out / f"{stem}-app.bin"
    full = out / f"{stem}-full.bin"
    run("tools/make-app-image.sh", "release", str(app), fw,
        env={"CHIP": spec["chip"], "FLASH_SIZE": ZBBP_HEADER["flash_size"], "FLASH_FREQ": ZBBP_HEADER["flash_freq"],
             "MIN_REV_FULL": str(ZBBP_MIN_REV_FULL), "MAX_APP_BYTES": str(slot), "TARGET_DIR": str(ROOT / target)})
    check_lite_app(app.read_bytes(), fw, version, ZBBP_MIN_REV_FULL)
    pieces = [(0x1000, boot), (0x8000, table), (otadata_off, otadata), (sb_off, safeboot), (app_off, app)]
    run("esptool", "--chip", spec["chip"], "merge-bin", "-o", str(full), "--flash-mode", "keep", "--flash-freq", "keep",
        "--flash-size", "keep", "--pad-to-size", ZBBP_HEADER["flash_size"],
        *[x for off, piece in pieces for x in (hex(off), str(piece))])
    data = full.read_bytes()
    if len(data) != 4 * 1024 * 1024:
        raise ReleaseError(f"{full.name}: {len(data)} B, not the 4 MB flash")
    for off, piece in pieces:
        if data[off:off + piece.stat().st_size] != piece.read_bytes():
            raise ReleaseError(f"{fw}: {piece.name} differs inside {full.name}")
    files = {"bootloader": file_entry(boot, 0x1000), "partition_table": file_entry(table, 0x8000),
             "otadata": file_entry(otadata, otadata_off), "safeboot": file_entry(safeboot, sb_off)}
    entry = zbbp_entry(version, file_entry(full, 0), files, file_entry(app, app_off), sb_version)
    elf = ROOT / target / spec["rust_target"] / "release" / fw
    entry["elf_sha256"] = check_elf(spec["id"], app.read_bytes(), elf)
    entry["safeboot_elf_sha256"] = check_elf(spec["id"] + " updater", safeboot.read_bytes(), sb_elf)
    entry[ELF_KEY] = (f"{fw}-{version}.elf", elf)
    return entry, (f"zrh-safeboot-{sb_version}-{spec['updater_suffix']}.elf", sb_elf)


def check_gw90_sdkconfig(text: str) -> None:
    """The GW90-TI's ESP-IDF build: no PSRAM (its in-package PSRAM's chip select is the radio's reset), no
    TLS, 16 MB flash, a bootloader with app rollback, the setup access point's soft-AP, ESP-IDF's error
    names (the 4 MB lite images leave them out)."""
    lines = set(text.splitlines())
    if "CONFIG_SPIRAM=y" in lines:
        raise ReleaseError("PSRAM support in the zrh-gw90 build (GPIO16, the PSRAM's chip select, is the radio's reset)")
    for want in ("CONFIG_MBEDTLS_TLS_DISABLED=y", 'CONFIG_ESPTOOLPY_FLASHSIZE="16MB"',
                 "CONFIG_BOOTLOADER_APP_ROLLBACK_ENABLE=y", "CONFIG_ESP_WIFI_SOFTAP_SUPPORT=y",
                 "CONFIG_ESP_ERR_TO_NAME_LOOKUP=y"):
        if want not in lines:
            raise ReleaseError(f"the zrh-gw90 build's sdkconfig lacks {want}")
    check_iram_heap_sdkconfig(lines)


def gw90_bootloader(target: str | None = None) -> Path:
    """The bootloader of the GW90-TI's ESP-IDF build."""
    target = target if target is not None else GW90_TARGET  # at call time: --tables may replace it
    for out in glob.glob(str(ROOT / target / f"{GW90['rust_target']}/release/build/esp-idf-sys-*/out")):
        sdkconfig = Path(out, "sdkconfig")
        boot = Path(out, "build/bootloader/bootloader.bin")
        if boot.is_file() and sdkconfig.is_file() and f'CONFIG_APP_PROJECT_VER="{GW90["firmware"]}-' in sdkconfig.read_text() \
                and has_iram_heap(sdkconfig.read_text(), GW90["firmware"]):
            check_gw90_sdkconfig(sdkconfig.read_text())
            return boot
    raise ReleaseError(f"no zrh-gw90 ESP-IDF bootloader in {target}/ (build firmware/gw90 first, see hub-release.yml)")


def gw90_install_steps(full: str, parts: list[tuple[int, str]], app: str) -> list[str]:
    """Shown by the web flasher with its erase-only install (docs/avatto-gw90.md has the whole procedure)."""
    return [
        "Experimental: a tester's AVATTO GW90-TI runs the hub (0.7.x), no full checklist yet. Follow docs/avatto-gw90.md (the backup, "
        "the first boot, the way back to the stock firmware). esptool 5; esptool 4.x spells the commands with "
        "underscores (read_flash, erase_flash, write_flash).",
        "First, over USB (the gateway's USB port; esptool resets the ESP32 into its ROM loader through DTR/RTS): "
        "back up the whole 16 MB flash twice and compare the copies (esptool --chip esp32 -p PORT -b 460800 "
        "read-flash 0 ALL gw90-esp32-a.bin, then -b.bin; cmp, or fc /b on Windows); the backup holds the stock "
        "firmware and its settings (Wi-Fi password, MQTT credentials: keep it private) and is the way back.",
        f"Install: esptool --chip esp32 -p PORT erase-flash, then esptool --chip esp32 -p PORT -b 460800 "
        f"write-flash 0x0 {full} (the whole 16 MB: bootloader, partition table, otadata, the updater and the "
        "hub; or the parts: write-flash " + " ".join(f"0x{off:X} {name}" for off, name in parts) + ").",
        "Updates keep the settings and the data: Settings › Firmware in the hub's web UI, or Home Assistant's "
        "update entity (the hub reboots into its updater, which installs the release from GitHub or the "
        f"uploaded app file, {app}).",
        "First boot: console on the same port at 115200 8N1 (token prints the API token); the web UI is at "
        "http://<address>/ once Ethernet (DHCP) or Wi-Fi (wifi set <ssid> <password>, Improv, or the setup access "
        "point zrh-avatto-gw90-XXXX the hub opens after 30 s without a network) is up.",
    ]


def gw90_entry(version: str, full: dict, parts: dict[str, dict], app: dict, safeboot_version: str) -> dict:
    """`parts`: the bootloader, partition_table, otadata and safeboot files."""
    spec = GW90
    offsets = sorted((f["offset"], f["name"]) for f in [*parts.values(), app])
    return {
        "id": spec["id"],
        "title": spec["title"],
        "product": "zigbee-rs-hub",
        "firmware": spec["firmware"],
        **edition_field(spec),
        "chip": spec["chip"],
        "chip_family": spec["chip_family"],
        "flash_size": GW90_HEADER["flash_size"],
        "layout": spec["layout"],
        "psram": spec["psram"],
        "features": spec["features"],
        "experimental": spec["experimental"],
        # RFC 0001 decision Q2: the web flasher asks before installing an image no unit has run.
        "hardware_tested": spec["hardware_tested"],
        "hardware_status": GW90_HARDWARE_STATUS,
        # As the HMG-01 Plus's: the full image with an erase only (the stock table, nvs and LittleFS must not
        # stay), after the backup its page asks for; then Improv Serial's Wi-Fi setup.
        "web_install": spec["web_install"],
        **usb_erase_field(spec),
        **improv_field(spec),
        "note": spec["note"],
        "connect": spec["connect"],
        "install_steps": gw90_install_steps(full["name"], offsets, app["name"]),
        "radio": spec["radio"],
        "app_version": f"{spec['firmware']}-{version}",
        "safeboot_version": f"zrh-safeboot-{safeboot_version}",
        "files": {
            "full": {**full, "use": "after erase-flash, at 0x0: the whole 16 MB (bootloader, partition table, "
                     "otadata, the updater, the app)"},
            "bootloader": {**parts["bootloader"], "use": "the 16 MB build's (app rollback)"},
            "partition_table": {**parts["partition_table"], "use": "the 16 MB safeboot table"},
            "otadata": {**parts["otadata"], "partition": "otadata",
                        "use": "a USB install: selects the hub's slot (ota_0), no trial"},
            "safeboot": {**parts["safeboot"], "partition": SAFEBOOT_PARTITION,
                         "use": "the updater for this board (factory slot)"},
            "app": {**app, "partition": GW90_APP_PARTITION,
                    "use": "ota_0; also the file the updater installs (an upload, or the online install)"},
        },
        "flash": ["full"],
        "preserved": [],
        "fw_update": None,
    }


def build_gw90(version: str, out: Path, target: str | None = None) -> tuple[dict, tuple[str, Path]]:
    """The GW90-TI's entry (`zrh-gw90`, built into `target`, target-gw90/ by default; its updater in
    target-safeboot-gw90/) and the updater's ELF for the archive."""
    target = target if target is not None else GW90_TARGET  # at call time: --tables may replace it
    spec = GW90
    if cargo_version(f"{spec['crate']}/Cargo.toml") != version:
        raise ReleaseError(f"{spec['crate']}/Cargo.toml is at {cargo_version(spec['crate'] + '/Cargo.toml')}, "
                           f"the release is {version} (the hub images of one release share its version)")
    size = GW90_HEADER["flash_size"]
    parts = partitions(ROOT / GW90_CSV)
    app_off, slot = parts[GW90_APP_PARTITION]
    otadata_off, otadata_size = parts["otadata"]
    sb_off, sb_slot = parts[SAFEBOOT_PARTITION]
    fw = spec["firmware"]
    stem = f"{fw}-{version}"
    boot = out / f"{stem}-bootloader.bin"
    boot.write_bytes(gw90_bootloader(target).read_bytes())
    if {k: v for k, v in image_header(boot.read_bytes()).items() if k in GW90_HEADER} != GW90_HEADER:
        raise ReleaseError(f"the zrh-gw90 bootloader's header {image_header(boot.read_bytes())}, expected {GW90_HEADER}")
    table = out / f"{stem}-partitions.bin"
    run("tools/make-partition-table.sh", GW90_CSV, str(table), size)
    otadata = out / f"{stem}-otadata.bin"
    otadata.write_bytes(otadata_ota0(otadata_size))
    sb_version = cargo_version("firmware/safeboot/Cargo.toml")
    safeboot = out / f"zrh-safeboot-{sb_version}-{spec['updater_suffix']}.bin"
    sb_elf = ROOT / GW90_SAFEBOOT_TARGET / LITE_SAFEBOOT_ELF
    if not sb_elf.is_file():
        raise ReleaseError(f"{sb_elf.relative_to(ROOT)} missing (tools/build-hub-firmware.sh --layout safeboot-gw90)")
    image_env = {"CHIP": spec["chip"], "FLASH_SIZE": size, "FLASH_FREQ": GW90_HEADER["flash_freq"]}
    run("tools/make-app-image.sh", "release", str(safeboot), "zrh-safeboot",
        env={**image_env, "MAX_APP_BYTES": str(sb_slot), "TARGET_DIR": str(ROOT / GW90_SAFEBOOT_TARGET)})
    check_lite_app(safeboot.read_bytes(), "zrh-safeboot", sb_version, flash=GW90_HEADER)
    check_trust(safeboot.name, safeboot.read_bytes(), release_keys())
    if app_build_time(safeboot.read_bytes()):
        raise ReleaseError("zrh-safeboot (gw90) carries a build time: CONFIG_APP_COMPILE_TIME_DATE must stay off")
    app = out / f"{stem}-app.bin"
    full = out / f"{stem}-full.bin"
    run("tools/make-app-image.sh", "release", str(app), fw,
        env={**image_env, "MAX_APP_BYTES": str(slot), "TARGET_DIR": str(ROOT / target)})
    check_lite_app(app.read_bytes(), fw, version, flash=GW90_HEADER)
    # Padded to the flash size, as the lite images: the whole flash written, nothing of the stock firmware
    # (its table, nvs, LittleFS in the new hubdata) left behind even without the erase.
    pieces = [(0x1000, boot), (0x8000, table), (otadata_off, otadata), (sb_off, safeboot), (app_off, app)]
    run("esptool", "--chip", spec["chip"], "merge-bin", "-o", str(full), "--flash-mode", "keep", "--flash-freq", "keep",
        "--flash-size", "keep", "--pad-to-size", size,
        *[x for off, piece in pieces for x in (hex(off), str(piece))])
    data = full.read_bytes()
    if len(data) != 16 * 1024 * 1024:
        raise ReleaseError(f"{full.name}: {len(data)} B, not the 16 MB flash")
    for off, piece in pieces:
        if data[off:off + piece.stat().st_size] != piece.read_bytes():
            raise ReleaseError(f"{fw}: {piece.name} differs inside {full.name}")
    files = {"bootloader": file_entry(boot, 0x1000), "partition_table": file_entry(table, 0x8000),
             "otadata": file_entry(otadata, otadata_off), "safeboot": file_entry(safeboot, sb_off)}
    entry = gw90_entry(version, file_entry(full, 0), files, file_entry(app, app_off), sb_version)
    elf = ROOT / target / spec["rust_target"] / "release" / fw
    entry["elf_sha256"] = check_elf(spec["id"], app.read_bytes(), elf)
    entry["safeboot_elf_sha256"] = check_elf(spec["id"] + " updater", safeboot.read_bytes(), sb_elf)
    entry[ELF_KEY] = (f"{fw}-{version}.elf", elf)
    return entry, (f"zrh-safeboot-{sb_version}-{spec['updater_suffix']}.elf", sb_elf)


def gw03_bootloader(target: str | None = None) -> Path:
    """The bootloader of the ZB-GW03's ESP-IDF build (the lite settings: `check_lite_sdkconfig`)."""
    target = target if target is not None else GW03_TARGET  # at call time: --tables may replace it
    for out in glob.glob(str(ROOT / target / f"{GW03['rust_target']}/release/build/esp-idf-sys-*/out")):
        sdkconfig = Path(out, "sdkconfig")
        boot = Path(out, "build/bootloader/bootloader.bin")
        if boot.is_file() and sdkconfig.is_file() and f'CONFIG_APP_PROJECT_VER="{GW03["firmware"]}-' in sdkconfig.read_text() \
                and has_iram_heap(sdkconfig.read_text(), GW03["firmware"]):
            check_lite_sdkconfig(sdkconfig.read_text())
            return boot
    raise ReleaseError(f"no zrh-gw03 ESP-IDF bootloader in {target}/ (build firmware/gw03 first, see hub-release.yml)")


def gw03_install_steps(full: str, parts: list[tuple[int, str]]) -> list[str]:
    """Shown by the web flasher instead of an install button (docs/zb-gw03.md has the whole procedure)."""
    return [
        "Experimental: a tester's ZB-GW03 runs the hub (0.7.x), no full checklist yet. Follow docs/zb-gw03.md (the radio's firmware "
        "first, the wiring, the first boot). esptool 5; esptool 4.x spells the commands with underscores "
        "(read_flash, erase_flash, write_flash).",
        "The radio first, while Tasmota still runs: an image signed for the board's bootloader, through "
        "Tasmota's Firmware Upgrade page. V1.2 (bootloader 1.3.x): Tasmota's ncp-uart-sw_6.7.8 (EmberZNet 6.7.8, "
        "EZSP 8, usually there already; supported, not yet verified on hardware); V1.4 (bootloader 1.9.x): "
        "ncp-uart-sw-7.4.5.0_115200.ota, CoolKit-signed, from xsp1989/zigbeeFirmware.",
        "The board has no USB-serial chip (its USB-C is power only): open it and wire a 3.3 V USB-UART adapter "
        "to the ESP32's debug pads (GND to GND, the adapter's TX to RX, RX to TX, 3V3 to 3V3), and hold GPIO0 to "
        "GND while it powers up (the ROM loader); repeat that for every esptool command below.",
        "First: back up the whole flash twice and compare the copies (esptool --chip esp32 -p PORT -b 460800 "
        "read-flash 0 0x400000 gw03-esp32-a.bin, then -b.bin; cmp, or fc /b on Windows); the backup holds "
        "Tasmota or the stock firmware with its settings (keep it private) and is the way back.",
        f"Install: esptool --chip esp32 -p PORT erase-flash, then esptool --chip esp32 -p PORT -b 460800 "
        f"write-flash 0x0 {full} (the whole 4 MB: bootloader, partition table, otadata, the updater and the "
        "hub; or the parts: write-flash " + " ".join(f"0x{off:X} {name}" for off, name in parts) + ").",
        "First boot on Ethernet (DHCP): the web UI at http://zrh-eachen-zb-gw03-xxxx.local/ or the address your "
        "router shows; for the API token click Get the token with the hub's button and hold the pinhole button "
        "3-10 s (token on the adapter's console at 115200 8N1 works too). Updates then come from the web UI or "
        "Home Assistant, without the adapter.",
    ]


def gw03_entry(version: str, full: dict, parts: dict[str, dict], app: dict, safeboot_version: str) -> dict:
    """`parts`: the bootloader, partition_table, otadata and safeboot files."""
    spec = GW03
    offsets = sorted((f["offset"], f["name"]) for f in [*parts.values(), app])
    return {
        "id": spec["id"],
        "title": spec["title"],
        "product": "zigbee-rs-hub",
        "firmware": spec["firmware"],
        **edition_field(spec),
        "chip": spec["chip"],
        "chip_family": spec["chip_family"],
        "flash_size": GW03_HEADER["flash_size"],
        "layout": spec["layout"],
        "psram": spec["psram"],
        "features": spec["features"],
        "experimental": spec["experimental"],
        # RFC 0001 decision Q2: an untested board's images are gated in the web flasher.
        "hardware_tested": spec["hardware_tested"],
        "hardware_status": GW03_HARDWARE_STATUS,
        # Listed with its manual steps: no USB-serial chip on the board (an adapter on its debug pads,
        # GPIO0 held low by hand), so no install button; no `usb_erase`.
        "web_install": spec["web_install"],
        **usb_erase_field(spec),
        **improv_field(spec),
        "note": spec["note"],
        "connect": spec["connect"],
        "install_steps": gw03_install_steps(full["name"], offsets),
        "radio": spec["radio"],
        "app_version": f"{spec['firmware']}-{version}",
        "safeboot_version": f"zrh-safeboot-{safeboot_version}",
        "files": {
            "full": {**full, "use": "after erase-flash, at 0x0: the whole 4 MB (bootloader, partition table, "
                     "otadata, the updater, the app)"},
            "bootloader": {**parts["bootloader"], "use": "the lite build's (app rollback)"},
            "partition_table": {**parts["partition_table"], "use": "the lite safeboot table"},
            "otadata": {**parts["otadata"], "partition": "otadata",
                        "use": "a USB install: selects the hub's slot (ota_0), no trial"},
            "safeboot": {**parts["safeboot"], "partition": SAFEBOOT_PARTITION,
                         "use": "the updater for this board (factory slot)"},
            "app": {**app, "partition": GW03_APP_PARTITION,
                    "use": "ota_0; also the file the updater installs (an upload, or the online install)"},
        },
        "flash": ["full"],
        "preserved": [],
        "fw_update": None,
    }


def build_gw03(version: str, out: Path, target: str | None = None) -> tuple[dict, tuple[str, Path]]:
    """The ZB-GW03's entry (`zrh-gw03`, built into `target`, target-gw03/ by default; its updater in
    target-safeboot-gw03/) and the updater's ELF for the archive."""
    target = target if target is not None else GW03_TARGET  # at call time: --tables may replace it
    spec = GW03
    if cargo_version(f"{spec['crate']}/Cargo.toml") != version:
        raise ReleaseError(f"{spec['crate']}/Cargo.toml is at {cargo_version(spec['crate'] + '/Cargo.toml')}, "
                           f"the release is {version} (the hub images of one release share its version)")
    parts = partitions(ROOT / GW03_CSV)
    app_off, slot = parts[GW03_APP_PARTITION]
    otadata_off, otadata_size = parts["otadata"]
    sb_off, sb_slot = parts[SAFEBOOT_PARTITION]
    fw = spec["firmware"]
    stem = f"{fw}-{version}"
    boot = out / f"{stem}-bootloader.bin"
    boot.write_bytes(gw03_bootloader(target).read_bytes())
    if {k: v for k, v in image_header(boot.read_bytes()).items() if k in GW03_HEADER} != GW03_HEADER:
        raise ReleaseError(f"the zrh-gw03 bootloader's header {image_header(boot.read_bytes())}, expected {GW03_HEADER}")
    table = out / f"{stem}-partitions.bin"
    run("tools/make-partition-table.sh", GW03_CSV, str(table), GW03_HEADER["flash_size"])
    otadata = out / f"{stem}-otadata.bin"
    otadata.write_bytes(otadata_ota0(otadata_size))
    sb_version = cargo_version("firmware/safeboot/Cargo.toml")
    safeboot = out / f"zrh-safeboot-{sb_version}-{spec['updater_suffix']}.bin"
    sb_elf = ROOT / GW03_SAFEBOOT_TARGET / LITE_SAFEBOOT_ELF
    if not sb_elf.is_file():
        raise ReleaseError(f"{sb_elf.relative_to(ROOT)} missing (tools/build-hub-firmware.sh --layout safeboot-gw03)")
    image_env = {"CHIP": spec["chip"], "FLASH_SIZE": GW03_HEADER["flash_size"], "FLASH_FREQ": GW03_HEADER["flash_freq"]}
    run("tools/make-app-image.sh", "release", str(safeboot), "zrh-safeboot",
        env={**image_env, "MAX_APP_BYTES": str(sb_slot), "TARGET_DIR": str(ROOT / GW03_SAFEBOOT_TARGET)})
    check_lite_app(safeboot.read_bytes(), "zrh-safeboot", sb_version, flash=GW03_HEADER)
    check_trust(safeboot.name, safeboot.read_bytes(), release_keys())
    if app_build_time(safeboot.read_bytes()):
        raise ReleaseError("zrh-safeboot (gw03) carries a build time: CONFIG_APP_COMPILE_TIME_DATE must stay off")
    app = out / f"{stem}-app.bin"
    full = out / f"{stem}-full.bin"
    run("tools/make-app-image.sh", "release", str(app), spec["package"],
        env={**image_env, "MAX_APP_BYTES": str(slot), "TARGET_DIR": str(ROOT / target)})
    check_lite_app(app.read_bytes(), fw, version, flash=GW03_HEADER)
    # Padded to the flash size, as the lite images: nothing of Tasmota's table, nvs or file system left.
    pieces = [(0x1000, boot), (0x8000, table), (otadata_off, otadata), (sb_off, safeboot), (app_off, app)]
    run("esptool", "--chip", spec["chip"], "merge-bin", "-o", str(full), "--flash-mode", "keep", "--flash-freq", "keep",
        "--flash-size", "keep", "--pad-to-size", GW03_HEADER["flash_size"],
        *[x for off, piece in pieces for x in (hex(off), str(piece))])
    data = full.read_bytes()
    if len(data) != 4 * 1024 * 1024:
        raise ReleaseError(f"{full.name}: {len(data)} B, not the 4 MB flash")
    for off, piece in pieces:
        if data[off:off + piece.stat().st_size] != piece.read_bytes():
            raise ReleaseError(f"{fw}: {piece.name} differs inside {full.name}")
    files = {"bootloader": file_entry(boot, 0x1000), "partition_table": file_entry(table, 0x8000),
             "otadata": file_entry(otadata, otadata_off), "safeboot": file_entry(safeboot, sb_off)}
    entry = gw03_entry(version, file_entry(full, 0), files, file_entry(app, app_off), sb_version)
    elf = ROOT / target / spec["rust_target"] / "release" / spec["package"]
    entry["elf_sha256"] = check_elf(spec["id"], app.read_bytes(), elf)
    entry["safeboot_elf_sha256"] = check_elf(spec["id"] + " updater", safeboot.read_bytes(), sb_elf)
    entry[ELF_KEY] = (f"{fw}-{version}.elf", elf)
    return entry, (f"zrh-safeboot-{sb_version}-{spec['updater_suffix']}.elf", sb_elf)


def s3mg21_tables(spec: dict) -> tuple[str, str, str]:
    """(target dir, updater target dir, hardware status) of one of the S3-MG21's images: zrh-s3-mg21's or, for
    S3MG21_USJ, zrh-s3-mg21-usj's (at call time: --tables may replace them)."""
    if spec["id"] == S3MG21_USJ["id"]:
        return S3MG21_USJ_TARGET, S3MG21_USJ_SAFEBOOT_TARGET, S3MG21_USJ_HARDWARE_STATUS
    return S3MG21_TARGET, S3MG21_SAFEBOOT_TARGET, S3MG21_HARDWARE_STATUS


def check_s3mg21_sdkconfig(text: str, spec: dict | None = None) -> None:
    """The Egony S3-MG21's ESP-IDF build: quad PSRAM support (found or not), no TLS, 4 MB flash, a bootloader
    with app rollback (the updater's trial), the console on UART0 (the V5LAN's CH340C; zrh-s3-mg21-usj, `spec`
    S3MG21_USJ: on the S3's USB-Serial-JTAG), no ESP-IDF error name table."""
    spec = spec or S3MG21
    usj = spec["id"] == S3MG21_USJ["id"]
    console = "CONFIG_ESP_CONSOLE_USB_SERIAL_JTAG=y" if usj else "CONFIG_ESP_CONSOLE_UART_DEFAULT=y"
    lines = set(text.splitlines())
    for want in ("CONFIG_SPIRAM=y", "CONFIG_SPIRAM_MODE_QUAD=y", "CONFIG_SPIRAM_IGNORE_NOTFOUND=y",
                 "CONFIG_MBEDTLS_TLS_DISABLED=y", 'CONFIG_ESPTOOLPY_FLASHSIZE="4MB"',
                 "CONFIG_BOOTLOADER_APP_ROLLBACK_ENABLE=y", console,
                 "# CONFIG_ESP_ERR_TO_NAME_LOOKUP is not set"):
        if want not in lines:
            raise ReleaseError(f"the {spec['firmware']} build's sdkconfig lacks {want}")
    if usj and "CONFIG_ESP_CONSOLE_UART_DEFAULT=y" in lines:
        raise ReleaseError(f"the {spec['firmware']} build's console is on UART0: the V5LAN rev1.1S has no CH340C")


def s3mg21_bootloader(target: str | None = None, spec: dict | None = None) -> Path:
    """The bootloader of the Egony S3-MG21's ESP-IDF build (zrh-s3-mg21's, or `spec`'s: S3MG21_USJ)."""
    spec = spec or S3MG21
    target = target if target is not None else s3mg21_tables(spec)[0]  # at call time: --tables may replace it
    for out in glob.glob(str(ROOT / target / f"{spec['rust_target']}/release/build/esp-idf-sys-*/out")):
        sdkconfig = Path(out, "sdkconfig")
        boot = Path(out, "build/bootloader/bootloader.bin")
        if boot.is_file() and sdkconfig.is_file() and f'CONFIG_APP_PROJECT_VER="{spec["firmware"]}-' in sdkconfig.read_text():
            check_s3mg21_sdkconfig(sdkconfig.read_text(), spec)
            return boot
    raise ReleaseError(f"no {spec['firmware']} ESP-IDF bootloader in {target}/ (build {spec['crate']} first, see "
                       "hub-release.yml)")


def s3mg21_install_steps(full: str, parts: list[tuple[int, str]], spec: dict | None = None) -> list[str]:
    """Shown by the web flasher with its erase-only install (docs/egony-s3-mg21.md has the whole procedure)."""
    if spec is not None and spec["id"] == S3MG21_USJ["id"]:
        return s3mg21_usj_install_steps(full, parts)
    return [
        "Untested on hardware: no S3-MG21 has run the hub yet. Follow docs/egony-s3-mg21.md (the wiring, the "
        "radio's firmware, the first boot). esptool 5; esptool 4.x spells the commands with underscores "
        "(read_flash, erase_flash, write_flash).",
        "The radio keeps its firmware: an EmberZNet NCP (EZSP 8 to 18) with hardware flow control at 115 200 Bd, "
        "as Egony's images for the board; the hub replaces it later from its web UI (Settings › Zigbee radio "
        "firmware) through the EFR32MG21's Gecko bootloader.",
        "Connect the V5LAN's USB-C port (its CH340C reaches the Super Mini's UART0). The harness has no DTR/RTS "
        "reset: hold the Super Mini's BOOT button, press and release its RESET button, then release BOOT (the "
        "ROM loader); repeat that for every esptool command below. First: back up the whole flash twice and "
        "compare the copies (esptool --chip esp32s3 -p PORT -b 460800 read-flash 0 ALL s3mg21-a.bin, then "
        "-b.bin); the backup is the way back.",
        f"Install: the web flasher erases the flash and writes {full} at 0x0 (the whole 4 MB: bootloader, "
        f"partition table, otadata, the updater and the hub), or esptool --chip esp32s3 -p PORT erase-flash, then "
        f"esptool --chip esp32s3 -p PORT -b 460800 write-flash 0x0 {full} (or the parts: write-flash "
        + " ".join(f"0x{off:X} {name}" for off, name in parts) + "). Press RESET afterwards.",
        "First boot: Wi-Fi through Improv Serial right after the web flasher's install, or the console on the "
        "same port at 115200 8N1 (wifi set <ssid> <password>; token prints the API token), or the setup access "
        "point zrh-s3-mg21-XXXX; then the web UI at http://zrh-s3-mg21-xxxx.local/ or the address your router "
        "shows. Updates then come from the web UI or Home Assistant (the hub reboots into its updater).",
    ]


def s3mg21_usj_install_steps(full: str, parts: list[tuple[int, str]]) -> list[str]:
    """zrh-s3-mg21-usj's: the V5LAN rev1.1S has no CH340C, the Super Mini's USB-C is the port."""
    return [
        "Field-reported: a tester's V5LAN rev1.1S ran this build (the hub, and its console on the Super Mini's "
        "USB-C); no full checklist yet. Follow docs/egony-s3-mg21.md (the wiring, the radio's firmware, the first "
        "boot; the V5LAN rev1.1S section). esptool 5; esptool 4.x spells the commands with underscores "
        "(read_flash, erase_flash, write_flash).",
        "The radio keeps its firmware: an EmberZNet NCP (EZSP 8 to 18) with hardware flow control at 115 200 Bd, "
        "as Egony's images for the board; the hub replaces it later from its web UI (Settings › Zigbee radio "
        "firmware) through the EFR32MG21's Gecko bootloader.",
        "Connect the Super Mini's own USB-C port (the S3's USB-Serial-JTAG): the V5LAN rev1.1S has no CH340C, its "
        "USB-C is power only. Power the unit from one USB-C at a time: while the Super Mini's port is connected, "
        "leave the V5LAN's USB-C unplugged. esptool resets the S3 into its ROM loader through the port; if the "
        "port does not show up, hold the Super Mini's BOOT button, press and release its RESET button, then "
        "release BOOT. First: back up the whole flash twice and compare the copies (esptool --chip esp32s3 -p "
        "PORT -b 460800 read-flash 0 ALL s3mg21-a.bin, then -b.bin); the backup is the way back.",
        f"Install: the web flasher erases the flash and writes {full} at 0x0 (the whole 4 MB: bootloader, "
        f"partition table, otadata, the updater and the hub), or esptool --chip esp32s3 -p PORT erase-flash, then "
        f"esptool --chip esp32s3 -p PORT -b 460800 write-flash 0x0 {full} (or the parts: write-flash "
        + " ".join(f"0x{off:X} {name}" for off, name in parts) + "). Press RESET afterwards: the port "
        "re-enumerates.",
        "First boot: the console on the same USB port (wifi set <ssid> <password>; token prints the API token), "
        "or the setup access point zrh-s3-mg21-usj-XXXX; then the web UI at http://zrh-s3-mg21-usj-xxxx.local/ "
        "or the address your router shows. Updates then come from the web UI or Home Assistant (the hub reboots "
        "into its updater).",
    ]


def s3mg21_entry(version: str, full: dict, parts: dict[str, dict], app: dict, safeboot_version: str,
                 spec: dict | None = None) -> dict:
    """`parts`: the bootloader, partition_table, otadata and safeboot files; `spec`: S3MG21 (the default) or
    S3MG21_USJ."""
    spec = spec or S3MG21
    hardware_status = s3mg21_tables(spec)[2]
    offsets = sorted((f["offset"], f["name"]) for f in [*parts.values(), app])
    return {
        "id": spec["id"],
        "title": spec["title"],
        "product": "zigbee-rs-hub",
        "firmware": spec["firmware"],
        **edition_field(spec),
        "chip": spec["chip"],
        "chip_family": spec["chip_family"],
        "flash_size": S3MG21_HEADER["flash_size"],
        "layout": spec["layout"],
        "psram": spec["psram"],
        "features": spec["features"],
        "experimental": spec["experimental"],
        # RFC 0001 decision Q2: the web flasher asks before installing an image no unit has run.
        "hardware_tested": spec["hardware_tested"],
        "hardware_status": hardware_status,
        # Installed by the web flasher over the V5LAN's CH340C (zrh-s3-mg21-usj: the Super Mini's USB-Serial-JTAG):
        # the full image with an erase only, after the backup its page asks for; then (on UART0) Improv Serial's
        # Wi-Fi setup on the console.
        "web_install": spec["web_install"],
        **usb_erase_field(spec),
        **improv_field(spec),
        "note": spec["note"],
        "connect": spec["connect"],
        "install_steps": s3mg21_install_steps(full["name"], offsets, spec),
        "radio": spec["radio"],
        "app_version": f"{spec['firmware']}-{version}",
        "safeboot_version": f"zrh-safeboot-{safeboot_version}",
        "files": {
            "full": {**full, "use": "after erase-flash, at 0x0: the whole 4 MB (bootloader, partition table, "
                     "otadata, the updater, the app)"},
            "bootloader": {**parts["bootloader"], "use": "this board's build (app rollback)"},
            "partition_table": {**parts["partition_table"], "use": "the S3's 4 MB safeboot table"},
            "otadata": {**parts["otadata"], "partition": "otadata",
                        "use": "a USB install: selects the hub's slot (ota_0), no trial"},
            "safeboot": {**parts["safeboot"], "partition": SAFEBOOT_PARTITION,
                         "use": "the updater for this board (factory slot)"},
            "app": {**app, "partition": S3MG21_APP_PARTITION,
                    "use": "ota_0; also the file the updater installs (an upload, or the online install)"},
        },
        "flash": ["full"],
        "preserved": [],
        "fw_update": None,
    }


def build_s3mg21(version: str, out: Path, target: str | None = None,
                 spec: dict | None = None) -> tuple[dict, tuple[str, Path]]:
    """The Egony S3-MG21's entry (`zrh-s3-mg21`, built into `target`, target-s3mg21/ by default; its updater in
    target-safeboot-s3mg21/), or with `spec` S3MG21_USJ zrh-s3-mg21-usj's (target-s3mg21-usj/,
    target-safeboot-s3mg21-usj/), and the updater's ELF for the archive."""
    spec = spec or S3MG21
    own_target, sb_target, _ = s3mg21_tables(spec)  # at call time: --tables may replace them
    target = target if target is not None else own_target
    if cargo_version(f"{spec['crate']}/Cargo.toml") != version:
        raise ReleaseError(f"{spec['crate']}/Cargo.toml is at {cargo_version(spec['crate'] + '/Cargo.toml')}, "
                           f"the release is {version} (the hub images of one release share its version)")
    size = S3MG21_HEADER["flash_size"]
    parts = partitions(ROOT / S3MG21_CSV)
    app_off, slot = parts[S3MG21_APP_PARTITION]
    otadata_off, otadata_size = parts["otadata"]
    sb_off, sb_slot = parts[SAFEBOOT_PARTITION]
    fw = spec["firmware"]
    stem = f"{fw}-{version}"
    # The S3's bootloader is at 0x0.
    boot = out / f"{stem}-bootloader.bin"
    boot.write_bytes(s3mg21_bootloader(target, spec).read_bytes())
    if {k: v for k, v in image_header(boot.read_bytes()).items() if k in S3MG21_HEADER} != S3MG21_HEADER:
        raise ReleaseError(f"the {fw} bootloader's header {image_header(boot.read_bytes())}, "
                           f"expected {S3MG21_HEADER}")
    table = out / f"{stem}-partitions.bin"
    run("tools/make-partition-table.sh", S3MG21_CSV, str(table), size)
    otadata = out / f"{stem}-otadata.bin"
    otadata.write_bytes(otadata_ota0(otadata_size))
    sb_version = cargo_version("firmware/safeboot/Cargo.toml")
    safeboot = out / f"zrh-safeboot-{sb_version}-{spec['updater_suffix']}.bin"
    sb_elf = ROOT / sb_target / spec["rust_target"] / "release" / "zrh-safeboot"
    if not sb_elf.is_file():
        raise ReleaseError(f"{sb_elf.relative_to(ROOT)} missing (tools/build-hub-firmware.sh --layout "
                           f"safeboot-{spec['updater_suffix']})")
    image_env = {"CHIP": spec["chip"], "FLASH_SIZE": size, "FLASH_FREQ": S3MG21_HEADER["flash_freq"]}
    run("tools/make-app-image.sh", "release", str(safeboot), "zrh-safeboot",
        env={**image_env, "MAX_APP_BYTES": str(sb_slot), "TARGET_DIR": str(ROOT / sb_target)})
    check_lite_app(safeboot.read_bytes(), "zrh-safeboot", sb_version, flash=S3MG21_HEADER)
    check_trust(safeboot.name, safeboot.read_bytes(), release_keys())
    if app_build_time(safeboot.read_bytes()):
        raise ReleaseError(f"zrh-safeboot ({spec['updater_suffix']}) carries a build time: CONFIG_APP_COMPILE_TIME_DATE "
                           "must stay off")
    app = out / f"{stem}-app.bin"
    full = out / f"{stem}-full.bin"
    run("tools/make-app-image.sh", "release", str(app), spec["package"],
        env={**image_env, "MAX_APP_BYTES": str(slot), "TARGET_DIR": str(ROOT / target)})
    check_lite_app(app.read_bytes(), fw, version, flash=S3MG21_HEADER)
    # Padded to the flash size: nothing of the module's earlier firmware (its table, nvs) left behind.
    pieces = [(0x0, boot), (0x8000, table), (otadata_off, otadata), (sb_off, safeboot), (app_off, app)]
    run("esptool", "--chip", spec["chip"], "merge-bin", "-o", str(full), "--flash-mode", "keep", "--flash-freq", "keep",
        "--flash-size", "keep", "--pad-to-size", size,
        *[x for off, piece in pieces for x in (hex(off), str(piece))])
    data = full.read_bytes()
    if len(data) != 4 * 1024 * 1024:
        raise ReleaseError(f"{full.name}: {len(data)} B, not the 4 MB flash")
    for off, piece in pieces:
        if data[off:off + piece.stat().st_size] != piece.read_bytes():
            raise ReleaseError(f"{fw}: {piece.name} differs inside {full.name}")
    files = {"bootloader": file_entry(boot, 0), "partition_table": file_entry(table, 0x8000),
             "otadata": file_entry(otadata, otadata_off), "safeboot": file_entry(safeboot, sb_off)}
    entry = s3mg21_entry(version, file_entry(full, 0), files, file_entry(app, app_off), sb_version, spec)
    elf = ROOT / target / spec["rust_target"] / "release" / spec["package"]
    entry["elf_sha256"] = check_elf(spec["id"], app.read_bytes(), elf)
    entry["safeboot_elf_sha256"] = check_elf(spec["id"] + " updater", safeboot.read_bytes(), sb_elf)
    entry[ELF_KEY] = (f"{fw}-{version}.elf", elf)
    return entry, (f"zrh-safeboot-{sb_version}-{spec['updater_suffix']}.elf", sb_elf)


def check_mp10_sdkconfig(text: str) -> None:
    """The SONOFF Dongle-MP10's ESP-IDF build: octal PSRAM (found or not), 16 MB flash, a bootloader with app
    rollback (the updater's trial), the console on the S3's USB-Serial-JTAG (the board's only USB port), the SPI
    Ethernet (its CH390)."""
    lines = set(text.splitlines())
    for want in ("CONFIG_SPIRAM=y", "CONFIG_SPIRAM_MODE_OCT=y", "CONFIG_SPIRAM_IGNORE_NOTFOUND=y",
                 'CONFIG_ESPTOOLPY_FLASHSIZE="16MB"', "CONFIG_BOOTLOADER_APP_ROLLBACK_ENABLE=y",
                 "CONFIG_ESP_CONSOLE_USB_SERIAL_JTAG=y", "CONFIG_ETH_USE_SPI_ETHERNET=y"):
        if want not in lines:
            raise ReleaseError(f"the zrh-mp10 build's sdkconfig lacks {want}")


def mp10_bootloader(target: str | None = None) -> Path:
    """The bootloader of the SONOFF Dongle-MP10's ESP-IDF build."""
    target = target if target is not None else MP10_TARGET  # at call time: --tables may replace it
    for out in glob.glob(str(ROOT / target / f"{MP10['rust_target']}/release/build/esp-idf-sys-*/out")):
        sdkconfig = Path(out, "sdkconfig")
        boot = Path(out, "build/bootloader/bootloader.bin")
        if boot.is_file() and sdkconfig.is_file() and f'CONFIG_APP_PROJECT_VER="{MP10["firmware"]}-' in sdkconfig.read_text():
            check_mp10_sdkconfig(sdkconfig.read_text())
            return boot
    raise ReleaseError(f"no zrh-mp10 ESP-IDF bootloader in {target}/ (build firmware/mp10 first, see hub-release.yml)")


def mp10_install_steps(full: str, parts: list[tuple[int, str]]) -> list[str]:
    """Shown by the web flasher with its erase-only install (docs/sonoff-dongle-mp10.md has the whole procedure)."""
    return [
        "Untested on hardware: no Dongle-MP10 has run the hub yet. Follow docs/sonoff-dongle-mp10.md (the backup, "
        "the install, the radio, the way back). esptool 5; esptool 4.x spells the commands with underscores "
        "(read_flash, erase_flash, write_flash).",
        "The radio keeps its firmware: SONOFF's Z-Stack 3.x.0 ZNP coordinator on the CC2674P10 (the build 20250321 "
        "at 115 200 Bd); the hub replaces it later from its web UI (Settings › Zigbee radio firmware) through the "
        "CC2674P10's ROM bootloader (an Intel HEX file whose bootloader pin is DIO_15, active low).",
        "Connect the dongle's USB-C port (the ESP32-S3's USB-Serial-JTAG). Under SONOFF's firmware: hold the button, "
        "plug the cable in, release the button (the S3's ROM loader). First: back up the whole flash twice and "
        "compare the copies (esptool --chip esp32s3 -p PORT -b 921600 read-flash 0 ALL mp10-a.bin, then -b.bin); "
        "the backup, or SONOFF's factory image from the SONOFF Dongle Flasher, is the way back.",
        f"Install: the web flasher erases the flash and writes {full} at 0x0 (the whole 16 MB: bootloader, "
        f"partition table, otadata, the updater and the hub), or esptool --chip esp32s3 -p PORT erase-flash, then "
        f"esptool --chip esp32s3 -p PORT -b 921600 write-flash 0x0 {full} (or the parts: write-flash "
        + " ".join(f"0x{off:X} {name}" for off, name in parts) + "). Unplug and plug the dongle in again.",
        "First boot: the console on the same USB port (wifi set <ssid> <password>; token prints the API token), "
        "an Ethernet cable (DHCP; PoE or USB power), or the setup access point zrh-sonoff-dongle-mp10-XXXX; then "
        "the web UI at http://zrh-sonoff-dongle-mp10-xxxx.local/ or the address your router shows. Updates then "
        "come from the web UI or Home Assistant (the hub reboots into its updater).",
    ]


def mp10_entry(version: str, full: dict, parts: dict[str, dict], app: dict, safeboot_version: str) -> dict:
    """`parts`: the bootloader, partition_table, otadata and safeboot files."""
    spec = MP10
    offsets = sorted((f["offset"], f["name"]) for f in [*parts.values(), app])
    return {
        "id": spec["id"],
        "title": spec["title"],
        "product": "zigbee-rs-hub",
        "firmware": spec["firmware"],
        **edition_field(spec),
        "chip": spec["chip"],
        "chip_family": spec["chip_family"],
        "flash_size": MP10_HEADER["flash_size"],
        "layout": spec["layout"],
        "psram": spec["psram"],
        "features": spec["features"],
        "experimental": spec["experimental"],
        # RFC 0001 decision Q2: the web flasher asks before installing an image no unit has run.
        "hardware_tested": spec["hardware_tested"],
        "hardware_status": MP10_HARDWARE_STATUS,
        # Installed by the web flasher over the S3's USB-Serial-JTAG: the full image with an erase only, after
        # the backup its page asks for.
        "web_install": spec["web_install"],
        **usb_erase_field(spec),
        **improv_field(spec),
        "note": spec["note"],
        "connect": spec["connect"],
        "install_steps": mp10_install_steps(full["name"], offsets),
        "radio": spec["radio"],
        "app_version": f"{spec['firmware']}-{version}",
        "safeboot_version": f"zrh-safeboot-{safeboot_version}",
        "files": {
            "full": {**full, "use": "after erase-flash, at 0x0: the whole 16 MB (bootloader, partition table, "
                     "otadata, the updater, the app)"},
            "bootloader": {**parts["bootloader"], "use": "this board's build (app rollback)"},
            "partition_table": {**parts["partition_table"], "use": "the S3's 16 MB safeboot table"},
            "otadata": {**parts["otadata"], "partition": "otadata",
                        "use": "a USB install: selects the hub's slot (ota_0), no trial"},
            "safeboot": {**parts["safeboot"], "partition": SAFEBOOT_PARTITION,
                         "use": "the updater for this board (factory slot)"},
            "app": {**app, "partition": MP10_APP_PARTITION,
                    "use": "ota_0; also the file the updater installs (an upload, or the online install)"},
        },
        "flash": ["full"],
        "preserved": [],
        "fw_update": None,
    }


def build_mp10(version: str, out: Path, target: str | None = None) -> tuple[dict, tuple[str, Path]]:
    """The SONOFF Dongle-MP10's entry (`zrh-mp10`, built into `target`, target-mp10/ by default; its updater in
    target-safeboot-mp10/) and the updater's ELF for the archive."""
    target = target if target is not None else MP10_TARGET  # at call time: --tables may replace it
    spec = MP10
    if cargo_version(f"{spec['crate']}/Cargo.toml") != version:
        raise ReleaseError(f"{spec['crate']}/Cargo.toml is at {cargo_version(spec['crate'] + '/Cargo.toml')}, "
                           f"the release is {version} (the hub images of one release share its version)")
    size = MP10_HEADER["flash_size"]
    parts = partitions(ROOT / MP10_CSV)
    app_off, slot = parts[MP10_APP_PARTITION]
    otadata_off, otadata_size = parts["otadata"]
    sb_off, sb_slot = parts[SAFEBOOT_PARTITION]
    fw = spec["firmware"]
    stem = f"{fw}-{version}"
    # The S3's bootloader is at 0x0.
    boot = out / f"{stem}-bootloader.bin"
    boot.write_bytes(mp10_bootloader(target).read_bytes())
    if {k: v for k, v in image_header(boot.read_bytes()).items() if k in MP10_HEADER} != MP10_HEADER:
        raise ReleaseError(f"the zrh-mp10 bootloader's header {image_header(boot.read_bytes())}, "
                           f"expected {MP10_HEADER}")
    table = out / f"{stem}-partitions.bin"
    run("tools/make-partition-table.sh", MP10_CSV, str(table), size)
    otadata = out / f"{stem}-otadata.bin"
    otadata.write_bytes(otadata_ota0(otadata_size))
    sb_version = cargo_version("firmware/safeboot/Cargo.toml")
    safeboot = out / f"zrh-safeboot-{sb_version}-{spec['updater_suffix']}.bin"
    sb_elf = ROOT / MP10_SAFEBOOT_TARGET / spec["rust_target"] / "release" / "zrh-safeboot"
    if not sb_elf.is_file():
        raise ReleaseError(f"{sb_elf.relative_to(ROOT)} missing (tools/build-hub-firmware.sh --layout safeboot-mp10)")
    image_env = {"CHIP": spec["chip"], "FLASH_SIZE": size, "FLASH_FREQ": MP10_HEADER["flash_freq"]}
    run("tools/make-app-image.sh", "release", str(safeboot), "zrh-safeboot",
        env={**image_env, "MAX_APP_BYTES": str(sb_slot), "TARGET_DIR": str(ROOT / MP10_SAFEBOOT_TARGET)})
    check_lite_app(safeboot.read_bytes(), "zrh-safeboot", sb_version, flash=MP10_HEADER)
    check_trust(safeboot.name, safeboot.read_bytes(), release_keys())
    if app_build_time(safeboot.read_bytes()):
        raise ReleaseError("zrh-safeboot (mp10) carries a build time: CONFIG_APP_COMPILE_TIME_DATE must stay off")
    app = out / f"{stem}-app.bin"
    full = out / f"{stem}-full.bin"
    run("tools/make-app-image.sh", "release", str(app), spec["package"],
        env={**image_env, "MAX_APP_BYTES": str(slot), "TARGET_DIR": str(ROOT / target)})
    check_lite_app(app.read_bytes(), fw, version, flash=MP10_HEADER)
    # Padded to the flash size: nothing of SONOFF's firmware (its table, nvs, files) left behind.
    pieces = [(0x0, boot), (0x8000, table), (otadata_off, otadata), (sb_off, safeboot), (app_off, app)]
    run("esptool", "--chip", spec["chip"], "merge-bin", "-o", str(full), "--flash-mode", "keep", "--flash-freq", "keep",
        "--flash-size", "keep", "--pad-to-size", size,
        *[x for off, piece in pieces for x in (hex(off), str(piece))])
    data = full.read_bytes()
    if len(data) != 16 * 1024 * 1024:
        raise ReleaseError(f"{full.name}: {len(data)} B, not the 16 MB flash")
    for off, piece in pieces:
        if data[off:off + piece.stat().st_size] != piece.read_bytes():
            raise ReleaseError(f"{fw}: {piece.name} differs inside {full.name}")
    files = {"bootloader": file_entry(boot, 0), "partition_table": file_entry(table, 0x8000),
             "otadata": file_entry(otadata, otadata_off), "safeboot": file_entry(safeboot, sb_off)}
    entry = mp10_entry(version, file_entry(full, 0), files, file_entry(app, app_off), sb_version)
    elf = ROOT / target / spec["rust_target"] / "release" / spec["package"]
    entry["elf_sha256"] = check_elf(spec["id"], app.read_bytes(), elf)
    entry["safeboot_elf_sha256"] = check_elf(spec["id"] + " updater", safeboot.read_bytes(), sb_elf)
    entry[ELF_KEY] = (f"{fw}-{version}.elf", elf)
    return entry, (f"zrh-safeboot-{sb_version}-{spec['updater_suffix']}.elf", sb_elf)


def check_pr2_sdkconfig(text: str) -> None:
    """The ZBBridge-PR2's ESP-IDF build: octal PSRAM, 16 MB, no core dump writer (its table has no partition
    for one), a bootloader with app rollback (the updater's trial)."""
    lines = set(text.splitlines())
    for want in ("CONFIG_SPIRAM_MODE_OCT=y", 'CONFIG_ESPTOOLPY_FLASHSIZE="16MB"', "CONFIG_ESP_COREDUMP_ENABLE_TO_NONE=y",
                 "CONFIG_BOOTLOADER_APP_ROLLBACK_ENABLE=y"):
        if want not in lines:
            raise ReleaseError(f"the zrh-pr2 build's sdkconfig lacks {want}")


def pr2_bootloader(target: str | None = None) -> Path:
    """The bootloader of the ZBBridge-PR2's ESP-IDF build."""
    target = target if target is not None else PR2_TARGET  # at call time: --tables may replace it
    for out in glob.glob(str(ROOT / target / f"{PR2['rust_target']}/release/build/esp-idf-sys-*/out")):
        sdkconfig = Path(out, "sdkconfig")
        boot = Path(out, "build/bootloader/bootloader.bin")
        if boot.is_file() and sdkconfig.is_file() and f'CONFIG_APP_PROJECT_VER="{PR2["firmware"]}-' in sdkconfig.read_text():
            check_pr2_sdkconfig(sdkconfig.read_text())
            return boot
    raise ReleaseError(f"no zrh-pr2 ESP-IDF bootloader in {target}/ (tools/build-hub-firmware.sh --layout pr2)")


def check_pr2_matter_sdkconfig(text: str) -> None:
    """zrh-pr2-matter's ESP-IDF build: zrh-pr2's (check_pr2_sdkconfig) and IPv6 (Matter's transport)."""
    check_pr2_sdkconfig(text)
    if "CONFIG_LWIP_IPV6=y" not in set(text.splitlines()):
        raise ReleaseError("the zrh-pr2-matter build's sdkconfig lacks CONFIG_LWIP_IPV6=y")


def pr2_matter_sdkconfig(target: str | None = None) -> str:
    """The sdkconfig of zrh-pr2-matter's ESP-IDF build (its bootloader is not released: zrh-pr2's is)."""
    target = target if target is not None else PR2_MATTER_TARGET  # at call time: --tables may replace it
    for out in glob.glob(str(ROOT / target / f"{PR2_MATTER['rust_target']}/release/build/esp-idf-sys-*/out")):
        sdkconfig = Path(out, "sdkconfig")
        if sdkconfig.is_file() and f'CONFIG_APP_PROJECT_VER="{PR2_MATTER["firmware"]}-' in sdkconfig.read_text():
            return sdkconfig.read_text()
    raise ReleaseError(f"no zrh-pr2-matter ESP-IDF build in {target}/ (tools/build-hub-firmware.sh --layout pr2-matter)")


def pr2_install_steps(full: str, parts: list[tuple[int, str]]) -> list[str]:
    """Shown by the web flasher with its erase-only install (docs/sonoff-zbbridge-pr2.md has the whole procedure)."""
    return [
        "Experimental: follow docs/sonoff-zbbridge-pr2.md. First a backup of the whole 16 MB flash: it holds "
        "SONOFF's firmware, its eWeLink and Matter credentials and the device's factory data, the only way back "
        "(esptool --chip esp32s3 -p <PORT> -b 921600 read-flash 0 ALL pr2-a.bin, then -b.bin; compare; keep them "
        "private). The install erases the flash and writes the full image " + full + " at 0x0; the parts: "
        + ", ".join(f"{name} at 0x{off:X}" for off, name in parts) + ".",
        "The PR2 then boots the hub (hub mode). Without Wi-Fi settings it opens the setup access point "
        "zrh-sonoff-zbbridge-pr2-XXXX after 30 s (Wi-Fi from a phone; confirm each change there by holding the "
        "pinhole button 3-10 s until the blue LED blinks fast, or setup confirm on the console, the second serial "
        "port), or use the console: wifi set <ssid> <password>, token. The pinhole button is the S3's BOOT strap: "
        "do not hold it while the PR2 powers up. Then flash the H2's zigbee-rs NCP from the web UI (Settings › Zigbee "
        "radio firmware): SONOFF's RCP firmware on the H2 does not speak ZRHP.",
    ]


def pr2_matter_steps() -> list[str]:
    """zrh-pr2-matter's steps after zrh-pr2's (docs/matter-bridge.md)."""
    return [
        "Matter (experimental, test certificates: not certified, for trying out only; docs/matter-bridge.md): the "
        "hub's Zigbee devices as bridged devices in Matter controllers over Wi-Fi. Settings › Matter shows the setup "
        "code and its QR code; controllers commission the hub on the network. Home Assistant: first turn on the "
        "Matter Server app's test-net DCL option (Settings › Apps › Matter Server › Configuration: "
        "enable_test_net_dcl; an add-on before Home Assistant 2026.2), or the Matter integration refuses the test "
        "certificate. Apple Home warns about an uncertified accessory (\"Add Anyway\"); Google Home needs the test "
        "vendor 0xFFF1 and product 0x8001 in a Google Home Developer Console project.",
        "Its own update channel: the hub's update check and Home Assistant's update entity offer zrh-pr2-matter "
        "releases only, never zrh-pr2 (nor zrh-pr2-matter to a zrh-pr2 hub). To switch either way, upload the other "
        "image's app file (Settings › Firmware): Wi-Fi, the network and the devices stay; remove the hub from "
        "the Matter controllers (or Settings › Matter › Reset Matter) before leaving zrh-pr2-matter. Then wait "
        "until Settings › Firmware shows the new image as \"Last good\" (its version and board id, about a "
        "minute after it started healthy) before uploading anything else: until then the updater's recovery "
        "puts the previous channel's last good release back.",
    ]


def pr2_entry(version: str, full: dict, parts: dict[str, dict], app: dict, safeboot_version: str,
              matter: bool = False) -> dict:
    """`parts`: the bootloader, partition_table, otadata and safeboot files; `matter`: zrh-pr2-matter's entry."""
    spec = PR2_MATTER if matter else PR2
    offsets = sorted((f["offset"], f["name"]) for f in [*parts.values(), app])
    return {
        "id": spec["id"],
        "title": spec["title"],
        "product": "zigbee-rs-hub",
        "firmware": spec["firmware"],
        **edition_field(spec),
        "chip": spec["chip"],
        "chip_family": spec["chip_family"],
        "flash_size": PR2_HEADER["flash_size"],
        "layout": spec["layout"],
        "psram": spec["psram"],
        "features": spec["features"],
        "experimental": spec["experimental"],
        # RFC 0001 decision Q2: the web flasher asks before installing an image no unit has run.
        "hardware_tested": spec["hardware_tested"],
        "hardware_status": PR2_MATTER_HARDWARE_STATUS if matter else PR2_HARDWARE_STATUS,
        # As the GW90-TI's: the full image with an erase only (the stock table, nvs, certificates and LittleFS
        # must not stay), after the backup its page asks for. No Improv: the hub opens its setup access point.
        "web_install": spec["web_install"],
        **usb_erase_field(spec),
        **improv_field(spec),
        "note": spec["note"],
        "connect": spec["connect"],
        "install_steps": pr2_install_steps(full["name"], offsets) + (pr2_matter_steps() if matter else []),
        "radio": spec["radio"],
        "app_version": f"{spec['firmware']}-{version}",
        "safeboot_version": f"zrh-safeboot-{safeboot_version}",
        "files": {
            "full": {**full, "use": "after erase-flash, at 0x0: the whole 16 MB (bootloader, partition table, "
                     "otadata, the updater, the app)"},
            "bootloader": {**parts["bootloader"], "use": "the 16 MB build's (app rollback)"},
            "partition_table": {**parts["partition_table"], "use": "the 16 MB safeboot table"},
            "otadata": {**parts["otadata"], "partition": "otadata",
                        "use": "a USB install: selects the hub's slot (ota_0), no trial"},
            "safeboot": {**parts["safeboot"], "partition": SAFEBOOT_PARTITION,
                         "use": "the updater for this board (factory slot)"},
            "app": {**app, "partition": PR2_APP_PARTITION,
                    "use": "ota_0; also the file the updater installs (an upload, or the online install)"},
        },
        "flash": ["full"],
        "preserved": [],
        "fw_update": None,
    }


def build_pr2(version: str, out: Path, target: str | None = None,
              safeboot_target: str | None = None) -> tuple[dict, tuple[str, Path]]:
    """The ZBBridge-PR2's entry (`zrh-pr2`: tbr-hub built into `target`, target-pr2/ by default; its updater in
    `safeboot_target`) and the updater's ELF for the archive."""
    safeboot_target = safeboot_target if safeboot_target is not None else PR2_SAFEBOOT_TARGET  # at call time: --tables may replace it
    target = target if target is not None else PR2_TARGET  # at call time: --tables may replace it
    spec = PR2
    size = PR2_HEADER["flash_size"]
    parts = partitions(ROOT / PR2_CSV)
    app_off, slot = parts[PR2_APP_PARTITION]
    otadata_off, otadata_size = parts["otadata"]
    sb_off, sb_slot = parts[SAFEBOOT_PARTITION]
    fw = spec["firmware"]
    stem = f"{fw}-{version}"
    # The bootloader configures the flash from its own header: the board's size.
    boot = out / f"{stem}-bootloader.bin"
    run("esptool", "--chip", spec["chip"], "merge-bin", "--flash-size", size, "-o", str(boot), "0x0",
        str(pr2_bootloader(target)))
    if {k: v for k, v in image_header(boot.read_bytes()).items() if k in PR2_HEADER} != PR2_HEADER:
        raise ReleaseError(f"the zrh-pr2 bootloader's header {image_header(boot.read_bytes())}, expected {PR2_HEADER}")
    table = out / f"{stem}-partitions.bin"
    run("tools/make-partition-table.sh", PR2_CSV, str(table), size)
    otadata = out / f"{stem}-otadata.bin"
    otadata.write_bytes(otadata_ota0(otadata_size))
    sb_version = cargo_version("firmware/safeboot/Cargo.toml")
    safeboot = out / f"zrh-safeboot-{sb_version}-{spec['updater_suffix']}.bin"
    sb_elf = ROOT / safeboot_target / spec["rust_target"] / "release" / "zrh-safeboot"
    if not sb_elf.is_file():
        raise ReleaseError(f"{sb_elf.relative_to(ROOT)} missing (tools/build-hub-firmware.sh --layout safeboot-pr2)")
    run("tools/make-app-image.sh", "release", str(safeboot), "zrh-safeboot",
        env={"FLASH_SIZE": size, "MAX_APP_BYTES": str(sb_slot), "TARGET_DIR": str(ROOT / safeboot_target)})
    sb_data = safeboot.read_bytes()
    if app_version(sb_data) != f"zrh-safeboot-{sb_version}":
        raise ReleaseError(f"zrh-safeboot (pr2) reports {app_version(sb_data)!r}, Cargo.toml {sb_version}")
    check_trust(safeboot.name, sb_data, release_keys())
    if app_build_time(sb_data):
        raise ReleaseError("zrh-safeboot (pr2) carries a build time: CONFIG_APP_COMPILE_TIME_DATE must stay off")
    if ANY_BUILD_MARKER.search(sb_data):
        raise ReleaseError("the updater image (pr2) carries a tbr-hub build marker")
    app = out / f"{stem}-app.bin"
    full = out / f"{stem}-full.bin"
    elf = ROOT / target / spec["rust_target"] / "release" / spec["package"]
    run("tools/make-app-image.sh", "release", str(app), spec["package"],
        env={"FLASH_SIZE": size, "MAX_APP_BYTES": str(slot), "TARGET_DIR": str(ROOT / target)})
    reported = app_version(app.read_bytes())
    if reported != f"{fw}-{version}":
        raise ReleaseError(f"{fw} reports {reported!r}, the release is {version} (firmware/hub/sdkconfig.pr2)")
    check_build(spec, *build_marker(app.read_bytes()))
    pieces = [(0x0, boot), (0x8000, table), (otadata_off, otadata), (sb_off, safeboot), (app_off, app)]
    # Padded to the flash size: the whole flash written, nothing of SONOFF's firmware (its table, nvs, the
    # certificates, LittleFS in the new hubdata) left behind even without the erase.
    run("esptool", "--chip", spec["chip"], "merge-bin", "-o", str(full), "--flash-mode", "keep", "--flash-freq", "keep",
        "--flash-size", "keep", "--pad-to-size", size,
        *[x for off, piece in pieces for x in (hex(off), str(piece))])
    data = full.read_bytes()
    if len(data) != 16 * 1024 * 1024:
        raise ReleaseError(f"{full.name}: {len(data)} B, not the 16 MB flash")
    for off, piece in pieces:
        if data[off:off + piece.stat().st_size] != piece.read_bytes():
            raise ReleaseError(f"{fw}: {piece.name} differs inside {full.name}")
    files = {"bootloader": file_entry(boot, 0), "partition_table": file_entry(table, 0x8000),
             "otadata": file_entry(otadata, otadata_off), "safeboot": file_entry(safeboot, sb_off)}
    entry = pr2_entry(version, file_entry(full, 0), files, file_entry(app, app_off), sb_version)
    entry["elf_sha256"] = check_elf(spec["id"], app.read_bytes(), elf)
    entry["safeboot_elf_sha256"] = check_elf(spec["id"] + " updater", sb_data, sb_elf)
    entry[ELF_KEY] = (f"{fw}-{version}.elf", elf)
    return entry, (f"zrh-safeboot-{sb_version}-{spec['updater_suffix']}.elf", sb_elf)


# zrh-pr2's files that zrh-pr2-matter's entry lists as its own (the same files).
PR2_SHARED = ("bootloader", "partition_table", "otadata", "safeboot")


def build_pr2_matter(version: str, out: Path, pr2: dict, target: str | None = None) -> dict:
    """zrh-pr2-matter's entry: zrh-pr2 with the Matter bridge, built into `target` (target-pr2-matter/ by
    default); its app and its full flash image on the bootloader, partition table, otadata and updater of
    `pr2`, zrh-pr2's entry, whose files are in `out` (build_pr2)."""
    target = target if target is not None else PR2_MATTER_TARGET  # at call time: --tables may replace it
    spec = PR2_MATTER
    size = PR2_HEADER["flash_size"]
    parts = partitions(ROOT / PR2_CSV)
    app_off, slot = parts[PR2_APP_PARTITION]
    fw = spec["firmware"]
    stem = f"{fw}-{version}"
    check_pr2_matter_sdkconfig(pr2_matter_sdkconfig(target))
    shared = {role: {k: pr2["files"][role][k] for k in ("name", "size", "sha256", "offset")} for role in PR2_SHARED}
    app = out / f"{stem}-app.bin"
    full = out / f"{stem}-full.bin"
    elf = ROOT / target / spec["rust_target"] / "release" / spec["package"]
    run("tools/make-app-image.sh", "release", str(app), spec["package"],
        env={"FLASH_SIZE": size, "MAX_APP_BYTES": str(slot), "TARGET_DIR": str(ROOT / target)})
    reported = app_version(app.read_bytes())
    if reported != f"{fw}-{version}":
        raise ReleaseError(f"{fw} reports {reported!r}, the release is {version} (firmware/hub/sdkconfig.matter)")
    check_build(spec, *build_marker(app.read_bytes()))
    pieces = [(f["offset"], out / f["name"]) for f in shared.values()] + [(app_off, app)]
    for (off, piece), f in zip(pieces, shared.values()):
        if sha256(piece) != f["sha256"]:
            raise ReleaseError(f"{fw}: {piece.name} is not zrh-pr2's")
    run("esptool", "--chip", spec["chip"], "merge-bin", "-o", str(full), "--flash-mode", "keep", "--flash-freq", "keep",
        "--flash-size", "keep", "--pad-to-size", size,
        *[x for off, piece in sorted(pieces) for x in (hex(off), str(piece))])
    data = full.read_bytes()
    if len(data) != 16 * 1024 * 1024:
        raise ReleaseError(f"{full.name}: {len(data)} B, not the 16 MB flash")
    for off, piece in pieces:
        if data[off:off + piece.stat().st_size] != piece.read_bytes():
            raise ReleaseError(f"{fw}: {piece.name} differs inside {full.name}")
    entry = pr2_entry(version, file_entry(full, 0), shared, file_entry(app, app_off),
                      cargo_version("firmware/safeboot/Cargo.toml"), matter=True)
    entry["elf_sha256"] = check_elf(spec["id"], app.read_bytes(), elf, matter=True)
    entry["safeboot_elf_sha256"] = pr2["safeboot_elf_sha256"]
    entry[ELF_KEY] = (f"{fw}-{version}.elf", elf)
    return entry


def lock_version(crate: str) -> str | None:
    """`crate`'s version in Cargo.lock (the first entry)."""
    m = re.search(rf'name = "{re.escape(crate)}"\nversion = "([^"]+)"', (ROOT / "Cargo.lock").read_text())
    return m.group(1) if m else None


def zigbee_rs_rev() -> str:
    lock = (ROOT / "Cargo.lock").read_text()
    m = re.search(r'name = "zigbee-zrhp"\nversion = "[^"]+"\nsource = "git\+[^#]+#([0-9a-f]{40})"', lock)
    if m is None:
        raise ReleaseError("zigbee-zrhp source revision not found in Cargo.lock")
    return m.group(1)


def zrhp_protocol(rev: str) -> str | None:
    for checkout in glob.glob(os.path.expanduser(f"~/.cargo/git/checkouts/zigbee-rs-*/{rev[:7]}/zigbee-zrhp/src/lib.rs")):
        text = Path(checkout).read_text()
        major = re.search(r"PROTOCOL_MAJOR: u8 = (\d+);", text)
        minor = re.search(r"PROTOCOL_MINOR: u8 = (\d+);", text)
        if major and minor:
            return f"{major.group(1)}.{minor.group(1)}"
    return None


def hub_elfs(tbr: bool, donglem: bool, zbbp_target: str | None = None,
             pr2_target: str | None = None, pr2_matter_target: str | None = None,
             s3mg21_target: str | None = None, mp10_target: str | None = None,
             s3mg21_usj_target: str | None = None) -> list[tuple[str, Path]]:
    """(chip, ELF) of every hub image the selected boards release: the tbr-hub, zrh-donglem,
    zrh-zbbp, zrh-pr2, zrh-pr2-matter, zrh-s3-mg21, zrh-s3-mg21-usj and zrh-mp10 builds (`zbbp_target`, `pr2_target`,
    `pr2_matter_target`, `s3mg21_target`, `s3mg21_usj_target`, `mp10_target`: their target dirs, when released), whose
    Rust heap is in
    PSRAM, so
    their Rust code must not use S32C1I (tools/check-s32c1i.sh). tbr-bridge keeps no Rust data in
    PSRAM and is not listed, nor the lite images (no PSRAM support: S32C1I is atomic there)."""
    out = []
    if tbr:
        for spec in {s["target"]: s for s in s3_boards()}.values():
            out.append((spec["chip"], ROOT / spec["target"] / spec["rust_target"] / "release" / spec["package"]))
    if donglem:
        out.append((DONGLE["chip"], ROOT / DONGLE["target_dir"] / DONGLE["rust_target"] / "release" / DONGLE["package"]))
        if dongle_devtools():
            out.append((DONGLE["chip"], ROOT / DONGLE_DEVTOOLS["target_dir"] / DONGLE["rust_target"] / "release"
                        / DONGLE["package"]))
    if zbbp_target is not None:
        out.append((ZBBP["chip"], ROOT / zbbp_target / ZBBP["rust_target"] / "release" / ZBBP["package"]))
    if pr2_target is not None:
        out.append((PR2["chip"], ROOT / pr2_target / PR2["rust_target"] / "release" / PR2["package"]))
    if pr2_matter_target is not None:
        out.append((PR2_MATTER["chip"], ROOT / pr2_matter_target / PR2_MATTER["rust_target"] / "release"
                    / PR2_MATTER["package"]))
    if s3mg21_target is not None:
        out.append((S3MG21["chip"], ROOT / s3mg21_target / S3MG21["rust_target"] / "release" / S3MG21["package"]))
    if s3mg21_usj_target is not None:
        out.append((S3MG21_USJ["chip"], ROOT / s3mg21_usj_target / S3MG21_USJ["rust_target"] / "release"
                    / S3MG21_USJ["package"]))
    if mp10_target is not None:
        out.append((MP10["chip"], ROOT / mp10_target / MP10["rust_target"] / "release" / MP10["package"]))
    return out


# The board registry's images (RFC 0001: boards/images/*.toml, resolved by tools/boardc into
# boards/generated/images.json): the release tables are its projection (TABLES, set below).
IMAGES_JSON = ROOT / "boards/generated/images.json"
TABLES = ("BOARDS", "TARGET", "CONNECT", "CONNECT_STEPS", "SAFEBOOT_TARGET",
          "DONGLE", "DONGLE_DEVTOOLS",
          "LITE", "LITE_TARGET", "LITE_CSV", "LITE_APP_PARTITION", "LITE_HEADER", "LITE_HARDWARE_STATUS",
          "ZBBP", "ZBBP_TARGET", "ZBBP_SAFEBOOT_TARGET", "ZBBP_MIN_REV_FULL", "ZBBP_HARDWARE_STATUS", "ZBBP_HEADER",
          "GW90", "GW90_TARGET", "GW90_SAFEBOOT_TARGET", "GW90_CSV", "GW90_APP_PARTITION", "GW90_HEADER",
          "GW90_HARDWARE_STATUS",
          "GW03", "GW03_TARGET", "GW03_SAFEBOOT_TARGET", "GW03_HARDWARE_STATUS", "GW03_HEADER", "GW03_CSV",
          "GW03_APP_PARTITION",
          "S3MG21", "S3MG21_TARGET", "S3MG21_SAFEBOOT_TARGET", "S3MG21_HARDWARE_STATUS", "S3MG21_HEADER", "S3MG21_CSV",
          "S3MG21_APP_PARTITION",
          "S3MG21_USJ", "S3MG21_USJ_TARGET", "S3MG21_USJ_SAFEBOOT_TARGET", "S3MG21_USJ_HARDWARE_STATUS",
          "MP10", "MP10_TARGET", "MP10_SAFEBOOT_TARGET", "MP10_HARDWARE_STATUS", "MP10_HEADER", "MP10_CSV",
          "MP10_APP_PARTITION",
          "PR2", "PR2_TARGET", "PR2_SAFEBOOT_TARGET", "PR2_CSV", "PR2_APP_PARTITION", "PR2_HEADER", "PR2_HARDWARE_STATUS",
          "PR2_MATTER", "PR2_MATTER_TARGET", "PR2_MATTER_HARDWARE_STATUS")


def tables_from_images(images: list[dict]) -> dict:
    """The tables named in TABLES, as boards/generated/images.json's images say them: an image is picked by its
    board and edition, and every value comes from it (no default here)."""
    by_id = {i["id"]: i for i in images}

    def pick(board: str, edition: str | None = None) -> list[dict]:
        found = [i for i in images if i["board"] == board and (edition is None or i["edition"] == edition)]
        if not found:
            raise ReleaseError(f"{IMAGES_JSON.relative_to(ROOT)} has no image of board {board}"
                               + (f" ({edition} edition)" if edition else ""))
        return found

    def one(board: str, edition: str | None = None) -> dict:
        found = pick(board, edition)
        if len(found) != 1:
            raise ReleaseError(f"{len(found)} images of board {board}, expected one")
        return found[0]

    def s3_bootloader(s3: list[dict]) -> str:
        """The image whose bootloader every Thread BR image ships (their `bootloader_from`: one)."""
        named = {i["bootloader_from"] for i in s3 if i["bootloader_from"]}
        if len(named) != 1 or not named <= set(by_id):
            raise ReleaseError(f"the Thread BR images name {sorted(named) or 'no'} bootloader_from image, expected one")
        return named.pop()

    def header(i: dict) -> dict:
        return {"chip": i["chip"], "flash_mode": i["flash"]["mode"], "flash_size": i["flash"]["size"],
                "flash_freq": i["flash"]["freq"]}

    def release(i: dict) -> dict:
        """What every entry says from the image: edition, chip, layout, PSRAM, flasher fields, updater asset."""
        return {"edition": i["edition"], "chip": i["chip"], "chip_family": i["chip_family"], "layout": i["layout"],
                "psram": i["psram"], "experimental": i["experimental"], "web_install": i["web_install"],
                "usb_erase": i["usb_erase"], "improv": (i["flasher"] or {}).get("improv_wait_s"),
                "connect": i["connect"], "updater_suffix": (i["updater"] or {}).get("suffix"),
                "firmware": i["firmware"], "package": i["package"], "rust_target": i["rust_target"],
                "note": i["note"], "hardware_tested": i["hardware_tested"]}

    def gateway(i: dict) -> dict:
        return {"id": i["id"], "firmware": i["firmware"], "crate": i["crate"], "features": i["features"],
                "title": i["title"], "radio": i["radio"], **release(i)}

    # The Thread BR board's: the full images before the developer edition, 8 MB before 4 MB, quad before octal
    # (BOARDS: LAYOUTS × PSRAM_VARIANTS).
    s3 = sorted(pick("thread-br"), key=lambda i: (i["edition"] == "devtools", -int(i["flash"]["size"][:-2]),
                                                   i["psram"] == "octal"))
    boards = []
    for i in s3:
        b = {"id": i["id"], "title": i["title"], "flash_size": i["flash"]["size"], "layout": i["layout"],
             "csv": i["csv"], "app_partition": i["app_partition"], "max_app": i["max_app"], "target": i["target_dir"],
             "features": i["features"], "note": i["note"]}
        if i["edition"] != "full":
            b["edition"] = i["edition"]
        if i["requires_feature"]:
            b["requires_feature"] = i["requires_feature"]
        for k in ("size_group", "size_group_title"):
            if i["flasher"][k]:
                b[k] = i["flasher"][k]
        b["psram"] = i["psram"]
        b["match"] = {"embedded_psram_mb": i["flasher"]["embedded_psram_mb"]}
        # The rest of the release fields, but `edition`: only the developer edition's is in BOARDS (above).
        b.update({k: v for k, v in release(i).items() if k not in b and k != "edition"})
        boards.append(b)
    dongle, dongle_dev = one("dongle-m", "full"), one("dongle-m", "devtools")
    # The lite images: the one whose files the other ships first.
    lite = sorted(pick("hmg01-plus"), key=lambda i: i["shares"] is not None)
    zbbp, gw90, gw03, s3mg21 = one("zbbridge-pro"), one("avatto-gw90"), one("eachen-zb-gw03"), one("s3-mg21")
    s3mg21_usj = one("s3-mg21-usj")
    # One flash layout for the S3-MG21's two images (build_s3mg21 makes both with S3MG21's).
    if (header(s3mg21_usj), s3mg21_usj["csv"], s3mg21_usj["app_partition"]) != (header(s3mg21), s3mg21["csv"],
                                                                               s3mg21["app_partition"]):
        raise ReleaseError("zrh-s3-mg21-usj's flash, table or app partition differs from zrh-s3-mg21's")
    mp10 = one("sonoff-dongle-mp10")
    pr2, pr2m = one("sonoff-zbbridge-pr2", "full"), one("sonoff-zbbridge-pr2", "matter")
    pr2_spec = {"id": pr2["id"], "firmware": pr2["firmware"], "layout": pr2["layout"], "csv": pr2["csv"],
                "psram": pr2["psram"], "features": pr2["features"], "title": pr2["title"], "radio": pr2["radio"],
                **{k: v for k, v in release(pr2).items() if k not in ("layout", "psram")}}
    return {
        "BOARDS": boards,
        "CONNECT": s3[0]["connect"],
        "CONNECT_STEPS": s3[0]["connect_steps"],
        "SAFEBOOT_TARGET": s3[0]["updater"]["target_dir"],
        "DONGLE": {"id": dongle["id"], "title": dongle["title"], "csv": dongle["csv"],
                   "app_partition": dongle["app_partition"], "flash_size": dongle["flash"]["size"],
                   "flash_freq": dongle["flash"]["freq"], "min_rev_full": dongle["min_rev_full"],
                   "layout": dongle["layout"], "psram": dongle["psram"], "features": dongle["features"],
                   "hardware_status": dongle["hardware_status"], "note": dongle["note"], "connect": dongle["connect"],
                   **{k: v for k, v in release(dongle).items() if k not in ("layout", "psram", "connect")},
                   "firmware": dongle["firmware"], "target_dir": dongle["target_dir"]},
        "DONGLE_DEVTOOLS": {"id": dongle_dev["id"], "title": dongle_dev["title"], "features": dongle_dev["features"],
                            "edition": dongle_dev["edition"], "target_dir": dongle_dev["target_dir"],
                            "crate": dongle_dev["crate"], "requires_feature": dongle_dev["requires_feature"]},
        # The one bootloader of the S3 images: the build their `bootloader_from` names (target/).
        "TARGET": ROOT / by_id[s3_bootloader(s3)]["target_dir"] / f"{s3[0]['rust_target']}/release",
        "LITE": [gateway(i) for i in lite],
        "LITE_TARGET": lite[0]["target_dir"],
        "LITE_CSV": lite[0]["csv"],
        "LITE_APP_PARTITION": lite[0]["app_partition"],
        "LITE_HEADER": header(lite[0]),
        "LITE_HARDWARE_STATUS": lite[0]["hardware_status"],
        "ZBBP": gateway(zbbp),
        "ZBBP_TARGET": zbbp["target_dir"],
        "ZBBP_SAFEBOOT_TARGET": zbbp["updater"]["target_dir"],
        "ZBBP_MIN_REV_FULL": zbbp["min_rev_full"],
        "ZBBP_HARDWARE_STATUS": zbbp["hardware_status"],
        "ZBBP_HEADER": header(zbbp),
        "GW90": gateway(gw90),
        "GW90_TARGET": gw90["target_dir"],
        "GW90_SAFEBOOT_TARGET": gw90["updater"]["target_dir"],
        "GW90_CSV": gw90["csv"],
        "GW90_APP_PARTITION": gw90["app_partition"],
        "GW90_HEADER": header(gw90),
        "GW90_HARDWARE_STATUS": gw90["hardware_status"],
        "GW03": gateway(gw03),
        "GW03_TARGET": gw03["target_dir"],
        "GW03_SAFEBOOT_TARGET": gw03["updater"]["target_dir"],
        "GW03_HARDWARE_STATUS": gw03["hardware_status"],
        "GW03_HEADER": header(gw03),
        "GW03_CSV": gw03["csv"],
        "GW03_APP_PARTITION": gw03["app_partition"],
        "S3MG21": gateway(s3mg21),
        "S3MG21_TARGET": s3mg21["target_dir"],
        "S3MG21_SAFEBOOT_TARGET": s3mg21["updater"]["target_dir"],
        "S3MG21_HARDWARE_STATUS": s3mg21["hardware_status"],
        "S3MG21_HEADER": header(s3mg21),
        "S3MG21_CSV": s3mg21["csv"],
        "S3MG21_APP_PARTITION": s3mg21["app_partition"],
        "S3MG21_USJ": gateway(s3mg21_usj),
        "S3MG21_USJ_TARGET": s3mg21_usj["target_dir"],
        "S3MG21_USJ_SAFEBOOT_TARGET": s3mg21_usj["updater"]["target_dir"],
        "S3MG21_USJ_HARDWARE_STATUS": s3mg21_usj["hardware_status"],
        "MP10": gateway(mp10),
        "MP10_TARGET": mp10["target_dir"],
        "MP10_SAFEBOOT_TARGET": mp10["updater"]["target_dir"],
        "MP10_HARDWARE_STATUS": mp10["hardware_status"],
        "MP10_HEADER": header(mp10),
        "MP10_CSV": mp10["csv"],
        "MP10_APP_PARTITION": mp10["app_partition"],
        "PR2": pr2_spec,
        "PR2_TARGET": pr2["target_dir"],
        "PR2_SAFEBOOT_TARGET": pr2["updater"]["target_dir"],
        "PR2_CSV": pr2["csv"],
        "PR2_APP_PARTITION": pr2["app_partition"],
        "PR2_HEADER": header(pr2),
        "PR2_HARDWARE_STATUS": pr2["hardware_status"],
        "PR2_MATTER": {**pr2_spec, **release(pr2m), "id": pr2m["id"], "firmware": pr2m["firmware"],
                       "features": pr2m["features"], "title": pr2m["title"], "radio": pr2m["radio"]},
        "PR2_MATTER_TARGET": pr2m["target_dir"],
        "PR2_MATTER_HARDWARE_STATUS": pr2m["hardware_status"],
    }


def load_images(path: Path = IMAGES_JSON) -> list[dict]:
    data = json.loads(path.read_text())
    if data.get("schema") != 1:
        raise ReleaseError(f"{path}: schema {data.get('schema')!r}, this tool reads 1")
    return data["images"]


# The release tables, from the registry (see the top of this file). A missing, malformed or incomplete
# images.json is a ReleaseError naming it; run as a tool, one line, no traceback.
try:
    globals().update(tables_from_images(load_images()))
except (ReleaseError, OSError, ValueError, KeyError, TypeError, IndexError) as _error:
    _detail = str(_error) if isinstance(_error, ReleaseError) else f"{type(_error).__name__}: {_error}"
    _why = f"{IMAGES_JSON.relative_to(ROOT)}: {_detail}"
    if __name__ == "__main__":
        sys.exit(f"release-images: {_why} (cargo run -q --bin boardc -- gen)")
    raise ReleaseError(_why) from _error
# The lite updaters' ELF in their target dirs (target-safeboot*/): the classic ESP32's build.
LITE_SAFEBOOT_ELF = f"{LITE[0]['rust_target']}/release/zrh-safeboot"


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--list-elfs", action="store_true",
                        help="print `chip path` of every hub ELF the selected boards release, then exit")
    parser.add_argument("--version")
    parser.add_argument("--tag")
    parser.add_argument("--commit")
    parser.add_argument("--out")
    parser.add_argument("--date")
    parser.add_argument("--repository", default=os.environ.get("GITHUB_REPOSITORY", "faronov/zigbee-rs-hub"))
    parser.add_argument("--toolchain", default="{}")
    parser.add_argument("--boards", choices=["all", "tbr", "donglem", "lite", "zbbp", "gw90", "gw03", "s3mg21", "mp10",
                                             "pr2"],
                        default="all",
                        help="tbr: the S3 images and tbr-bridge; donglem: the SONOFF Dongle Max; lite: the lite "
                        "edition only; zbbp: the Zigbee Bridge Pro only; gw90: the AVATTO GW90-TI only; gw03: the "
                        "eWeLink ZB-GW03 only; s3mg21: the Egony S3-MG21's two images only; mp10: the SONOFF Dongle-MP10 only; "
                        "pr2: the SONOFF ZBBridge-PR2 only "
                        "(default: all)")
    parser.add_argument("--elf-archive", action="store_true",
                        help="also zigbee-rs-hub-<version>-elf.tar.zst with the hub ELFs (zstd; mtime SOURCE_DATE_EPOCH)")
    parser.add_argument("--lite", action="store_true",
                        help="also the lite edition (HMG-01 Plus: zrh-lite, zrh-lite-znp, built into target-lite/; their "
                        "updater, tools/build-hub-firmware.sh --layout safeboot-lite)")
    parser.add_argument("--lite-target", default=LITE_TARGET,
                        help=f"the cargo target dir of the lite builds (default {LITE_TARGET}/; ci.yml: target/)")
    parser.add_argument("--zbbp", action="store_true",
                        help="also the Zigbee Bridge Pro (zrh-zbbp, built into target-zbbp/; its updater, "
                        "tools/build-hub-firmware.sh --layout safeboot-zbbp)")
    parser.add_argument("--zbbp-target", default=ZBBP_TARGET,
                        help=f"the cargo target dir of the zrh-zbbp build (default {ZBBP_TARGET}/; ci.yml: target/)")
    parser.add_argument("--gw90", action="store_true",
                        help="also the AVATTO GW90-TI (zrh-gw90, built into target-gw90/; its updater, "
                        "tools/build-hub-firmware.sh --layout safeboot-gw90)")
    parser.add_argument("--gw90-target", default=GW90_TARGET,
                        help=f"the cargo target dir of the zrh-gw90 build (default {GW90_TARGET}/; ci.yml: target/)")
    parser.add_argument("--gw03", action="store_true",
                        help="also the eWeLink ZB-GW03 (zrh-gw03, built into target-gw03/; its updater, "
                        "tools/build-hub-firmware.sh --layout safeboot-gw03)")
    parser.add_argument("--gw03-target", default=GW03_TARGET,
                        help=f"the cargo target dir of the zrh-gw03 build (default {GW03_TARGET}/; ci.yml: target/)")
    parser.add_argument("--s3mg21", action="store_true",
                        help="also the Egony S3-MG21 (zrh-s3-mg21, built into target-s3mg21/; its updater, "
                        "tools/build-hub-firmware.sh --layout safeboot-s3mg21; and zrh-s3-mg21-usj for the V5LAN "
                        f"rev1.1S, built into {S3MG21_USJ_TARGET}/; its updater, --layout safeboot-s3mg21-usj)")
    parser.add_argument("--s3mg21-target", default=S3MG21_TARGET,
                        help=f"the cargo target dir of the zrh-s3-mg21 build (default {S3MG21_TARGET}/; ci.yml: target/)")
    parser.add_argument("--mp10", action="store_true",
                        help="also the SONOFF Dongle-MP10 (zrh-mp10, built into target-mp10/; its updater, "
                        "tools/build-hub-firmware.sh --layout safeboot-mp10)")
    parser.add_argument("--mp10-target", default=MP10_TARGET,
                        help=f"the cargo target dir of the zrh-mp10 build (default {MP10_TARGET}/; ci.yml: target/)")
    parser.add_argument("--pr2", action="store_true",
                        help="also the SONOFF ZBBridge-PR2 (zrh-pr2, tools/build-hub-firmware.sh --layout pr2 into "
                        "target-pr2/; its updater, --layout safeboot-pr2 into target-safeboot-pr2/)")
    parser.add_argument("--pr2-target", default=PR2_TARGET,
                        help=f"the cargo target dir of the zrh-pr2 build (default {PR2_TARGET}/)")
    parser.add_argument("--pr2-safeboot-target", default=PR2_SAFEBOOT_TARGET,
                        help=f"the cargo target dir of its updater (default {PR2_SAFEBOOT_TARGET}/)")
    parser.add_argument("--pr2-matter", action="store_true",
                        help="also the ZBBridge-PR2's experimental Matter image (zrh-pr2-matter, tools/build-hub-"
                        "firmware.sh --layout pr2-matter into target-pr2-matter/; with the PR2: it shares its parts)")
    parser.add_argument("--pr2-matter-target", default=PR2_MATTER_TARGET,
                        help=f"the cargo target dir of the zrh-pr2-matter build (default {PR2_MATTER_TARGET}/)")
    parser.add_argument("--add-linux", metavar="DIR",
                        help="only add the Linux binaries of DIR to the release set in --out (manifest, SHA256SUMS)")
    parser.add_argument("--unsigned", action="store_true",
                        help='mark the manifest "signature": "unsigned" (the release gets no release-manifest.json.sig)')
    args = parser.parse_args()
    tbr = args.boards in ("all", "tbr")
    donglem = args.boards in ("all", "donglem")
    lite = args.lite or args.boards == "lite"
    zbbp = args.zbbp or args.boards == "zbbp"
    gw90 = args.gw90 or args.boards == "gw90"
    gw03 = args.gw03 or args.boards == "gw03"
    s3mg21 = args.s3mg21 or args.boards == "s3mg21"
    mp10 = args.mp10 or args.boards == "mp10"
    pr2 = args.pr2 or args.boards == "pr2"
    if args.pr2_matter and not pr2:
        parser.error("--pr2-matter needs the ZBBridge-PR2 (--pr2 or --boards pr2): it shares its parts")
    if args.list_elfs:
        for chip, elf in hub_elfs(tbr, donglem, args.zbbp_target if zbbp else None, args.pr2_target if pr2 else None,
                                  args.pr2_matter_target if args.pr2_matter else None,
                                  args.s3mg21_target if s3mg21 else None, args.mp10_target if mp10 else None,
                                  S3MG21_USJ_TARGET if s3mg21 else None):
            print(chip, elf.relative_to(ROOT))
        return
    if args.add_linux:
        if args.version is None or args.out is None:
            parser.error("--add-linux needs --version and --out")
        try:
            print("Linux binaries added: " + ", ".join(add_linux(Path(args.out), Path(args.add_linux), args.version)))
        except (ReleaseError, OSError, ValueError) as error:
            sys.exit(f"release-images: {error}")
        return
    missing = [f"--{k}" for k in ("version", "tag", "commit", "out") if getattr(args, k) is None]
    if missing:
        parser.error("the following arguments are required: " + ", ".join(missing))
    try:
        if cargo_version("firmware/hub/Cargo.toml") != args.version:
            raise ReleaseError("firmware/hub/Cargo.toml version differs from the tag")
        out = Path(args.out)
        out.mkdir(parents=True, exist_ok=True)
        boards, components, extra_files = [], {}, []
        if tbr:
            release_boards = s3_boards()
            boot_src = idf_bootloader()
            boards += [build_board(spec, args.version, out, boot_src) for spec in release_boards]
            bridge_version = cargo_version("firmware/bridge/Cargo.toml")
            bridge = out / f"tbr-bridge-{bridge_version}-app.bin"
            run("tools/make-app-image.sh", "release", str(bridge), "tbr-bridge", env={"FLASH_SIZE": "4MB"})
            if app_version(bridge.read_bytes()) != f"tbr-bridge-{bridge_version}":
                raise ReleaseError(f"tbr-bridge reports {app_version(bridge.read_bytes())!r}, Cargo.toml {bridge_version}")
            # Reproducible: one name, one image across releases (firmware/bridge/sdkconfig.defaults).
            if app_build_time(bridge.read_bytes()):
                raise ReleaseError(f"tbr-bridge carries a build time ({app_build_time(bridge.read_bytes())}): "
                                   "CONFIG_APP_COMPILE_TIME_DATE must stay off")
            components["tbr-bridge (bridge mode)"] = bridge_version
            extra_files.append({"role": "tbr-bridge app (stock Espressif layout, ota_0 at 0x20000)",
                                **file_entry(bridge, None)})
        if donglem:
            boards.append(build_dongle(args.version, out))
            if dongle_devtools():
                boards.append(build_dongle(args.version, out, devtools=True))
        lite_elfs = []
        if lite:
            lite_boards, lite_elfs = build_lite(args.version, out, args.lite_target)
            boards += lite_boards
            components["zrh-safeboot (updater)"] = cargo_version("firmware/safeboot/Cargo.toml")
        if zbbp:
            zbbp_board, zbbp_updater = build_zbbp(args.version, out, args.zbbp_target)
            boards.append(zbbp_board)
            lite_elfs.append(zbbp_updater)
            components["zrh-safeboot (updater)"] = cargo_version("firmware/safeboot/Cargo.toml")
        if gw90:
            gw90_board, gw90_updater = build_gw90(args.version, out, args.gw90_target)
            boards.append(gw90_board)
            lite_elfs.append(gw90_updater)
            components["zrh-safeboot (updater)"] = cargo_version("firmware/safeboot/Cargo.toml")
        if gw03:
            gw03_board, gw03_updater = build_gw03(args.version, out, args.gw03_target)
            boards.append(gw03_board)
            lite_elfs.append(gw03_updater)
            components["zrh-safeboot (updater)"] = cargo_version("firmware/safeboot/Cargo.toml")
        if s3mg21:
            s3mg21_board, s3mg21_updater = build_s3mg21(args.version, out, args.s3mg21_target)
            boards.append(s3mg21_board)
            lite_elfs.append(s3mg21_updater)
            usj_board, usj_updater = build_s3mg21(args.version, out, spec=S3MG21_USJ)
            boards.append(usj_board)
            lite_elfs.append(usj_updater)
            components["zrh-safeboot (updater)"] = cargo_version("firmware/safeboot/Cargo.toml")
        if mp10:
            mp10_board, mp10_updater = build_mp10(args.version, out, args.mp10_target)
            boards.append(mp10_board)
            lite_elfs.append(mp10_updater)
            components["zrh-safeboot (updater)"] = cargo_version("firmware/safeboot/Cargo.toml")
        if pr2:
            pr2_board, pr2_updater = build_pr2(args.version, out, args.pr2_target, args.pr2_safeboot_target)
            boards.append(pr2_board)
            lite_elfs.append(pr2_updater)
            components["zrh-safeboot (updater)"] = cargo_version("firmware/safeboot/Cargo.toml")
            if args.pr2_matter:
                boards.append(build_pr2_matter(args.version, out, pr2_board, args.pr2_matter_target))
                components["rs-matter (zrh-pr2-matter)"] = lock_version("rs-matter") or "?"
        elfs = [b.pop(ELF_KEY) for b in boards if ELF_KEY in b] + lite_elfs
        if tbr:
            # The updater's ELF once (every S3 board's image is made from it).
            sb_version = cargo_version("firmware/safeboot/Cargo.toml")
            elfs.append((f"zrh-safeboot-{sb_version}.elf",
                         ROOT / SAFEBOOT_TARGET / BOARDS[0]["rust_target"] / "release" / "zrh-safeboot"))
            components["zrh-safeboot (updater)"] = sb_version
        if args.elf_archive:
            epoch = int(os.environ.get("SOURCE_DATE_EPOCH", "0"))
            extra_files.append(elf_archive(elfs, out, args.version, epoch))
        rev = zigbee_rs_rev()
        protocol = zrhp_protocol(rev)
        manifest = {
            "schema": SCHEMA,
            "product": "zigbee-rs-hub",
            "name": "zigbee-rs hub",
            "repository": args.repository,
            "tag": args.tag,
            "version": args.version,
            "prerelease": "-" in args.version,
            "channel": channel(args.version),
            "commit": args.commit,
            "build_id": args.commit[:16],
            "date": args.date or datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
            "zrhp": {"protocol": protocol} if protocol else None,
            "components": {**components, "zigbee-rs": rev[:12], "ESP-IDF": "v5.5.6"},
            "toolchain": json.loads(args.toolchain),
            "extra_files": extra_files,
            "boards": boards,
            "trust": {"release_keys": [key_id(k) for k in release_keys() if k]},
        }
        if args.unsigned:
            manifest["signature"] = "unsigned"
        write_manifests(out, manifest)
        names = sorted(p.name for p in out.iterdir() if p.is_file() and p.name != "SHA256SUMS")
        (out / "SHA256SUMS").write_text("".join(f"{sha256(out / n)}  {n}\n" for n in names))
        print(json.dumps({"tag": args.tag, "boards": [b["id"] for b in boards], "zrhp": protocol}))
    except (ReleaseError, OSError, subprocess.CalledProcessError) as error:
        sys.exit(f"release-images: {error}")


if __name__ == "__main__":
    main()
