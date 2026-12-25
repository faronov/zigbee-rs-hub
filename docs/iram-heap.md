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
| `zrh-lite`, `zrh-lite-znp` ([lite-edition.md](lite-edition.md)) | **yes**; `zrh-tipoe` too, which is `zrh-lite-znp` on another board (not released) |
| `zrh-gw90` ([avatto-gw90.md](avatto-gw90.md)) | **yes** |
| `zrh-slzb06` | **yes**; not released, no unit has run it ([no-psram.md](no-psram.md)) |
| Images with PSRAM (`zrh-donglem`, `zrh-zbbp`, `zrh-teth`, the ESP32-S3 ones) | no: their Rust data is in PSRAM |

## What it gives and costs

Least free DRAM with two clients from the first second and page loads, both
sides measured the same way on the code of 0.7.5 (December 2026). KB are
1000 bytes.

**`zrh-gw03`'s image on a development board without a radio** (classic
ESP32 rev 1.0, Wi-Fi, 2 minutes each; the devices restored from flash):

| Devices | 0.7.5 | With the IRAM heap |
|---|---:|---:|
| 16, all of different models | 35.6 | **114.0** |
| 20, all different | 22.7 | **118.2** |
| 24, all different | 14.0; 4.3 after 12 min | **112.8**; 94.8 after 13 min |
| 26, all different | 1.9, one restart | **103.4** |
| 28, all different | does not start | **89.6** |
| 33, all different | does not start | **58.7** |
| 33, of six models | 32.9 | **123.8** |

**With a live radio:** the same image built for the SONOFF Dongle Max with
its PSRAM off (EmberZNet 9.1 at 115 200 Bd, Wi-Fi, 3 minutes each; the
restored devices do not exist, so the hub looks for them on the air). A
Home Assistant connected as a third client about a minute after each start
and took the last of the three HTTP sockets, on both sides alike: most page
loads of these runs were refused:

| Devices | 0.7.5 | With the IRAM heap |
|---|---:|---:|
| 16, all of different models | 21.3 | **116.8** |
| 20, all different | 2.7 | **103.6** |
| 24, all different | too little to answer `hub/system` | **97.2** |
| 33, all different | not tried | **44.8** |
| 33, of six models | 7.7 | **105.2** |

**The price** is one core and slower answers: with that radio 1.05 to 1.2
times as long (16 devices: `hub/system` 60 → 69 ms, `devices/list` 212 →
225 ms, `entities/list` 0.91 → 1.07 s); without a radio, on 0.7.4, it was
1.2 to 1.4 times. The image does not grow.

**`zrh-lite`** on the development board (Wi-Fi, two clients and page loads,
a simulated ZRHP radio whose devices report twice a second, 83 seconds,
four runs each):

| Devices | 0.7.5 | With the IRAM heap |
|---|---:|---:|
| 24, of six models | 5.4 to 7.7; in one run the API client lost its connection | **101.8** to 103.4 |
| 24, all of different models | does not start | **78.1** to 83.4 |

**`zrh-lite-znp`** on the same board, with a live CC2652P (Z-Stack 3.x.0),
connected over TCP instead of the board's UART, and page loads; the
restored devices do not exist, so the hub looks for them on the air:

| Devices | 0.7.5 | With the IRAM heap |
|---|---:|---:|
| 33, of six models | 20.2 to 24.2 | **116.3** to 119.8 |
| 24, all of different models | 11.0, after a restart for lack of memory | **92.4**, 93.8 |
| 33, all different | not tried | **46.5**, 46.7 |

**`zrh-gw90`'s code** on the same board with the same radio, over TCP too.
The image itself needs 16 MB of flash; both sides are its crate built for
the 4 MB layout, without the full catalog's banks and the OTA image store:

| Devices | 0.7.7's code | With the IRAM heap |
|---|---:|---:|
| 33, of six models | 51.2 to 55.9 | **88.4** to 94.9 |
| 24, all of different models | 54.9, 57.1 | **93.9**, 94.3 |
| 33, all different | 45.4, 46.6 | **90.8**, 91.1 |

**On a real ZB-GW03** (a tester's, EmberZNet 9.0.2 at 115 200 Bd, Wi-Fi, a
test image on the code before 0.7.5): 12.5 hours with two devices, no
crash, no UART overrun or line error, 109 of 109 messages delivered, least
DRAM 105 KiB.

The atomics lost nothing in either memory. The update from the release
before, the way back and an update reset before it had confirmed itself
kept devices, settings and token. The Ethernet driver takes about 5 KB of
DRAM; without a cable the hub goes on over Wi-Fi.

Not measured: Ethernet with traffic, more than a few real devices, a real
loss of power.

## How it works

