**English** | [Русский](lilygo-t-eth-lite.ru.md)

# LilyGO T-ETH-Lite: installing the hub

**Status: untested on hardware.** No T-ETH-Lite has run the hub yet. The
ESP32 model's image (`zrh-teth`) and its updater build in CI with size
and stack gates, but they are **not released**: there is no web flasher
entry and no online update for them yet. You flash the CI build over a
USB-UART adapter. The Ethernet pins come from LilyGO's sources, the radio
wiring from XZG's board config for this board (sources below).

The T-ETH-Lite comes in two models. Neither has a Zigbee radio: you wire
an external **CC2652 module** with a **Z-Stack 3.x.0 ZNP coordinator** to
its headers.

| | T-ETH-Lite ESP32 | T-ETH-Lite ESP32-S3 |
|---|---|---|
| Module | ESP32-WROVER-E (ESP32-D0WD-V3) | ESP32-S3-WROOM-1 (N16R8) |
| Flash / PSRAM | 16 MB / 8 MB quad (4 MiB mapped) | 16 MB / 8 MB octal |
| Ethernet | RTL8201 on the internal EMAC (RMII) | W5500 on SPI |
| Board id | `t-eth-lite` | `t-eth-lite-s3` |
| Hub image | `zrh-teth` (built in CI, not released) | none yet |

Both have a TF card slot, a header for LilyGO's PoE shield, BOOT and
RESET buttons, and **no USB-UART chip**: the console and the ROM loader
are on the TXD/RXD header pins (UART0).

## The ESP32 model's image

`zrh-teth` (`firmware/teth`) is the gateway firmware with the lite
edition's **ZNP backend** alone ([lite-edition.md](lite-edition.md)),
`zrh-gw90`'s features (the full catalog's bank slots and web tools, the
Zigbee OTA image store) on the classic ESP32 gateways' **16 MB safeboot
table** (`firmware/gw90/partitions.csv`: the updater in `factory`, one
6 MiB app slot, 8 MiB `hubdata`), built **with PSRAM support**: the
WROVER-E's PSRAM gives it the PSRAM profile's limits (as `zrh-zbbp`) and
the built-in definition examples. It has no MQTT and no TLS: updates go
through its updater (`zrh-safeboot` with the feature `board-teth`). The
host name and the setup access point are `zrh-t-eth-lite-xxxx`.

## Wiring the CC2652 module (ESP32 model)

From the board file `boards/boards/lilygo/t-eth-lite.toml` (the radio's
pins from XZG's board config for this board, provided by its author):

| Signal | T-ETH-Lite (ESP32) | CC2652 module |
|---|---|---|
| NCP TX (UART1), to the module's RX | GPIO4 | RX (DIO_12 on Koenkk's builds) |
| NCP RX (UART1), from the module's TX | GPIO33 | TX (DIO_13 on Koenkk's builds) |
| Radio reset, active low, 100 ms pulse | GPIO14 | nRESET |
| Bootloader (BSL), active low | GPIO13 | DIO_15 |
| Power | 3V3 | VCC (3.3 V) |
| Ground | GND | GND |

No RTS/CTS: the link runs at **115 200 Bd without flow control**. Use the
**3V3** pin, never 5 V, for the module. A 20 dBm module (CC2652P) draws
over 100 mA while it transmits: keep the wires short and put a 10–100 µF
capacitor next to the module's VCC if it has none.

**Recommended module:** a CC2652P module with a 20 dBm amplifier, such as
the Ebyte **E72-2G4M20S1E**, with Koenkk's Z-Stack 3.x.0 coordinator build
for CC2652P modules (`CC1352P2_CC2652P_other`). CC2652R, CC2652RB and
CC2652P7 modules work too with their own Koenkk build. Check the
module's datasheet for its UART pins: the hub's side is fixed, the
module's depends on its firmware build.

