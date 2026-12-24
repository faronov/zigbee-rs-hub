**English** | [Русский](crash-reports.ru.md)

# Crash reports

When the hub crashes it restarts by itself (the S3 falls back to its safe
mode only after three crashes in a row). From API 1.7 (hub after 0.4.4) it
also keeps a **crash report** that says which firmware crashed, when, why
and where, with the log lines before the crash and, on the Thread Border
Router board's S3, the core dump. The web UI shows them
(Settings › Diagnostics › Crashes: Copy report, Download coredump), Home
Assistant raises a repair issue for each one nobody has seen yet, and the
API serves them (`hub/crash*`, device-support 14.6).

**Report a problem** next to Crashes opens GitHub's bug report form filled
in with the hub's version, board, radio firmware, connection, free heap,
uptime, reset reason and a summary of the crashes; the browser replaces IP
and MAC addresses, IEEE and NWK addresses, PAN IDs, the channel, keys,
tokens, Wi-Fi and host names with placeholders first and shows the text to
check. Attach the crash's report (Copy report) and the log there; a device
page's **Report device support** does the same for the device support form.
The 4 MB images (the lite edition, the 4 MB S3s) leave the buttons out for
flash; use the forms directly there.

## What a report holds

| Field | Where it comes from |
|---|---|
| `firmware` {`version`, `commit`, `elf_sha256`, `release`} | written by the crashed firmware's panic handler: `esp_app_desc_t` version and ELF SHA-256, the git commit it was built from (`-dirty`: with uncommitted changes) and whether the release workflow built it (its ELF is in the release). A report survives a reflash, so the firmware is the crashed one's, not the running one's (`running` says whether they are the same) |
| `boot_id`, `uptime_s`, `time` | the crashed boot: its `hub/system` `boot_id`, the uptime at the crash and the wall time (null until SNTP set the clock that boot) |
| `reset`, `kind`, `reason` | how the boot ended (below), the panic handler's kind (`abort`, `fault`, `interrupt watchdog`, `task watchdog`, `debug`) and ESP-IDF's reason: the exception, the abort text (`abort() was called at PC 0x… on core 0`) or the assert text |
| `panic` | the Rust panic's message with its thread (`thread 'zrhp-link' panicked at …`; the thread's FreeRTOS task name, at most 15 characters). The panic hook needs no heap: a panic of an empty internal heap is recorded whole (before, std's default hook, which the hook called, failed to create its lock there and panicked again: the backtrace was that second panic's) |
| `task`, `core`, `registers` | the crashed FreeRTOS task, PC, A0 (the caller), SP, EXCCAUSE, EXCVADDR |
| `backtrace` | the panic handler's stack walk, as ESP-IDF's panic output prints it (up to 32 PCs: a Rust panic's abort takes about 12 before the code that panicked; 16 in builds before 0.5.0; `backtrace_corrupted` when it stopped at an invalid frame) |
| `alloc_failures` | failed heap allocations of the crashed boot: count, the last one's size, capabilities and time |
| `log` | the crashed boot's last log lines (a 2 KiB ring in RTC memory that a reset keeps; at most 2.5 KiB of them are kept, the newest; warnings and errors only in an image built with tbr-hub's `log-warn`, which compiles Info lines out), only in the reply for one report (`hub/crash` `record`) |
| `coredump` | the core dump this crash wrote (S3): the size of its ELF and the image's checksum (its last word: the CRC32, or the last word of the SHA-256) |

The hub keeps the last three reports in its host store, hub-scoped (kept
whatever the network): each as the JSON `hub/crash` serves
(`crash/r/<id>`), its log lines (`crash/l/<id>`) and, once seen, a marker
(`crash/s/<id>`). Replies are written as text around the stored JSON (no
JSON tree in memory; a reply that does not fit the free heap is
`no_space`, not an abort), and `hub/system` counts the reports without
decoding them. Only a record this version wrote is served: a record of a
development build of this feature (another format under the same key) or
a damaged one is skipped and removed when the application starts; its ID
stays given out. IDs only grow, so a client never mistakes a later crash for
one it has seen. A report stays until someone clears it
(`hub/crash/clear`, the web UI's Clear); `hub/crash/ack` (Home Assistant's
repair issue, the web UI's Seen) marks it seen.

The panic handler's record stays in RTC memory until the application has
stored it. If a new firmware crashes during its trial and the updater puts
the last good release back, that release reports the crash (`firmware`
names the image that crashed), although its own reset was a software one;
so does a hub that crashed several times before its application started
(the last crash only, without the log and the failed allocations if other
boots came in between). A power cut loses the record. Such a late report
does not count as a crash of the running firmware (`hub/system` `crash`,
the crash streak).

The clients write the Markdown report a user pastes into an issue
(firmware, time, reason, backtrace, the log and the commands that decode
it): the web UI (Copy report) and Home Assistant, from the same fields.

## Which resets are crashes

`hub/system` `crash.reset` says how the current boot's reset came about:

| `reset` | Meaning | Crash |
|---|---|---|
| `panic` | an exception, `abort()`, a failed assert, a Rust panic | yes |
| `interrupt_watchdog`, `task_watchdog`, `watchdog` | a watchdog, and the panic handler ran | yes |
| `external` | the EN/reset line, JTAG, USB, or a watchdog reset the panic handler never saw (a debugger or flash tool resets through the watchdogs) | no |
| `brownout` | the supply voltage dropped: check the power supply | no |
| `software`, `power_on`, `deep_sleep`, `other` | as named | no |

Only crashes count toward the S3's crash streak (three in a row boot the
safe mode) and the Dongle Max's ZRHP crash guard. Before, a watchdog reset
from a JTAG flash counted too.