| Part | Where | What it does |
|---|---|---|
| Settings | `firmware/gateway/sdkconfig.iram-heap` | one core (ESP-IDF's byte emulation needs it; the second core's 32 KiB cache becomes heap), `CONFIG_ESP32_IRAM_AS_8BIT_ACCESSIBLE_MEMORY`, Wi-Fi's fast paths and the ring buffers in flash; ESP-IDF's RTC memory heap off (it would count as DRAM in every memory check, and a crash report would cut a stack there short; `check_lite_sdkconfig` in `tools/release-images.py` checks the generated file) |
| Placement | `crates/hub-core/src/iram_heap.rs`, `firmware/espapp/src/alloc.rs` | blocks of word-aligned types up to 8 KiB prefer IRAM; byte data (`String`, `Vec<u8>`: JSON, frames, I/O buffers) and larger blocks prefer DRAM |
| Atomics, `memcmp`, `memmove` | `firmware/components/iram_heap` | atomics that work in IRAM; the two functions by words (the ROM's go byte by byte) |
| Compiler flags | `.cargo/config.toml`: `-s32c1i,-fp`; `-Cjump-tables=no` | see [What must not touch IRAM](#what-must-not-touch-iram); without jump tables CI can follow all of Rust's code |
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
   (`tools/check-iram-heap.py`, the `gw03`, `gw90`, `lite` and `slzb06` jobs and `hub-release.yml`). The
   scan decodes the code itself, from every function, call, branch and
   jump table. Rust has no jump tables here (`-Cjump-tables=no`). Any other
   computed jump must be GCC's jump table to the letter, with a constant
   bound and every entry inside the function, or be listed with its exact
   bytes and targets in `tools/iram-heap-c.txt`; where a jump of another
   form leads is not guessed, it is an error. Every byte of the image's code
   must then be an instruction the scan reached, a constant that code loads,
   or a rest in which none of these instructions can be read; anything else
   is an error too. One of the instructions in a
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
| NCP UART (`uart_read_bytes`) | copies from the driver's ring buffer in the caller's task; its interrupt handler sees the rings only | never Rust's memory: `uart::read` lets it write to its stack and copies from there |
| NCP UART (`uart_write_bytes`) | reads the frame in the caller's task, into the driver's ring buffer | works |
| Wi-Fi scan (`esp_wifi_scan_get_ap_records`), task statistics (`uxTaskGetSystemState`, the console's `cpu`) | fill the caller's array of records, bytes among them, in a task | works |
| lwIP sockets (`send`, `recv`, `sendto`, `poll`) | copies into its own buffers in the caller's task; `poll`'s record is on the caller's stack | works |
| Ethernet and Wi-Fi DMA | their own descriptors and buffers (`MALLOC_CAP_DMA`), filled from lwIP's | never Rust's memory |
| `esp_http_server` | headers and bodies through the socket calls above; its own state is C's | works |
| mbedTLS hardware AES, SHA, MPI | on the classic ESP32 the CPU feeds their registers, no DMA; the image has no TLS, Wi-Fi's keys are C's | never Rust's memory |
| NVS | copies keys and values | works |
| Flash chips' own drivers, IPv4 fragments, static ARP entries (`zrh-lite`, `zrh-lite-znp`; `zrh-gw03` leaves them out) | the chip drivers get `esp_flash`'s bounced buffers, the others lwIP's own | never Rust's memory |
| MQTT client, TLS under it (`zrh-slzb06`) | `esp_mqtt_client_publish` copies topic and payload into the client's own buffer; its record, its outbox and mbedTLS's memory are asked for as byte-accessible | works; none of theirs is in IRAM |
| littlefs | in none of these images (checked in the linked ones) | an image that opts in with it needs this table checked again |
| Thread stacks | `pthread_create` asks for DRAM only | never IRAM |

"Works" is at the byte price. A buffer of its own (`Vec<u8>`,
`Box<[u8]>`) is byte data and in DRAM unless that is full; an array of
bytes inside a larger Rust value goes where the value goes, usually IRAM.

## Device limit

**Now:** `zrh-gw03` keeps its limit of 33 devices (`max_devices`), and
joining stops below 48 KiB of free DRAM (`join_min_free`), as before.
What changes is that the memory is there: a device costs about 3 KB when
many are of a few models, and 4 to 5.5 KB when each is another model. 33
devices of different models now run; on 0.7.4 with the IRAM heap 48 did not
(the hub ran out of DRAM as soon as a client connected). So the limit is
not raised to the 64 that a test with six models held: a home with 48
different models would not start.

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
  writes. No overrun and no line error at 115 200 Bd with EmberZNet (12.5
  hours on a real ZB-GW03, five runs of 3 minutes on the Dongle Max) nor at
  460 800 Bd with ZRHP under Wi-Fi load (four runs of 13 minutes).
- **Another maker's bootloader:** with SONOFF's, the UART the NCP is on
  still held two characters of a line end when this image, sooner ready
  with one core, took it over. From then on everything the hub sent went
  out two bytes late: the radio understood only repeats, and the session
  took minutes to start. `uart::init` now resets the UARTs' FIFO memory
  first: three starts with SONOFF's bootloader, no repeat.
- **Task watchdog:** the hub's thread may keep the core busy for seconds
  with a long list; the watchdog only warns there (5 s). Seen once in a
  test that ran the benchmark and a memory test at the same time, never in
  the soaks.
- **Atomics** mask the interrupts for a few instructions instead of using
  S32C1I.

## Another image

For a classic ESP32 image without PSRAM:

1. `firmware/gateway/sdkconfig.iram-heap` in its sdkconfig list, in its
   `Cargo.toml` and in `boards/images/<image>.toml`, then `boardc`.
2. `../components/iram_heap` among its `extra_components`.
3. `-C target-feature=-s32c1i,-fp` and `-Cjump-tables=no` in its
   `.cargo/config.toml`, and the `iram-heap` feature of `zrh-gateway`.
4. `tools/check-iram-heap-image.sh` in its CI script and in the release.
5. A measurement on hardware with its own radio. Its limits
   (`hub_core::resources`) stay as they are until then.

Without step 2 or 3 the image does not link or compile; without step 4
`tools/test_iram_heap.py` fails. Check the table above for what the image
has and these have not (`files` on littlefs).
