**English** | [Русский](building.ru.md)

# Building and releasing

How to build the firmware and the desktop tools, which cargo features
select a coordinator backend, and how a release is made. The design and
the history behind it are in [Architecture](architecture.md).

## Toolchain

Xtensa Rust 1.97.0.0 from espup (`rust-version` of the workspace). Intel
macOS: esp-rs/rust-build has no `x86_64-apple-darwin` build after 1.90.0.0;
build esp-rs/rust's branch `esp-1.97.0.0` with `--experimental-targets=Xtensa`
(`x.py install`, tools cargo, clippy, rustfmt and src) and `rustup toolchain
link esp <prefix>`.

```sh
cargo install espup ldproxy --locked
espup install --toolchain-version 1.97.0.0 --targets esp32s3 --std
. ~/export-esp.sh
cd firmware/bridge && cargo build --release      # downloads ESP-IDF v5.5.6 into .embuild
cd ../.. && tools/make-app-image.sh              # -> target/tbr-bridge-app.bin
cargo test                                       # host tests: hub-core, hub-ncp, hubctl (stable Rust)
```

## The hub firmware (`tbr-hub`)

```sh
cargo test                                        # host: hub-core, hub-ncp (11 tests), hubctl
. ~/export-esp.sh && cd firmware/hub && cargo build --release
cd ../.. && MAX_APP_BYTES=3014656 tools/make-app-image.sh release target/tbr-hub-app.bin tbr-hub
```

CI builds both firmwares and checks `tbr-hub` against the app slots (3 MiB
production, 2 944 KiB dev).

## Coordinator backends (cargo features)

The application runs on a coordinator backend chosen at build time
(`docs/coordinator-boundary.md` §6, `docs/ezsp-backend.md`,
`docs/znp-backend.md`):

