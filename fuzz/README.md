**English** | [Русский](README.ru.md)

# Fuzz targets

[cargo-fuzz](https://github.com/rust-fuzz/cargo-fuzz) (libFuzzer) targets of
the parsers that take input the hub does not control: frames from the NCP,
frames from devices, the WebSocket API, multicast DNS answers, uploaded
files, and its own flash. A workspace of its own (`exclude`d from the root
one), nightly only: the stable builds and the main CI never see it.

```sh
rustup toolchain install nightly-2026-11-01
cargo install cargo-fuzz --version 0.13.2 --locked
cd fuzz
cargo +nightly-2026-11-01 fuzz list
cargo +nightly-2026-11-01 fuzz run zcl_frame corpus/zcl_frame seeds/zcl_frame -- -max_total_time=300
cargo +nightly-2026-11-01 fuzz run ws_api corpus/ws_api -- -dict=dict/ws_api.dict -timeout=60
```

A crash leaves its input in `artifacts/<target>/`; run it again with
`cargo +nightly-2026-11-01 fuzz run <target> artifacts/<target>/crash-…`,
and keep it as a unit test of the crate that crashed. `corpus/`,
`artifacts/` and `target/` are not committed.

Where the input is untrusted:

| Target | What | Source of the input |
|---|---|---|
| `ash_frame` | ASH unstuffing, deframer, frame decode and re-encode (`hub-ezsp` `ash::codec`) | NCP (UART) |
| `ash_link` | ASH link state machine of the host on a virtual clock: raw bytes, well-formed frames of any control fields, timers, sends, resets | NCP |
| `ezsp_frame` | EZSP header, responses, callbacks and commands of every frame ID, per version 13–18 (any version byte); the session | NCP |
| `znp_frame` | MT deframer (SOF, length, FCS) and re-encode, SRSP/AREQ/request decoders, Z-Stack NV items | NCP |
| `zrhp_link` | `zigbee-zrhp` link of the hub (embedded host profile) against an NCP link: DATA payloads, raw bytes, frames of any header | NCP |
| `zrhp_messages` | ZRHP batches and every message through `hub-ncp`'s decoders (coordinator events, responses, backup records) | NCP |
| `zcl_frame` | ZCL header and re-encode, foundation commands, attribute values of every type, ZDO, Tuya, GP, topology tables | devices (over the air) |
| `zcl_engine` | The device engine (`hub-devices`) with interviewed devices on the example definitions: ZCL/ZDO frames, GP frames, joins, leaves, ticks | devices |
| `ota_file` | OTA file header and the streaming walker (chunked as the input says); the OTA server's client commands | uploads; devices |
| `backup_import` | Open Coordinator Backups into each backend's restore data and back through its checks; the import document; `hubctl import` readers (Z2M `database.db`, YAML names, zigpy, HA registry) | uploads, migration files |
| `zha_db` | `hubctl import zha`: a zigpy database (schema 12–17) with any SQLite value in every column | migration files |
| `store_journal` | The host store journal on arbitrary flash (sector headers, records, CRCs, torn tails, a ring that may extend): open, reads, records and values, compaction, reopen reads the same state; the Dongle-M LittleFS walk | flash |
| `zdef_bank` | Catalog banks (layout, signature, strings, blocks, definitions), the manifest, shards, the web tools bundle, single definitions as uploaded | uploads |
| `ws_api` | The WebSocket JSON API of a running hub on the simulated NCP with simulated devices (two plugs, a sensor), unauthenticated and authenticated sessions | network |
| `mdns` | Multicast DNS answers to the remote radio's resolver (`hub-host`) | network (LAN) |
| `hub_dns` | The hub's own DNS answers (`hub-core` `dns`): the setup access point's captive DNS and the hub's mDNS responder (`<host>.local`, `_http._tcp`, `_zigbee-rs-hub._tcp`), any datagram, answer buffer, source port and with or without the API's service; whole records only, the once-a-second multicast limit | setup access point (open), network (LAN) |
| `install_code` | Install codes as pasted or scanned (`hub-coord` `install_code`): hex, `<ieee>,<code>` pairs, the CSA, Aqara, Hue and Bosch QR texts, IEEE addresses and link keys; the CRC check and the AES-MMO hash of every code and of any message under 8 KiB | the user, a QR code (API, MQTT) |
| `device_record` | Device snapshots (JSON and compact records, the latter round-tripped), last values, reporting defaults, OTA settings, owner tag, watchdog memory, as read from the store at start | flash |

## Seeds

`seeds/<target>/` (committed, small) come from the crates' encoders, their
test vectors and the golden files; `examples/seeds.rs` writes them again:

```sh
cargo +nightly-2026-11-01 run --manifest-path fuzz/Cargo.toml --example seeds
```

The targets with structured input (`arbitrary`: `ash_link`, `zrhp_link`,
`zcl_engine`, `ota_file`, `zha_db`, `store_journal`, `ws_api`) have no
such seeds: their harnesses build valid state themselves (a connected link,
interviewed devices, CRCs that match). `seeds/store_journal/` holds inputs
the fuzzer found. `dict/` holds libFuzzer
dictionaries (API types and fields, backup keys).

## Builds

`cfg(fuzzing)` (set by cargo-fuzz) exposes a few entry points that are not
public otherwise (`hub_ezsp::coord::fuzz_restore_plan`,
`hub_znp::coord::fuzz_restore_plan`, `hub_host::mdns::fuzz_addresses`) and
gives every `hub_coord::thread` at least 1 MiB of stack (AddressSanitizer's
frames outgrow the firmware's stack sizes).

On macOS with only the Command Line Tools, libFuzzer's C++ build may not
find the standard headers; point it at the SDK's:

```sh
export CXXFLAGS="-isystem $(xcrun --show-sdk-path)/usr/include/c++/v1"
```

## CI

`.github/workflows/fuzz.yml`: on pull requests that touch a parser, the
targets that reach the changed code (`tools/ci-changes.py fuzz`: the crates
a target names and every crate those link; `docs/ci.md`) for 20 s each in
one job, a new push cancelling the run in progress; nightly (cron) and on
demand, every target for
10 minutes in a job of its own, with the corpus kept between runs. One
build cache: the nightly runs on main save it, pull requests restore it
and save none. A crash fails the job and uploads `artifacts/`; a
toolchain or tool install that fails only warns. The workflow is not a
required check.

A run that was skipped is not a clean one. Every job records each target
as `clean`, `crash` or `did not run` (with why: the toolchain or
cargo-fuzz install, the build, a cancelled run; `status.py record`), and
the *Fuzz status* job merges them (`status.py merge`) into the
`fuzz-status` artifact, its summary and a check of its own, *Fuzz
result*: success when every target ran clean, failure on a crash,
neutral when a target did not run. On a pull request the targets its
changes do not reach are `not selected`, not `did not run`; none reached
is `not needed` (the check is skipped). A hub release reports the last
nightly's status, its age, or that none is known
(`tools/release-gates.py`, in the release notes and the compatibility
passport).
