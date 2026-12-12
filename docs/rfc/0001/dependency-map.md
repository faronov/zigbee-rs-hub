**English** | [Русский](dependency-map.ru.md)

# RFC 0001, Appendix A: board-parameter dependency map

Citations are to `faronov/zigbee-rs-hub` at `99fde27db0c7d1afd0376ecba0a6d27f9c5ea563` unless prefixed:
- `zigbee-rs:` means `faronov/zigbee-rs` at `1700f4dc6ccc07bf893bab49594bd732c7a2f0b7`.
- `zrs-defs:` means `faronov/zigbee-rs-definitions` at `c8650976211c4cd08234d9be0523f6568ad2c65a`.

This map is a snapshot of the baseline. Since then the registry (`boards/`,
`tools/boardc`) has replaced several of these copies; the RFC's
[implementation status](../0001-declarative-board-definitions.md#implementation-status-2026-12-12)
lists what has landed.

Every row below is **Implemented** (it describes the code at the baseline) unless the row's last column says otherwise. "Copies" counts the independent places where the same fact is written by hand. A place that derives the fact from another is not counted.

## A.1 Hardware facts

| Parameter | Origin (source of truth today) | Consumers | Hand-written copies |
|---|---|---|---|
| Host chip pin capabilities (output/input-only, pulls, strapping, flash pins, UART0) | `crates/hub-core/src/profile.rs:78-150` (`HostChip` match arms) | `BoardProfile::check` (`profile.rs:1089-1142`), `straps` (`:1148`), `is_reserved` (`:1075-1084`) | 1 (Rust only; Python tooling cannot read it) |
| ESP32 RMII data pins | `profile.rs` `RMII_DATA_PINS` | `check`; `firmware/gateway/src/eth.rs:37,48-49` and `firmware/safeboot/src/board/lite.rs:24,85` (typed `Gpio19..Gpio27`, required by esp-idf-hal) | 3 (two typed forms; a chip fact, so acceptable) |
| D0WDR2-V3 in-package PSRAM CS = GPIO16 | `profile.rs` `D0WDR2_V3_PSRAM_CS`, `PKG_ESP32_D0WDR2_V3` | `psram_cs_line` (`:1065`), `firmware/gateway/src/lines.rs:12-17,34-41` (flash-bus-idle drive) | 1 |
| Thread BR S3 pins (UART 18/17, EN 7, BOOT 8, PTA, reserved links, W5500) | `crates/hub-core/src/board.rs:13-64` | `THREAD_BR` (`profile.rs:519-561`); **directly** `firmware/bridge/src/lib.rs:15-20`, `uart.rs:35-45`, `h2.rs:1-30`, `reserved.rs` | 1 in hub; NCP side again in `zigbee-rs:boards/esp-thread-br-h2/src/lib.rs:10-24` |
| ZBBridge-PR2 S3 pins (UART 17/18, RTS 15, CTS 16, EN 7, BOOT 8, LEDs 5/6, buzzer 14, I2C 2/3) | `board.rs:104-145` (`pr2`) | `ZBBRIDGE_PR2` (`profile.rs:841-886`); **directly** `firmware/bridge/src/uart.rs:41-45`, `firmware/hub/src/buzzer.rs:42` (`pr2::BUZZER`) | 1 in hub; NCP side (H2 GPIO11/12) in `zigbee-rs:boards/esp-thread-br-h2/src/lib.rs:26-41` and `zigbee-rs:tools/ncp-release/boards.json:33-45` (prose) |
| Setup/link button of the S3 boards | `firmware/hub/src/net.rs:64-66` (`const BUTTON = 0`) | The hub's setup page and link button | 2: the PR2 profile has `button: GPIO0` and the Thread BR profile has none. The hub never reads either |
| Other boards' pins (Dongle-M, SLZB-06, HMG-01 Plus, ZBBridge-P, GW90-TI) | `profile.rs:564-838` (struct literals with inline numbers and comments) | `firmware/gateway` (`lib.rs:164-215`, `lines.rs`, `uart.rs`, `eth.rs`, `led.rs`), `firmware/safeboot/src/board/{lite,zbbp}.rs` | 1, plus prose in `docs/*.md`. The Dongle-M MG24 side is in `zigbee-rs:boards/sonoff-dongle-m/src/lib.rs:11-20` |
| NCP UART rates (921 600 + flow / 460 800 / 2 Mbaud boost) | `profile.rs` `NcpUart` per board; `board.rs:54-57,136-144` | `firmware/hub/src/board.rs:89-97`, gateway UART | 2 across repos: `zigbee-rs:products/esp32-zigbee-ncp/src/transport.rs:46-59` (NCP defaults), plus prose in `boards.json` |
| Flow-control wiring per NCP image | hub: `profile.rs` `rts/cts`; zigbee-rs: Cargo features `rtscts-reserved-lines`, `zbbridge-pr2` (`zigbee-rs:products/esp32-zigbee-ncp/Cargo.toml:87-105`) | `hub-app/src/espncp.rs:68-97` (`Target.boards` names compiled into NCP images) | 3 |
| Flash size | `profile.rs` `Memory.flash` | sdkconfig `CONFIG_ESPTOOLPY_FLASHSIZE_*`: `firmware/bridge/sdkconfig.defaults:2`, `donglem:9`, `gw90:12`, `hub/sdkconfig.pr2:11`, `lite:8`, `slzb06:8`, `safeboot:7`. Also `tools/release-images.py` `*_HEADER` (`:253,298,321`) and `LAYOUTS[].flash_size` (`:103,120,145`), the `ci.yml` `FLASH_SIZE=` arguments (`:741,1243`), and the safeboot `Rules.flash_size` codes (`firmware/safeboot/src/board/s3.rs:73-79`, `lite.rs:74-80`) | ≥ 6 |
| Flash mode/frequency | sdkconfig files; `release-images.py:253,298,321` | image header checks (`release-images.py:795-830`) | 2 |
| PSRAM presence/mode/size | `profile.rs` `Memory.psram` | sdkconfig `CONFIG_SPIRAM*` (`firmware/gateway/sdkconfig.defaults:34`, `sdkconfig.no-psram:5`, `firmware/hub/sdkconfig.defaults:43-44`, `sdkconfig.octal:7-8`, `firmware/safeboot/sdkconfig.defaults:19`); `release-images.py` `PSRAM_VARIANTS` (`:172-179`) and the build marker (`:612`); safeboot eFuse check (`s3.rs:37-46,80-85`); `firmware/hub/src/resources.rs:58-76` | ≥ 4 |
| External PSRAM pins (ZBBridge-P CS18/CLK5) | `profile.rs` `ZBBRIDGE_PRO.memory.psram_pins` | `firmware/zbbp/sdkconfig.defaults:17-18`, cross-checked by the test `profile.rs:1292-1300`; safeboot `board/zbbp.rs` (deselect) | 2 (tested) |
| Unusable PSRAM (GW90-TI) | `profile.rs:779-838` (`psram: 0`, doc comment) | `firmware/gw90/sdkconfig.defaults:2-7` + `gateway/sdkconfig.no-psram`; `lines.rs` GPIO16 guard | 2 (prose + config) |

## A.2 Partition layouts

| Parameter | Origin | Consumers | Copies |
|---|---|---|---|
| 4 MB / 8 MB S3 safeboot tables | `firmware/hub/partitions-4mb.csv`, `partitions-8mb.csv` | `tools/make-partition-table.sh`, `release-images.py` `LAYOUTS[].csv/max_app` (`:105-107,122-124`); `hub_core::layout` constants `SAFEBOOT_4MB`… (`layout.rs:40-58`) checked at boot (`layout.rs:386-436`) | 3 (CSV, Rust constants, `max_app`) |
| 16 MB safeboot table | `firmware/hub/partitions-16mb.csv` **and** `firmware/gw90/partitions.csv` (identical partition rows, verified with `diff` on the non-comment lines; the comment headers differ) | `layout.rs:334-349` (`safeboot16`), `release-images.py` `PR2_CSV`/`GW90_CSV`, `ci.yml` `MAX_APP_BYTES=6291456` (`:1243`) | 4 |
| Lite 4 MB table | `firmware/lite/partitions-safeboot.csv` (+ 0.5.0's `partitions.csv`) | `layout.rs:304-332` (`lite`), `release-images.py` `LITE_CSV` (`:250`) | 3 |
| Dongle-M stock / SLZB-06 tables | `firmware/donglem/partitions.csv`, `firmware/slzb06/partitions.csv` | `layout.rs:225-300` (`dongle_files`), `release-images.py` `DONGLE` (`:213-246`), `ci.yml:741-744` | 2–3 |
| Layout identity | two enums: `profile::FlashLayout` (`profile.rs:431-458`) and `layout::Layout` (`layout.rs:77-88`). Strings `safeboot-4mb`, `safeboot-8mb`, `safeboot-16mb`, `safeboot-lite-4mb`, `sonoff-dongle-m-stock` appear in `release-images.py` (`:104,121,222,322,1006,1181,1337`) | manifest `layout`, passport, web flasher (`zigbee-rs:tools/flasher_site.py:103`) | 3 namespaces |

## A.3 Identities

| Identity | Example | Defined | Consumed | Notes |
|---|---|---|---|---|
| Hardware id (`BoardProfile::id`) | `avatto-gw90`, `thread-br`, `dongle-m` | `profile.rs` constants | Host name and setup SSID `zrh-<id>-xxxx` (`crates/hub-core/src/dns.rs:148-156`, `firmware/espapp/src/names.rs:73-77`, `setup.rs:156-160`; `firmware/hub/src/net.rs:198,217`; `firmware/gateway/src/net.rs:257,301`). Override revalidation `by_id` (`firmware/gateway/src/console.rs:302`) | **User-visible**: renaming it changes the mDNS name and the AP SSID |
| Release board id (update channel key) | `thread-br-s3-hub-8mb-opi`, `sonoff-zbbridge-pr2-matter`, `hmg01-plus-znp` | `release-images.py` tables | Hub: `firmware/hub/src/resources.rs:58-76`, `firmware/gateway/src/safeboot.rs:32-38`, `firmware/gateway/src/update.rs:27-30`. Updater: `firmware/safeboot/src/board/s3.rs:52-64`, `lite.rs:43-45,65-68`. Signed statements: `crates/hub-update/src/statement.rs:55-81`. Also the passport, release notes (`tools/release-notes.py:75-79`), `ci.yml:1252-1258` and Home Assistant (per `release-images.py:337-338` prose) | ≥ 7 hand-written mappings. The same string as the hardware id for 4 boards (`hmg01-plus`, `zbbridge-pro`, `avatto-gw90`, `sonoff-zbbridge-pr2`). It differs for `thread-br` and `dongle-m`; `slzb-06` has no release asset |
| Firmware name / app family | `tbr-hub`, `zrh-pr2`, `zrh-gw90` | `CONFIG_APP_PROJECT_VER` in 9 sdkconfig files (with the version number) | `firmware/hub/src/board.rs:37-43`, safeboot `Rules.image` (`s3.rs:73,85`; `lite.rs:76,78`), `release-images.py`, gateway `update.rs` family | |
| Release channel | `stable`, `prerelease`, `dev` | `release-images.py:503` `channel()` | manifest | Independent of the board. "Matter channel" is a *board id*, not a channel |
| NCP release board | `thread-br-h2-ncp`, `sonoff-zbbridge-pr2-h2-ncp` | `zigbee-rs:tools/ncp-release/boards.json:22-45` | `crates/hub-app/src/espncp.rs:71,94` | Cross-repo, hand-copied |
| NCP image ids (Gecko/TI) | `sonoff-dongle-m-mg24-ncp`, `cc2652p7-rf-bm-2652p4i-ncp` | zigbee-rs NCP releases | `firmware/gateway/src/ncp.rs:455`, `firmware/gateway/src/tiflash.rs:185` (**one list for every TI board**) | The radio's flash size is checked at runtime (`crates/hub-core/src/tibsl/mod.rs:262-290`) |
| NCP `SYS_GET_INFO.board` | `esp-thread-br-zigbee-gw`, `sonoff-zbbridge-pr2` | zigbee-rs NCP build | `espncp.rs:68,95` | |
| Build marker | `tbr-hub-build:features=…;psram=…;coredump=…` | firmware/hub build | `release-images.py:612-656`, `firmware/hub/src/resources.rs` | |

## A.4 Policy

| Parameter | Origin | Consumers | Copies |
|---|---|---|---|
| Resource profile values | `crates/hub-core/src/resources.rs:128-300` (measured; `docs/no-psram.md`, `docs/lite-edition.md`) | `firmware/espapp/src/resources.rs:12-21` (selected by Cargo features `lite`/`lite-znp` and the PSRAM detected at boot); `tools/check-gateway-stacks.sh:60-80` **parses the Rust source with regular expressions** (`:60-110`: formatting-dependent, three profile names) | 1 value set + a regex reader |
| Resource profile per image | implicit: crate features plus runtime detection | stack gates per CI job (`check-gateway-stacks.sh … psram|no-psram|lite`) | per CI job |
| Edition features | per crate `[features]` (`firmware/hub/Cargo.toml:56-163`, `firmware/gateway/Cargo.toml:48-142`) | `build-hub-firmware.sh:92-137` feature lists; `release-images.py` `features` lists; build marker | 3 |
| Board selection | Cargo features `board-pr2` (`firmware/hub/Cargo.toml:134`, bridge, safeboot), `board-gw90`, `board-zbbp` (safeboot), `proxy-dongle-m` (lite), or a thin crate per board (`firmware/{donglem,slzb06,lite,lite-znp,gw90,zbbp}`) | `firmware/hub/src/board.rs:29-86`, `firmware/safeboot/src/board/mod.rs:23-45` (with `compile_error!` matrices) | per crate |
| Web flasher behaviour | `release-images.py` per-board `web_install`, `usb_erase`, `connect`, install steps | `zigbee-rs:tools/flasher_site.py` (special Dongle Max flow `:103,:324`; `HOST_INSTALL_PARTS` `:108`) | 2 repos |
| Hardware status / evidence | `release-images.py` `*_HARDWARE_STATUS`; `tools/passport-evidence.json`; `profile.rs` `untested` | passport, docs, firmware log warning (`firmware/gateway/src/lib.rs:220-221`) | 3 |

## A.5 Cost of adding a board today

| Change | Files changed |
|---|---|
| `cb6d5425` AVATTO GW90-TI (#197) | 47 (tools 10, docs 9, `firmware/gateway/src` 7, `firmware/gw90` 7, safeboot 4, hub-core 2, workflows 2, …) |
| `ace8b318` ZBBridge-PR2 (#202) | 50 (tools 10, `firmware/hub/src` 9, docs 6, `firmware/bridge/src` 5, hub-core 3, hub-app 3, …) |
| `e2b49b9c` zrh-pr2-matter edition/channel (#216) | 23 (tools 7, docs 5, workflows 2, …) |

These counts come from `git show --stat`. Docs and new driver code are a legitimate part of each change. The tool, workflow and selection edits are the duplication this RFC targets.