| Build | Backend features | Notes |
|---|---|---|
| `tbr-hub` (Thread BR board) | `zrhp` (default, required: the H2 speaks ZRHP; not marked in the image), `remote-radio` (default: a remote radio over TCP, `docs/remote-radio.md`; not marked), optional `ezsp` (EZSP on a remote radio; marked; in no image: it does not fit the slots) | the H2 NCP, or a remote radio over TCP (ZRHP; EZSP with `ezsp`); `app`, `mqtt`, `advanced`, `ota`, `ota-store`, `ezsp` are marked in the image |
| `hub-app` | `zrhp` (default), `ezsp`, `znp`, any together, or none; `remote-radio` (default) | `App::start_backend(Backend::zrhp(hub) / Backend::ezsp(…) / Backend::znp(…))`, `.remote(link)` on a remote radio (`remote-radio`); `App::start`/`start_with` need `zrhp` |
| `hub-mqtt`, `hub-ota` | none | link no hub-ncp or zigbee-zrhp (CI checks the tree) |
| `zigbee-rs-hub` (Linux) | `zrhp` + `ezsp` + `znp` + `remote-radio` (hub-app `advanced`, `ota-store`) | chosen at start: `--backend auto` asks the radio (EZSP, ZRHP, Z-Stack), on a serial port or a remote radio; `--probe` prints what answered (JSON) and exits (`docs/linux.md`) |
| `hubctl` | `zrhp` + `ezsp` + `znp` + `remote-radio` | `--sim` / `--serial` / `--tcp` (ZRHP); `--backend ezsp --sim` (the EZSP simulated NCP, `serve`) or `--tcp` (a remote EmberZNet NCP); `--backend znp --sim`, `--serial PATH` (a TI Z-Stack 3.x.0 coordinator stick) or `--tcp` (a remote one; `serve`); `probe` (what the radio on `--serial` or `--tcp` runs, as JSON) |
| `zrh-donglem` (Dongle Max) | `ezsp` + `zrhp` (hub-app `ezsp`, `zrhp`, `advanced`, `ota-store`), `remote-radio` (default; `--no-default-features`: a build without it); `zrh-slzb06` the same without `remote-radio` (`--features remote-radio` adds it) | the hub app on SONOFF's stock EmberZNet NCP or the zigbee-rs NCP on the MG24, detected at boot (`ncp_backend`; `docs/dongle-max.md`) |
| `zrh-s31hub` (ESP32-S31) | `zrhp` + `ezsp` (its own workspace) | the in-process zigbee-rs NCP, or a dongle on the USB host port (ZRHP, then EZSP, detected; `docs/esp32-s31.md`) |
| `zrh-lite` (lite edition, HMG-01 Plus) | `zrhp` only (gateway features `lite`, `zrhp`: hub-app `zrhp`, `ota`) | the hub app on the zigbee-rs ZRHP NCP of the CC2652P7 (`docs/lite-edition.md`); no EZSP, ZNP, MQTT, TLS or remote-radio code (CI checks the symbols) |
| `zrh-lite-znp` (lite edition, HMG-01 Plus) | `znp` only (gateway features `lite`, `znp`: hub-app `znp`, `ota`) | the hub app on Koenkk's Z-Stack 3.x.0 coordinator on the CC2652P7; no ZRHP (hub-ncp, zigbee-zrhp), EZSP, MQTT, TLS or remote-radio code (CI checks the symbols) |
| `zrh-zbbp` (lite edition with PSRAM support, Zigbee Bridge Pro) | `znp` only (gateway feature `lite-znp`, as `zrh-lite-znp`) | the same app built with PSRAM support on the board's pins (the PSRAM profile, Rust atomics without S32C1I) for Tasmota's Z-Stack 3.x.0 build on the CC2652P1F (`docs/zbbridge-pro.md`); the same symbol checks |
| `zrh-pr2` (SONOFF ZBBridge-PR2) | `tbr-hub`'s (`zrhp`, `remote-radio`) with `board-pr2` and the 8 MB images' features (`mqtt`, `advanced`, `ota-store`, `catalog-fetch`) | the Thread BR board's hub on the PR2's ESP32-S3: its UART pins (swapped; RTS/CTS on GPIO15/16, 2 Mbaud), two LEDs and buzzer; the 16 MB safeboot table; app version `zrh-pr2-<version>` (`firmware/hub/sdkconfig.pr2`) |
| `zrh-pr2-matter` (SONOFF ZBBridge-PR2, experimental) | `zrh-pr2`'s with `matter-bridge` | `zrh-pr2` with the Matter bridge (rs-matter, test certificates, `docs/matter-bridge.md`); IPv6 (`firmware/hub/sdkconfig.matter`); app version `zrh-pr2-matter-<version>`, release board id `sonoff-zbbridge-pr2-matter` (its own update channel); the only image with Matter (the release script checks every ELF) |
| `zrh-gw90` (lite edition on 16 MB, AVATTO GW90-TI) | `znp` only (gateway features `lite-znp`, `catalog-full`, `ota-store`) | `zrh-lite-znp`'s app with the full catalog's bank code and the Zigbee OTA image store, for the Z-Stack 3.x.0 coordinator on the CC2652P (`docs/avatto-gw90.md`); the same symbol checks |
| `zrh-teth` (lite edition on 16 MB with PSRAM support, LilyGO T-ETH-Lite ESP32; built in CI, not released) | `znp` only (gateway features `lite-znp`, `catalog-full`, `ota-store`, `examples`, `phy-rtl8201`) | `zrh-gw90`'s app built with PSRAM support (Rust atomics without S32C1I), for a Z-Stack 3.x.0 coordinator on an external CC2652 module, with the RTL8201 PHY (`docs/lilygo-t-eth.md`); its updater `zrh-safeboot` with `board-teth` |
| `zrh-tipoe` (lite edition, LilyGO T-Internet-POE; built in CI, not released) | `znp` only (gateway feature `lite-znp`, as `zrh-lite-znp`) | `zrh-lite-znp`'s app on the T-Internet-POE's profile (`docs/lilygo-t-eth.md`); its updater `zrh-safeboot` with `board-tipoe` |
| `zrh-gw03` (lite edition with EZSP, eWeLink ZB-GW03) | `ezsp` only (gateway feature `lite-ezsp` = `lite`, `ezsp-backend`, `gecko-stream`: hub-app `ezsp`, `ota`) | the hub app on an EmberZNet 6.7+ NCP on the EFR32MG21, whose signed firmware it streams through the Gecko bootloader (`docs/zb-gw03.md`); no ZRHP (hub-ncp, zigbee-zrhp), ZNP, MG24 tools (`ncp`, `files`), TI ROM loader, MQTT, TLS or remote-radio code (CI checks the symbols) |
| `zrh-s3-mg21` (Egony S3-MG21) | `ezsp` only (gateway features `ezsp-backend`, `gecko-stream`, `hubdata`, `safeboot`, `ota`, `health-extras`, `mqtt-lite`, `examples`: hub-app `ezsp`, `ota`) | the hub app with PSRAM on the board's ESP32-S3 (Rust atomics without S32C1I), on an EmberZNet NCP on the EFR32MG21 over UART1 with RTS/CTS, whose firmware it streams through the Gecko bootloader (`docs/egony-s3-mg21.md`); the S3's 4 MB safeboot table, its own updater; no ZRHP (hub-ncp, zigbee-zrhp), ZNP, MG24 tools, TI ROM loader, Ethernet, TLS or remote-radio code (CI checks the symbols) |
| `zrh-s3-mg21-usj` (Egony S3-MG21 on a V5LAN rev1.1S) | as `zrh-s3-mg21` | `zrh-s3-mg21` built from `firmware/s3mg21-usj` with ESP-IDF's console on the S3's USB-Serial-JTAG (the rev1.1S has no CH340C); its own updater (`tools/build-hub-firmware.sh --layout safeboot-s3mg21-usj`); the same symbol checks |
| `zrh-mp10` (SONOFF Dongle-MP10) | `znp` only (gateway features `znp`, `ti-bsl`, `eth-ch390`, `hubdata`, `safeboot`, `catalog-fetch`, `ota-store`, `mqtt`, `advanced`, `health-extras`, `report`, `api-mdns`, `examples`: hub-app `znp`, `ota-store`, `advanced`) | the hub app with PSRAM on the board's ESP32-S3 (Rust atomics without S32C1I), on the CC2674P10's Z-Stack ZNP coordinator over UART1, whose firmware it streams through the TI ROM bootloader (the CC13x4/CC26x4 map), with the CH390 SPI Ethernet (`firmware/ch390`) and Wi-Fi (`docs/sonoff-dongle-mp10.md`); the S3's 16 MB safeboot table, its own updater; no ZRHP (hub-ncp, zigbee-zrhp), EZSP, MG24 tools, `files` region or remote-radio code (CI checks the symbols) |