## Core dump

The S3 images with a `coredump` partition (the 8 MB layout) write an ELF
core dump to it at every panic (the crashed task first, three more; ESP-IDF keeps it until the next
panic). `hub/crash/coredump` reads it in pieces (base64, at most 8 KiB),
and it belongs to the report of the crash that wrote it: every boot notes
the dump's identity (the length of its ELF and the image's checksum) in
RTC memory, and a dump that changed since the boot before was written by
that boot's crash. `hub/crash` marks a dump no kept report claims (`mismatch`: an older
crash's, or its report was cleared). Clearing the report that owns it, or
all reports, erases the dump. The classic ESP32 gateways (Dongle Max,
SLZB-06 and the lite edition's boards), the ZBBridge-PR2 and the 4 MB S3
(the safeboot layout, docs/safeboot.md: the partition gave its room to
the updater) have no `coredump` partition in their tables, and their
images no core dump writer (the 4 MB S3 images are built with
`firmware/hub/sdkconfig.4mb`, the PR2's with `firmware/hub/sdkconfig.pr2`): their reports have the panic
handler's backtrace and the log before the crash, `hub/crash` says
`coredump_kept: false` and `hub/crash/coredump` answers `not_found`.

## On Linux

The Linux daemon (`docs/linux.md`) keeps the same reports for a Rust
panic: its panic hook writes the message, the thread (`task`), the build
(`firmware`: version, the commit of a CI build, the binary's SHA-256,
`release` false), `boot_id`, `uptime_s`, `time` and the last 40 log lines
to `crash.json` in the data directory, and the next start keeps it as
above (`reset` `panic`, `kind` `abort`) and then removes the file. The
message and the lines leave out the API token and anything token-like (a
`token`, `password`, `secret` or `key` value, hex strings of 24 digits
or more): a report goes on to bug reports. No registers, backtrace or core
dump (`hub/crash/coredump`: `not_found`), and a process killed by a
signal or the OOM killer leaves no report (its service manager's log
has it).

## Decoding a report

Every hub release has `zigbee-rs-hub-<version>-elf.tar.zst`: the ELF of
each image, and `ELF-SHA256SUMS`. The report's ELF SHA-256 names the file:

```
zstd -dc zigbee-rs-hub-0.5.0-elf.tar.zst | tar -x
grep <elf_sha256> ELF-SHA256SUMS            # the ELF of the crashed image
xtensa-esp32s3-elf-addr2line -pfiaC -e tbr-hub-0.5.0-4mb-opi.elf <PCs of the report>
espcoredump.py info_corefile -c dump.elf tbr-hub-0.5.0-8mb-opi.elf
```

(`xtensa-esp32-elf-addr2line` for the classic ESP32's `zrh-*` images; the
tools come with ESP-IDF, `esp-coredump` from pip.) The report already
contains the `addr2line` line with its PCs, and names the release's
archive only for a release build (`firmware.release`: the hub release
workflow builds with `ZRH_RELEASE=1`). A development build's ELF is the
one of that build (`target*/xtensa-*-espidf/release/`): the report's
commit (`-dirty` for a modified tree) and ELF SHA-256 say which.

**Silent assertions.** Every image builds ESP-IDF's `assert()` without its
message (`CONFIG_COMPILER_OPTIMIZATION_ASSERTIONS_SILENT`). A failed assert
is then a bare `abort()`: the report names the abort's caller (the PC in
`abort() was called at PC 0x…`) and puts it first in the `addr2line`
line, which gives the assert's file and line; only the asserted expression
is missing. The messages cost too much: in the S3 4 MB octal image 48 KiB
of flash and 4.8 KiB of internal RAM (2.6 KiB IRAM and 2.3 KiB DRAM: the
messages of code that runs with the cache off), measured with
`CONFIG_COMPILER_OPTIMIZATION_ASSERTIONS_ENABLE`; on the classic ESP32
gateways about 5 KB of their scarcer internal RAM.

**No panic locations in the constrained images.** `zrh-lite`,
`zrh-lite-znp`, `zrh-zbbp`, `zrh-gw90`, `zrh-gw03`, `zrh-s3-mg21` and every
`tbr-hub` image (4 MB, 8 MB, `zrh-pr2`) are built with
`-Zlocation-detail=none` (their `firmware/*/.cargo/config.toml`): the image
keeps no source file names and line numbers for Rust panics, about 52 to
63 KB of flash. A report's `panic` then reads
`thread 'hub-app' panicked at <redacted>:0:0:` and the message. The
message, the `backtrace` and the release's ELF still locate the panic:
`addr2line` on the backtrace's PCs (after the dozen frames of the panic
machinery) names the function, file and line from the ELF's debug
information, as above. `zrh-donglem`, `zrh-slzb06` and `zrh-s31hub` keep
the locations.

