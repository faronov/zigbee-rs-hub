**English** | [Русский](iram-heap.ru.md)

# The ESP32's IRAM as a second heap

A classic ESP32 without PSRAM has 128 KiB of IRAM besides its DRAM. Code
takes about half of it; the rest is of no use to an ordinary heap, because
the CPU reads and writes IRAM only by aligned 32-bit words. An image with
the IRAM heap gives that rest to the hub's Rust data (devices, entities,
definitions, maps) and keeps the DRAM for what needs it: thread stacks,
DMA buffers, the network stack and text.

In this page **measured** means on hardware, with the board and the build
named; **estimated** and **planned** are said so.

## Which images have it

| Image | IRAM heap |
|---|---|
| `zrh-gw03` ([zb-gw03.md](zb-gw03.md)) | **yes**, the first one |
| `zrh-gw90`, `zrh-lite`, `zrh-lite-znp`, `zrh-slzb06` | no; possible ([Another image](#another-image)), each after a measurement of its own |
| Images with PSRAM (`zrh-donglem`, `zrh-zbbp`, `zrh-teth`, the ESP32-S3 ones) | no: their Rust data is in PSRAM |

## What it gives and costs

**Measured on `zrh-gw03`'s own configuration** (a classic ESP32 rev 1.0
development board without PSRAM and **without a radio**, over Wi-Fi, a
development build of this change against the build without it, December
2026; six device models, the 0 and 33 devices restored from flash):

| | Without, 0 devices | With, 0 devices | Without, 33 devices | With, 33 devices | With, 64 devices |
|---|---:|---:|---:|---:|---:|
| DRAM free at idle | 117.6 KB | 160.2 KB | 52.4 KB | **151.0 KB** | 117.8 KB |
| Least DRAM free (page and two clients) | 87.2 KB | 134.1 KB | 21.1 KB | **123.0 KB** | 88.4 KB |
| IRAM heap free, of 97.4 KB | – | 70.8 KB | – | 12.5 KB | 10.2 KB |
| `hub/system` | 56 ms | 69 ms | 60 ms | 72 ms | 69 ms |
| `entities/list` | 17 ms | 22 ms | 1.26 s | 1.64 s | 3.22 s |
| Snapshot for a new client | 28 ms | 40 ms | 2.20 s | 2.84 s | 5.65 s |

Each "with" figure here and below, idle or least, counts up to 8 KB of RTC
memory that ESP-IDF adds to the heap with one core and that takes no DMA
(7.8 KB of the 151.0 KB; under load it was used up). It is off now
([below](#how-it-works)). So about 35 KB more DRAM with no device and about
90 KB more with 33, for answers that take 1.2 to 1.4 times as long. Most of the slowdown is the
single core and the code moved to flash, not the emulated accesses. The
image's size does not change. A soak of 37 minutes with 64 devices and two
clients ended without a restart (least DRAM 46.4 KB).

**Measured with a live radio**, the same test on both sides: `zrh-lite`
built for the SONOFF Dongle Max with its PSRAM off (ZRHP at 460 800 Bd,
Wi-Fi, Home Assistant connected, page loads and an API client, the radio
reset twice, 13 minutes; the restored devices do not exist, so they turn
unavailable after 10 minutes):

| Devices | Without: idle | Least | Largest block | With: idle | Least | Largest block |
|---|---:|---:|---:|---:|---:|---:|
| 12, all of different models | 40.4 | **2.7** | 16.4 | 136.4 | **103.3** | 122.9 |
| 16, of six models | 46.8 | **7.8** | 34.8 | 139.2 | **110.6** | 127.0 |
| 16, all of different models | 27.5 | **out of memory after 1 min** | – | 133.1 | **103.6** | 127.0 |
| 24, all of different models | – | **restarts in a loop** | – | 107.8 | **78.2** | 90.1 |

Free DRAM in KB; the smallest largest block seen. The image without the
IRAM heap is `main` at 819b620e, the one with it this change on 0.7.4;
both had 0.7.4's application stack, 4 KiB more than now. In every run that
lasted, both radio resets were followed by the same reads of the unknown
states.

Ethernet's driver was started in this image without a cable: it took about
5 KB of DRAM (its DMA buffers can only come from there), and the hub went
on over Wi-Fi.

**Measured with `zrh-gw03` itself** (a build of this change without the RTC
memory; the development board without a radio, over Wi-Fi; the requests of
Home Assistant and of a browser, both from the first second):

| Devices, all of different models | Least DRAM free | Largest block |
|---|---:|---:|
| 12 | 120.7 KB | 127.0 KB |
| 24 | 103.4 KB | 114.7 KB |
| 24, 13 minutes with 37 page loads | 88.7 KB | 98.3 KB |
| 24, the released 0.7.4 | **out of memory at each of 4 starts** | – |

The atomics lost nothing in ten runs in either memory. The update from
0.7.4 and the way back kept devices, settings and token; an image reset
before it had confirmed itself was replaced by 0.7.4 from the release.

Not measured: Ethernet with traffic, an EmberZNet (EZSP) radio on one
core, joins and reports of real devices, a real loss of power.

## How it works

| Part | Where | What it does |
|---|---|---|
| Settings | `firmware/gateway/sdkconfig.iram-heap` | one core (ESP-IDF's byte emulation needs it; the second core's 32 KiB cache becomes heap), `CONFIG_ESP32_IRAM_AS_8BIT_ACCESSIBLE_MEMORY`, Wi-Fi's fast paths and the ring buffers in flash; ESP-IDF's RTC memory heap off (it would count as DRAM in every memory check, and a crash report would cut a stack there short; `check_lite_sdkconfig` in `tools/release-images.py` checks the generated file) |
| Placement | `crates/hub-core/src/iram_heap.rs`, `firmware/espapp/src/alloc.rs` | blocks of word-aligned types up to 8 KiB prefer IRAM; byte data (`String`, `Vec<u8>`: JSON, frames, I/O buffers) and larger blocks prefer DRAM |
| Atomics, `memcmp`, `memmove` | `firmware/components/iram_heap` | atomics that work in IRAM; the two functions by words (the ROM's go byte by byte) |
| Compiler flags | `.cargo/config.toml`: `-s32c1i,-fp` | see [What must not touch IRAM](#what-must-not-touch-iram) |
| Limits | `Resources::LITE_EZSP` | as before: the device limit ([below](#device-limit)), and every guard on the DRAM |

A byte, half-word or unaligned access in IRAM traps, and ESP-IDF carries it
out in the exception handler: about 200 cycles (1 µs at 240 MHz) instead of
one or two. It is slow, not wrong.

### When a heap is full

| Request | IRAM is full | DRAM is full, IRAM has room |
|---|---|---|
| Word-aligned Rust data | goes to DRAM, counted in `heap.iram.to_dram` | goes to IRAM as always |
| Rust byte data (`String`, `Vec<u8>`) | goes to DRAM as always | goes to IRAM: slower, but it does not fail |
| Thread stack, DMA buffer, C's `malloc` | goes to DRAM as always | **fails**, as without the IRAM heap: these ask for DRAM only and never get IRAM (two small C records can: [below](#c-code-and-iram)) |

So free IRAM does not help a hub that runs out of DRAM for a client's
connection. For that reason joining (`join_min_free`), the Wi-Fi fallback
(`wifi_fallback_min_free`), catalog work and every other low-memory check
look at the free DRAM alone.

### Seeing it

`hub/system` `heap.free`, `min_free` and `largest_block` are the DRAM's, as
on every image. `heap.iram` {`total`, `free`, `min_free`, `largest_block`,
`to_dram` {`count`, `bytes`}} is there only on an image with the IRAM heap.
`to_dram` counts, since boot, how often DRAM took a block that prefers IRAM,
new or resized; a block that grows there counts each time.
The web UI shows both under Settings › Hub (`Free heap`, `IRAM heap`), the
console's `info` and `mem` too; `atomics` checks the atomics in both.

## What must not touch IRAM

Some instructions do not trap cleanly in IRAM: ESP-IDF's handler takes them
for byte or half-word accesses and carries out something else. Data is
corrupted without a crash. The last one loses its value:

| Instruction | Where it comes from | Kept out by |
|---|---|---|
| S32C1I (compare and set) | atomics, `Mutex`, `Arc` | `-s32c1i`: atomics are calls to `firmware/components/iram_heap/atomics.c` |
| FPU loads and stores (`lsi`, `ssi`, …) | `f32` | `-fp`: `f32` arithmetic is libgcc's |
| `l32ai`, `s32ri` (32-bit with ordering), MAC16's loads | ordered atomic loads and stores; none in the image | the scan |
| A byte or half-word access through `a0` | no compiler emits it (`a0` is the return address) | the scan |

It is enforced, not agreed on:

1. **It does not compile** without the two flags: `alloc.rs` has a
   `compile_error!` for each.
2. **CI and the release scan the linked image**
   (`tools/check-iram-heap.py`, the `gw03` job and `hub-release.yml`). The
   scan decodes the code itself, from every function, call, branch and
   jump table; each computed jump is traced to its own table. Every byte of the image's code must then be an instruction it
   reached, a constant that code loads, or a rest in which none of these
   instructions can be read; anything else is an error. One of them in a
   Rust function fails the build. So does one in a C or assembly function
   that `tools/iram-heap-c.txt` does not list with a reason, another number
   of them than listed, a line of that list that no longer applies, Rust
   code that calls `pthread_once` (it compares and sets in its caller's
   memory), a caller of the ROM's `memcmp` or `memmove`, and an image
   without the component's functions.
3. **The scan is tested**: in Rust code built without the flags it must
   find each function's (a positive control in CI), and
   `tools/test_iram_heap.py` checks it on small pieces of machine code,
   together with `words.c` against the C library.
4. **The parts go together**: the same test fails when an image has the
   sdkconfig, the component, the flags or the CI scan without the others.

### C code and IRAM

The scan is about instructions. Which memory C code and the ROM's functions
work on, it cannot see; this part is an audit by hand of ESP-IDF 5.5.6's
sources and of the linked image. It is to be repeated for another ESP-IDF
and for a driver that is new in the image.

C's `malloc` never returns IRAM. An allocation that asks for
`MALLOC_CAP_INTERNAL` and nothing else can. The image has two, and gets
them from IRAM as long as there is room:

| Allocation | What it is | In IRAM |
|---|---|---|
| `rtc_isr_register` | the 20-byte record of an RTC interrupt's handler (brownout), read in the interrupt | words only: works, with the flash caches off too |
| `spi_flash_mmap` | the record of a mapping and its list of addresses | words only: works |

Otherwise C code meets IRAM through a pointer from Rust:

| Path | What it does with the caller's memory | In IRAM |
|---|---|---|
| Atomics in C | ten functions with 13 S32C1I (Wi-Fi's event loop, the Ethernet driver, ESP-IDF's own locks), each on its own object in DRAM (`tools/iram-heap-c.txt`) | never Rust's memory |
| Floats in C | two functions with FPU loads and stores (the RF PLL, the audio PLL), on their stacks; FreeRTOS saves the FPU's registers on the stack of the task that used them | never Rust's memory |
| `esp_flash_read` (journal, catalog, NVS) | for a buffer outside DRAM: reads into one of its own from the heap (DRAM, up to 16 KiB, smaller when less is free), then copies | works; fails with `ESP_ERR_NO_MEM` when DRAM has no block left for it |
| `esp_flash_write` (journal, updater, NVS) | for data outside DRAM: copies 32 bytes at a time to its stack before the caches go off | works, in more and smaller writes; needs no heap |
| Cache disabled (flash writes) | one core: no other task runs; interrupt handlers in IRAM touch their drivers' own memory | no Rust interrupt handler exists; the one Rust function that runs with the cache off (`lines.rs`) uses no heap, checked on this image by `tools/check-iram-fn.py` |
| NCP UART (`uart_write_bytes`, `uart_read_bytes`) | copies to and from the driver's ring buffers in the caller's task; its interrupt handler sees the rings only | works |
| lwIP sockets (`send`, `recv`, `sendto`) | copies into its own buffers in the caller's task | works |
| Ethernet and Wi-Fi DMA | their own descriptors and buffers (`MALLOC_CAP_DMA`), filled from lwIP's | never Rust's memory |
| `esp_http_server` | headers and bodies through the socket calls above; its own state is C's | works |
| mbedTLS hardware AES, SHA, MPI | on the classic ESP32 the CPU feeds their registers, no DMA; the image has no TLS, Wi-Fi's keys are C's | never Rust's memory |
| NVS | copies keys and values | works |
| littlefs, MQTT, TLS | not in `zrh-gw03` | an image that opts in with them needs this table checked again |
| Thread stacks | `pthread_create` asks for DRAM only | never IRAM |

"Works" is at the byte price: such buffers are byte data, so they are in
DRAM anyway unless it is full.

## Device limit

**Now:** `zrh-gw03` keeps its limit of 33 devices (`max_devices`), and
joining stops below 48 KiB of free DRAM (`join_min_free`), as before.
What changes is that the memory is there: a device costs about 3 KB when
many are of a few models, and 4 to 5.5 KB when each is another model
(measured, `zrh-lite` with ZRHP). Without the IRAM heap 24 devices of
different models already restarted that board in a loop; with it 33 ran (22
minutes, a test build), and 48 did not (it ran out of DRAM as soon as a
client connected). The limit is not raised to what the six-model test held
(64), because a home with 48 different models would not start.

**Planned, not built:** a limit that follows the free memory instead of a
count.

- **Restoring:** before each stored device the hub compares the free DRAM
  with what the device's model needs and a reserve for the clients.
  Measured, the load of a page, Home Assistant and an API client takes
  28 to 42 KB below the idle figure for a moment; so about 48 KiB. Below
  that it does not load the device. Its stored record stays, the web UI and
  the API say which devices are not loaded and why. A hub short of memory
  then starts with fewer devices instead of restarting in a loop.
- **Not "generic for now":** the Home Assistant integration deletes the
  entities that are missing from a device the hub lists, but keeps those of
  a device that is not listed; and a device with another definition would be
  configured again. So a restored device is loaded whole or not at all,
  until the integration knows a device whose definition is held back.
- **Pairing:** when the interview is done and the model's definition does
  not fit, the new device stays generic, with the reason. It has no
  entities in Home Assistant yet that could be lost.

## One core

The second core is off (`CONFIG_FREERTOS_UNICORE`): ESP-IDF allows the
byte emulation only so, and its cache becomes heap.

- **NCP UART:** its interrupt handler stays in IRAM and runs during flash
  writes. Measured at 460 800 Bd with ZRHP under Wi-Fi load: no overrun
  and no line error in four runs of 13 minutes. At
  115 200 Bd with EmberZNet (`zrh-gw03`'s radio) it is **not measured**;
  the FIFO then lasts four times as long.
- **Task watchdog:** the hub's thread may keep the core busy for seconds
  with a long list; the watchdog only warns there (5 s). Seen once in a
  test that ran the benchmark and a memory test at the same time, never in
  the soaks.
- **Atomics** mask the interrupts for a few instructions instead of using
  S32C1I.

## Another image

For a classic ESP32 image without PSRAM (`zrh-gw90`, `zrh-lite`,
`zrh-lite-znp`, `zrh-slzb06`):

1. `firmware/gateway/sdkconfig.iram-heap` in its sdkconfig list, in its
   `Cargo.toml` and in `boards/images/<image>.toml`, then `boardc`.
2. `../components/iram_heap` among its `extra_components`.
3. `-C target-feature=-s32c1i,-fp` in its `.cargo/config.toml`.
4. `tools/check-iram-heap.py` in its CI script and in the release.
5. A measurement on hardware with its own radio. Its limits
   (`hub_core::resources`) stay as they are until then.

Without step 2 or 3 the image does not link or compile; without step 4
`tools/test_iram_heap.py` fails. Check the table above for what the image
has and `zrh-gw03` has not (`files` on littlefs, MQTT, TLS).