```sh
cargo test -p hub-app                                                       # ZRHP, OTA store, remote radio (defaults)
cargo test -p hub-app --no-default-features --features zrhp,remote-radio    # the 4 MB images' app
cargo test -p hub-app --no-default-features --features zrhp,ezsp,ota-store  # without the remote radio (SLZB-06)
cargo test -p hub-app --no-default-features --features zrhp,ota             # the lite edition's app (zrh-lite)
cargo build -p hub-app --no-default-features --features znp,ota             # zrh-lite-znp's app
cargo test -p hub-app --features ezsp                                       # + EZSP: one suite on both backends
cargo test -p hub-app --features ezsp,znp                                   # + ZNP: the suite on all three
cargo build -p hub-app --no-default-features                                # an app without a backend
hubctl --backend ezsp --sim --sim-devices serve                             # the app on the EZSP simulated NCP
hubctl --backend znp --serial /dev/ttyUSB0 serve                            # the app on a Z-Stack coordinator stick
```

## Making a release

**Making a release:** set the version in `firmware/hub/Cargo.toml` and
`CONFIG_APP_PROJECT_VER` (`firmware/hub/sdkconfig.defaults`), and the same
version in `firmware/donglem` (`zrh-donglem`: the hub images of one release
share its version), update `Cargo.lock` (`cargo update -p tbr-hub -p
zrh-donglem`), assemble the release's section of
[CHANGELOG.md](../CHANGELOG.md) from the changelog fragments
(`python3 tools/changelog.py build --version X.Y.Z`: it writes
`## X.Y.Z (date)` with the fragments' entries by category and deletes
`changelog.d/*.md`; `preview` prints it first), write the release's summary
(and Highlights, Upgrading, ...) above the categories by hand
([CONTRIBUTING.md](../CONTRIBUTING.md#changelog)), commit, then
`git tag hub-vX.Y.Z && git push origin hub-vX.Y.Z`.
`hub-release.yml` checks the versions (also the ones in the built apps) and
the changelog section, builds with pinned tools and attaches per layout the
full flash image (`…-merged.bin`, offset 0, padded to the flash size),
bootloader, partition table, blank `otadata` (8 MB), app, the same set
for the 8 MB **Developer edition** (`…-8mb-devtools[-opi]-…`, tbr-hub
feature `dev`: the web UI's developer tools always on; built once
`firmware/hub` has the feature, its own entry in the web flasher), plus the
`tbr-bridge` app; for the SONOFF Dongle Max (experimental) the app for
`ota_1` (`zrh-donglem-X.Y.Z-app.bin`, also the file for SONOFF's web
console; `zrh-donglem-X.Y.Z-devtools-app.bin` for its developer
edition) and the `otadata` sector that selects it
(`zrh-donglem-X.Y.Z-otadata-ota1.bin`, at 0x5D000); `release-manifest.json`
(signed; it names `release-manifest-full.json`, which describes every file)
and `SHA256SUMS`. The release notes are the changelog section, then the
esptool commands. Both flash sizes carry the MQTT bridge; the 8 MB images
also enable the advanced console and the Zigbee OTA image store
(`features` per board in the manifest; `tools/build-hub-firmware.sh`). A
suffix (`hub-v0.2.0-rc.1`) makes a pre-release. The repository variable
`HUB_RELEASE_DONGLEM=false` leaves the Dongle Max assets out. Nightly on
`main`, a pull request that touches the release tooling or carries the
label `release-dry-run` ([CI](ci.md)), or `gh workflow run
hub-release.yml --ref <branch>` (before tagging a commit the nightly has
not built), runs the same workflow as a dry run
(nothing published; `dist/` and the notes are the run's `hub-release`
artifact). The flasher picks the release up within six hours, or at once
when this repository has the secret `FLASHER_DISPATCH_TOKEN` (fine-grained
token, *Contents: read and write* on faronov/zigbee-rs). It lists the
Dongle Max without an install button (`"web_install": false`: ESP Web
Tools' erase would wipe SONOFF's firmware). **Tag only once the live
flasher knows it**: the `revision` in
<https://faronov.github.io/zigbee-rs/flasher/sensor/status.json> must
include faronov/zigbee-rs#15 (a master CI deploy, 10–20 min after the
merge); a tagged run with the Dongle Max checks that revision's
`flasher_site.py` and the live page and fails otherwise.

**No branch CI between the signature and the flasher's deploy.** Hubs offer
a release on their own page only once the flasher's list has it, and that
deploy waits for a GitHub runner like every other job: hub-v0.7.7 came 42
minutes late, behind branch CI. Before the `sign` job is approved, let the
running branch CI of both repositories finish or cancel it, and push nothing until
<https://faronov.github.io/zigbee-rs/flasher/releases.json> names the new
tag. This holds until a release has #506, whose page also asks GitHub.

## Screenshots

The screenshots in the README and in `docs/images/ui/` show the web UI on a
simulated hub. `tools/screenshots.py` regenerates them (the Linux daemon with `--radio sim`, demo names, fake network values; the
Firmware card and the setup page get an ESP32-S3 hub's answers from the
script, as the Linux daemon has neither).