**Derived Debug shallow in `zrh-gw03`.** `zrh-gw03` is also built with
`-Zfmt-debug=shallow` (`firmware/gw03/.cargo/config.toml`, about 15 KB):
a value whose `Debug` is derived prints its type's or variant's name
without its fields. A panic's message (`called Result::unwrap() on an Err
value: Io`), a log line or an error message then names the error's kind,
not its details; the backtrace and the ELF locate it as above. The values
the hub stores or sends as data print the same in every image.

**ESP-IDF errors as hex in the 4 MB images.** The 4 MB images (`zrh-lite`,
`zrh-lite-znp`, `zrh-zbbp`, `zrh-gw03`, `zrh-s3-mg21` and the 4 MB
`tbr-hub` images) are built without ESP-IDF's table of error names
(`CONFIG_ESP_ERR_TO_NAME_LOOKUP=n`, about 7 KB). Every image wraps
`esp_err_to_name` (`firmware/espapp/src/errname.rs`): a code ESP-IDF has
no name for is shown as hex, in ESP-IDF's log lines and in the hub's error
texts alike, for example `0x105` for `ESP_ERR_NOT_FOUND`, `-0x1` for
`ESP_FAIL` and `0x3001` for `ESP_ERR_WIFI_NOT_INIT`. ESP-IDF's `esp_err.h`
and its components' headers (`ESP_ERR_WIFI_BASE` 0x3000, …) name the code.

## Thread names

Rust threads are FreeRTOS tasks named after their `std::thread::Builder`
name (`hub_coord::thread::spawn`; 15 characters at most): `zrhp-link`,
`zrhp-rx`, `hub-app`, `hub-mqtt`, `ezsp-worker`, … instead of `pthread`
for all of them, in the report's `task`, the core dump and `hub cpu`.

## Log times

`hub/logs` and the kept log stamp a line with the local time only once SNTP
has set the clock in this boot and the hub's time zone is applied; before,
with the uptime (`+12.345`). Until 0.4.4 the lines between a restart and the
application's start had the UTC time with the local format (two hours
early in Eastern Europe), and the lines before SNTP the clock kept over the
restart, minutes off after a long reset (a flash through JTAG).

## The Wi-Fi driver's timer assert

A hub on Wi-Fi restarted once (ESP-IDF v5.5.6, ESP32-S3, after 23 h up)
with `assert failed` in the `wifi` task: ESP-IDF's `ets_timer_arm`
(`timer_initialized`), called by the closed Wi-Fi driver
(`timer_arm_wrapper` ← `sta_recv_mgmt` ← `ppTask`) while it handled a
management frame from the access point, for a timer that was not set up.
No ESP-IDF release names a fix for it (v5.5.7 has Wi-Fi driver fixes, none
for this assert).

Every image and its updater (`zrh-safeboot`) now link a guard
(`firmware/components/wifi_timer_guard`):
the driver's calls to `ets_timer_arm` and `ets_timer_arm_us` go through
it (the linker's `--wrap`; each image job checks the ELF with
`tools/check-wifi-timer-guard.py`). A timer that is set up is armed as
before; one that is not is left unarmed instead of the assert: its
callback is not known (ESP-IDF keeps it in the `esp_timer` the set-up
creates), so it cannot be set up there. The log says
`Wi-Fi driver armed a timer not set up (...): not armed (N since boot)`
for the 1st, 2nd, 4th, 8th, … and `hub/system` `wifi.timer_skips` counts
them since boot (absent while there are none). The driver goes on
without that timer (which one, the closed driver does not say), and it
may be the one that notices a lost access point: when the count grows
while the station is connected, the network thread disconnects and
connects it again (`wifi: the driver armed a timer not set up (N since
boot): reconnecting`), as the restart did, instead of leaving the hub
"connected" without a link. Please report a hub whose `timer_skips`
grows, with its log.

## Cost

The kept log takes 2 KiB of RTC slow memory (of 8 KiB; 4.9 KiB used in the
S3 image, 2.8 KiB in the Dongle Max's), the panic record 420 B; internal
RAM about 0.1 KiB (the previous boot's record is on the heap). The images
grew by about 17 KiB of flash (S3 4 MB octal: 2 837 504 → 2 854 496 B; the
Dongle Max and the SLZB-06 about 9.5 KiB): the reports and their API (written as text, no
JSON tree), the core dump reader, the thread names. The clients write the
Markdown report: in the web UI's diagnostics module about 1 KiB of it.

## Home Assistant

The integration (0.10.0) raises one repair issue per unseen report
("zigbee-rs hub crashed"), with the report (without its log; the saved
report and the GitHub issue have it). Its fix flow saves the report
and the core dump to `/config/zigbee_rs_hub/crash/` (with a download link
for administrators), opens a prefilled GitHub issue on request (Home
Assistant sends nothing itself) and marks the report seen. The service
`zigbee_rs_hub.save_crash_report` saves a report too.