**The bootloader pin.** The hub's radio update (Settings › Zigbee radio
firmware) writes only images whose bootloader backdoor is **DIO_15,
active low** (it checks the image's CCFG), so a build for another pin
cannot lock the radio out of its bootloader. Koenkk's "other" builds use
DIO_15.

**The TF card slot is not usable with this wiring:** its MOSI (GPIO13)
and SCLK (GPIO14) are the radio's BSL and reset lines. The hub does not
use the card.

## The radio's firmware

The hub needs a **Z-Stack 3.x.0 ZNP coordinator** on the module (Koenkk's
20240710 build or newer; an older 3.x.0 build runs with a warning, a
firmware without a build revision is refused:
[znp-backend.md](znp-backend.md)). Two ways to get it there:

- **Before you wire it:** flash the module with its own USB-UART adapter
  and a TI flasher (`cc2538-bsl.py`, ZigStar GW Multi tool), with DIO_15
  held low across a reset.
- **From the hub** (untested on this board): Settings › Zigbee radio
  firmware writes a Z-Stack `.hex` (or a whole-flash `.bin`) through the
  radio's ROM bootloader (GPIO13 → DIO_15, the reset on GPIO14), keeping
  and restoring the network. `ncp bsl` on the console reads the chip ID,
  flash size and IEEE address through the bootloader (read only)
  ([lite-edition.md](lite-edition.md#flashing-the-radio-from-the-hub)).

## Get the firmware

The image is not released yet. Take it from a CI run of the pull request
or of `main`: the run's artifact **`teth-firmware`** has

- `zrh-teth-full.bin`: the whole 16 MB flash, written at 0x0;
- the parts: `bootloader-teth.bin` (0x1000), `partitions-teth.bin`
  (0x8000), `otadata-teth.bin` (0xE000: selects the hub's slot),
  `zrh-safeboot-teth.bin` (the updater, 0x10000), `zrh-teth-app.bin`
  (the hub, 0x200000; also the file for an update through the updater);
- `zrh-teth.elf` (for crash reports) and the size report.

## Install (ESP32 model)

You need a 3.3 V USB-UART adapter (CP2102, CH340, …) and esptool 5
(esptool 4.x spells the commands with underscores). Connect, as LilyGO
shows:

| USB-UART adapter | T-ETH-Lite |
|---|---|
| 5V | 5V IN (leave it off when the PoE shield powers the board) |
| GND | GND |
| RX | TXD (GPIO1) |
| TX | RXD (GPIO3) |

**Do not wire the adapter's DTR to IO0**, or disconnect it after
flashing: IO0 is the Ethernet's 50 MHz clock input, and a DTR line held
high breaks Ethernet. Without DTR/RTS, start the ROM loader by hand:
**hold BOOT, press and release RESET, release BOOT**, before every
esptool command.

```sh
esptool --chip esp32 -p PORT erase-flash
esptool --chip esp32 -p PORT -b 460800 write-flash 0x0 zrh-teth-full.bin
```

Or the parts: `write-flash 0x1000 bootloader-teth.bin 0x8000
partitions-teth.bin 0xE000 otadata-teth.bin 0x10000 zrh-safeboot-teth.bin
0x200000 zrh-teth-app.bin` (after the erase). Press RESET after the
write. The image refuses an ESP32 older than revision 3 (every WROVER-E
is a D0WD-V3).

## First boot

Open the console on the adapter at 115 200 8N1 and press RESET. Expect
lines like:

```text
zrh-gateway … on LilyGO T-ETH-Lite ESP32 (untested), reset: power-on
memory mode psram (… KiB PSRAM; the board has 8192 KiB)
flash 16384 KiB, table Ok(Safeboot16), running app @0x200000, boot app @0x200000
GPIO12 (MTDI) selects the flash/PSRAM voltage at reset (no eFuse override): the Ethernet PHY's power, …
NCP UART1: tx 4 rx 33 at 115200 Bd, no flow control
hub: application started on the ZNP backend (115200 Bd)
ethernet: up …
```

Then `info`, `board`, `net`, `hub`, `ncp bsl`, `mem`, `stacks` and
`token` (the API token for the web UI and Home Assistant), as on the
HMG-01 Plus ([hmg01-plus.md](hmg01-plus.md#4-first-boot)).

**No button, no LED.** The board has no button or LED the hub can use:
BOOT is GPIO0, the Ethernet's clock input, and the three LEDs (Power,
LINK, ACT) are the power rail's and the PHY's (LINK stays dark with the
PHY at address 0, LilyGO's note). So the steps that ask for the hub's button take the console instead:

- the setup access point's change: `setup confirm`;
- the web UI's **Get the token with the hub's button**: `link confirm`,
  or read the token with `token`;
- joining: from the web UI or Home Assistant (no short press).

**Network.** Ethernet first (DHCP). Without a cable: `wifi set <ssid>
<password>` on the console. Without either, 30 s after boot the hub opens
the setup access point `zrh-t-eth-lite-XXXX`
([setup.md](setup.md)); confirm its change with `setup confirm` on the
console. Then open `http://zrh-t-eth-lite-xxxx.local/` or the address your
router shows.

## PoE

LilyGO's **PoE shield** (IEEE 802.3af, Class 0; its 5 V module is the
DP9900M) plugs into the board's PoE header and powers it from the
Ethernet cable; the hub needs nothing for it. With PoE power, connect
only GND, TXD and RXD of a USB-UART adapter (not its 5 V), and keep the
CC2652 module on the board's 3V3. Do not touch the shield while it is
powered (LilyGO's marking). The shield is optional: without it, power the
board through 5V IN.

## GPIO12, the flash-voltage strap

GPIO12 (MTDI) switches the RTL8201 and its 50 MHz oscillator on. It is
also the ESP32's flash-voltage strap: **high at a reset selects 1.8 V**
for the flash and PSRAM, and the WROVER-E's flash and PSRAM are 3.3 V
parts. The board keeps GPIO12 low at reset (its pull-down; the
oscillator, and with it GPIO0's clock, stays off, so the ESP32 boots
normally), and the hub drives it high only when Ethernet starts, after
boot. GPIO12 is one of the ESP32's RTC pads: its pull-up and pull-down
are RTC IO register bits that survive the watchdog resets and a software
restart. So the hub and its updater never give it a pull-up (they
configure it as an output with the pull-up off and the pull-down on) and
pull it down again first thing at every boot: after any reset the PHY
stays off and MTDI reads low until Ethernet starts.

The boot report says which case holds: "no eFuse override" (the strap
decides; it must stay low at every reset) or "VDD_SDIO fixed by eFuse".
**Never add a pull-up to GPIO12.** If a unit ever fails to boot after a
brownout or a watchdog reset with the PHY powered, burning the
flash-voltage eFuse to 3.3 V (`espefuse set-flash-voltage 3.3V`) makes the
strap irrelevant. That is permanent and only right for 3.3 V flash
(the WROVER-E's): not needed otherwise.

## Updates

Settings › Firmware: the hub reboots into its updater (the `factory`
slot), which installs an uploaded `zrh-teth-…-app.bin` and boots it on
trial ([safeboot.md](safeboot.md)). It takes `zrh-teth-` images for 16 MB
only. There are no online updates yet (no release lists the board): the
check for updates finds nothing until `zrh-teth` is released.

## Size

CI builds the app and its updater and gates them: the app within the
6 MiB slot, the updater within its 1 984 KiB slot and its static RAM, the
stacks of the main task, the hub's start, the app, the ZNP worker, the
network thread and the HTTP server, no S32C1I compare-and-set in Rust
code (the Rust heap is in PSRAM). The job summary of the `teth` job shows
the bytes.

## Questions for the first run

- Does Ethernet come up (the RTL8201 at address 0, its power on GPIO12,
  its clock into GPIO0), after a power-on and after a software restart?
  Does `net` show the link and an address?
- Does the boot report say the VDD_SDIO strap or the eFuse decides, and
  does the board boot after a reset with Ethernet running (RESET button,
  a watchdog reset)?
- Does the hub find the PSRAM (`memory mode psram`)?
- Does the ZNP session start on GPIO4/GPIO33, and does `ncp bsl` reach the
  module's bootloader (GPIO13/GPIO14)?
- Does a radio update from the hub work end to end, and does an update
  through the updater work over Ethernet?
- With the PoE shield: does the board boot and run from PoE alone?

## The ESP32-S3 model

The board file `boards/boards/lilygo/t-eth-lite-s3.toml` describes it,
but **no image is built for it**: the hub's gateway firmware drives no
W5500 yet, so it would run on Wi-Fi only. Its pins, from LilyGO's sources:
W5500 SCLK GPIO10, MOSI GPIO12, MISO GPIO11, CS GPIO9, INT GPIO13, reset
GPIO14; TF card MISO GPIO5, MOSI GPIO6, SCLK GPIO7, CS GPIO42; console
UART0 TXD GPIO43, RXD GPIO44; BOOT GPIO0.

Neither LilyGO nor XZG documents a radio wiring for the S3 model. The
board file has this **suggested wiring**, on one header next to the
pins LilyGO's pinout labels U1 TXD / U1 RXD:

| Signal | T-ETH-Lite (ESP32-S3) | CC2652 module |
|---|---|---|
| NCP TX (UART1) | GPIO17 | RX |
| NCP RX (UART1) | GPIO18 | TX |
| Radio reset, active low | GPIO16 | nRESET |
| Bootloader (BSL), active low | GPIO15 | DIO_15 |
| Power / ground | 3V3 / GND | VCC / GND |

## Sources

- Xinyuan-LilyGO/LilyGO-T-ETH-Series (commit 060292e3):
  `examples/*/utilities.h` (`LILYGO_T_ETH_LITE_ESP32`: RTL8201 at address
  0, `ETH_CLOCK_GPIO0_IN`, MDC 23, MDIO 18, power GPIO12, no reset; SD
  pins; `LILYGO_T_ETH_LITE_ESP32S3`: the W5500's and the SD card's pins),
  `esphome/lilygo-eth-lite-esp32.yaml`, `esphome/lilygo-eth-lite-esp32s3.yaml`
  and `README.md` (modules, flash, PSRAM, no onboard USB-UART, the USB2TTL
  wiring, IO0 as the clock input, the dark LINK LED).
- Xinyuan-LilyGO/documentation (commit 1f254ccc): the pinout images of
  both models.
- XZG's board config for the LilyGO T-ETH-Lite ESP32, provided by
  xyzroe (XZG's author): the radio on UART1, RX GPIO33, TX GPIO4, no
  RTS/CTS, reset GPIO14, BSL GPIO13. Not in a published XZG commit yet:
  xyzroe/XZG `src/const/hw.cpp` (dd742192) and the board list of its
  ESP-IDF docs (99b36308) have no T-ETH-Lite.
- Koenkk's Z-Stack coordinator builds: the bootloader backdoor on DIO_15,
  active low.
