**English** | [Русский](lilygo-t-eth.ru.md)

# LilyGO T-ETH series: installing the hub

**Status: untested on hardware.** No board of the series has run the hub
yet. None of them has a Zigbee radio: you wire an external **CC2652
module** with a **Z-Stack 3.x.0 ZNP coordinator** to its pin header. This
page gives, for each board, its Ethernet, memory and taken pins, and the
hub's **recommended wiring** for the module. The board files in
`boards/boards/lilygo/` hold the same pins with their sources.

| Board | Module | Flash / PSRAM | Ethernet | Board id | Hub image |
|---|---|---|---|---|---|
| [T-ETH-Lite ESP32](#t-eth-lite-esp32) | ESP32-WROVER-E | 16 MB / 8 MB quad | RTL8201 (RMII), PoE shield | `t-eth-lite` | `zrh-teth` (CI build, not released) |
| [T-Internet-POE](#t-internet-poe) | ESP32-WROOM-32E | 4 MB / none | LAN8720 (RMII), PoE | `t-internet-poe` | `zrh-tipoe` (CI build, not released) |
| [T-POE-Pro](#t-poe-pro) | ESP32-WROVER-E | 16 MB / 8 MB quad | LAN8720 (RMII, clock out of GPIO0), PoE | `t-poe-pro` | none yet |
| [T-Internet-COM](#t-internet-com) | ESP32-WROVER | 16 MB / 8 MB quad | LAN8720 (RMII, clock out of GPIO0) | `t-internet-com` | none yet |
| [T-ETH-Lite ESP32-S3](#t-eth-lite-esp32-s3) | ESP32-S3-WROOM-1 N16R8 | 16 MB / 8 MB octal | W5500 (SPI), PoE shield | `t-eth-lite-s3` | none: no W5500 driver |
| [T-ETH-ELite](#t-eth-elite) | ESP32-S3-WROOM-1 N16R8 | 16 MB / 8 MB octal | W5500 (SPI), PoE | `t-eth-elite` | none: no W5500 driver |

The two ESP32-S3 boards wait for a W5500 driver in the hub's gateway
firmware ([#368](https://github.com/faronov/zigbee-rs-hub/issues/368)). The T-POE-Pro and the T-Internet-COM have no free output GPIO
outside their TFT / TF lines, so their wiring costs that interface; they
get an image once a unit confirms the wiring.

## The recommended wiring: the rules

- **Only header pins**, none of the Ethernet's (RMII data GPIO19/21/22/
  25/26/27, MDC, MDIO, the clock and the PHY's power or reset; the W5500's
  SPI, INT and RST), the PSRAM's (GPIO16/17 on a WROVER; GPIO33–37 with
  the S3's octal PSRAM), the TF card's, the LEDs' and the buttons'.
- **Reset and BSL are outputs off the strapping pins** (ESP32: 0, 2, 5,
  12, 15; S3: 0, 3, 45, 46) and off the ESP32's pins pulled down at reset
  (GPIO2, 4, 12): while the host restarts they float, so the radio keeps
  running.
- **Pull-ups.** The module's nRESET and its bootloader pin DIO_15 are
  active low. Fit **10 kΩ pull-ups to 3V3** on both, at the module, unless
  the module has them: with the host's pins floating during its reset (and
  its ROM loader), nRESET stays released and DIO_15 high, so the radio
  neither resets nor enters its bootloader.
- **RX may be an input-only pin** (ESP32 GPIO34–39): the module drives it.
- Power the module from **3V3**, never 5 V; a 20 dBm module (CC2652P)
  draws over 100 mA while it transmits: short wires and 10–100 µF at its
  VCC.

The UART runs at **115 200 Bd without flow control**. The hub's radio
update ([below](#the-radios-firmware)) writes only images whose bootloader
backdoor is **DIO_15, active low**.

## Wiring per board

### T-ETH-Lite ESP32

ESP32-WROVER-E, RTL8201 at PHY address 0 (power and 50 MHz oscillator on
GPIO12, clock into GPIO0, MDC 23, MDIO 18), TF card (CS 5, MOSI 13, SCLK
14, MISO 34), BOOT (GPIO0, also the Ethernet clock) and RESET buttons, no
USB-UART chip (UART0 on the TXD/RXD header pins). Free header pins: 4,
32, 33 (outputs), 35, 36, 39 (inputs; the silkscreen prints GPIO36 as
"IO39" and GPIO39 as "IO38"), and the straps 2 and 15.

| CC2652 module | T-ETH-Lite ESP32 | Header pin |
|---|---|---|
| RX (DIO_12 on Koenkk's builds) | GPIO4 (UART1 TX) | left header, "04" |
| TX (DIO_13 on Koenkk's builds) | GPIO35 (UART1 RX, input only) | right header, "35" |
| nRESET (10 kΩ pull-up) | GPIO33 | left header, "33" |
| DIO_15, BSL (10 kΩ pull-up) | GPIO32 | left header, "32" |
| VCC / GND | 3V3 / GND | |

XZG's current wiring for this board (RX 33, TX 4, RST 14, BSL 13, from
its author) puts the radio's reset and BSL on the TF card's SCLK and
MOSI; this one leaves the card usable. The hub's image is
[`zrh-teth`](#t-eth-lite-esp32-zrh-teth).

### T-Internet-POE

ESP32-WROOM-32E (4 MB, no PSRAM), LAN8720 at PHY address 0 (its clock out
of GPIO17, reset/power GPIO5, MDC 23, MDIO 18), PoE, TF card (MISO 2, CS
13, SCLK 14, MOSI 15), a 2×8 header (GPIO36, 39, 34, 35, 32, 33, 4, 16, 12,
2, 14, 15, 3V3, GND) and a download header (EN, IO0, U0TXD, U0RXD). The
wiring is the UART LilyGO's schematic marks (GPIO4 U1TXD, GPIO36 U1RXD)
with XZG's "LilyZig" reset and BSL lines: ZigStar's LilyZig shield is wired
the same.

| CC2652 module | T-Internet-POE | Header |
|---|---|---|
| RX | GPIO4 (UART1 TX) | 2×8, "IO4" |
| TX | GPIO36 (UART1 RX, input only) | 2×8, "IO36" |
| nRESET (10 kΩ pull-up) | GPIO16 | 2×8, "IO16" |
| DIO_15, BSL (10 kΩ pull-up) | GPIO32 | 2×8, "IO32" |
| VCC / GND | 3V3 / GND | 2×8 |

Its image is [`zrh-tipoe`](#t-internet-poe-zrh-tipoe).

### T-POE-Pro

ESP32-WROVER-E, LAN8720 at PHY address 0 (its clock out of GPIO0, reset
GPIO5), PoE, a CP2104 USB bridge with auto-reset, two isolated RS485 ports
(GPIO32/33), a TFT/touch connector (SPI GPIO12/13/14, TFT CS 15, DC 2,
touch CS 4), GPIO35 to the backup-power sense. Every free output GPIO is on
the TFT connector: **no TFT with the radio.**

| CC2652 module | T-POE-Pro | Connector |
|---|---|---|
| RX | GPIO4 (UART1 TX) | TFT connector, touch CS |
| TX | GPIO15 (UART1 RX; MTDO, pulled up at reset like the module's idle TX) | TFT connector, TFT CS |
| nRESET (10 kΩ pull-up) | GPIO14 | TFT connector, SPI CLK |
| DIO_15, BSL (10 kΩ pull-up) | GPIO13 | TFT connector, SPI data |
| VCC / GND | 3V3 / GND | TFT connector |

### T-Internet-COM

ESP32-WROVER, LAN8720 at PHY address 0 (its clock out of GPIO0, reset
GPIO4), a mini-PCIe slot for an LTE modem (TX 33, RX 35, PWRKEY 32), TF
card (MISO 2, CS 13, SCLK 14, MOSI 15), a WS2812 LED on GPIO12. Its 2×15
header carries only 3V3, GND and the TF card's four lines: **no TF card
with the radio.**

| CC2652 module | T-Internet-COM | Header H1 |
|---|---|---|
| RX | GPIO2 (UART1 TX; driven by the ESP32, low at reset for the ROM loader) | "GPIO2/MISO" |
| TX | GPIO15 (UART1 RX; MTDO, pulled up at reset like the module's idle TX) | "GPIO15/MOSI" |
| nRESET (10 kΩ pull-up) | GPIO14 | "GPIO14/CLK" |
| DIO_15, BSL (10 kΩ pull-up) | GPIO13 | "GPIO13/CS" |
| VCC / GND | 3V3 / GND | H1 |

### T-ETH-Lite ESP32-S3

ESP32-S3-WROOM-1 N16R8, W5500 (SCLK 10, MOSI 12, MISO 11, CS 9, INT 13,
RST 14), TF card (MISO 5, MOSI 6, SCLK 7, CS 42), BOOT and RESET buttons,
UART0 on TXD/RXD (GPIO43/44), USB on GPIO19/20. LilyGO's pinout labels
GPIO17/18 "U1 TXD / U1 RXD".

| CC2652 module | T-ETH-Lite ESP32-S3 | Header pin |
|---|---|---|
| RX | GPIO17 (UART1 TX) | left header, "17" |
| TX | GPIO18 (UART1 RX) | left header, "18" |
| nRESET (10 kΩ pull-up) | GPIO16 | left header, "16" |
| DIO_15, BSL (10 kΩ pull-up) | GPIO15 | left header, "15" |
| VCC / GND | 3V3 / GND | |

### T-ETH-ELite

ESP32-S3-WROOM-1 N16R8, W5500 (SCLK 48, MOSI 21, MISO 47, CS 45, INT 14;
its RSTn not driven: R11 not fitted), PoE, TF card on the header's SPI
(MISO 9, SCLK 10, MOSI 11, CS 12), a green LED on GPIO38, BOOT and EN
buttons, and a Raspberry Pi style 40-pin header J1 for LilyGO's LoRa, LTE
and GPS shields. The module goes on J1 in place of a shield, on pins the
shields use only when fitted:

| CC2652 module | T-ETH-ELite | J1 pin |
|---|---|---|
| RX | GPIO4 (UART1 TX) | 38 |
| TX | GPIO13 (UART1 RX; LilyGO's schematic names this net "RADIO RX") | 40 |
| nRESET (10 kΩ pull-up) | GPIO5 | 36 |
| DIO_15, BSL (10 kΩ pull-up) | GPIO15 | 32 |
| VCC / GND | 3V3 / GND | 1 or 17 / 34 or 39 |

## The radio's firmware

The hub needs a **Z-Stack 3.x.0 ZNP coordinator** on the module (Koenkk's
20240710 build or newer; an older 3.x.0 build runs with a warning, a
firmware without a build revision is refused:
[znp-backend.md](znp-backend.md)). A CC2652P module with a 20 dBm
amplifier, such as the Ebyte **E72-2G4M20S1E**, with Koenkk's build for
CC2652P modules (`CC1352P2_CC2652P_other`), is a good choice; CC2652R,
CC2652RB and CC2652P7 modules work with their own Koenkk build. Check the
module's datasheet for its UART pins.

- **Before you wire it:** flash the module through its own USB-UART
  adapter with a TI flasher (`cc2538-bsl.py`, ZigStar GW Multi tool), DIO_15
  held low across a reset.
- **From the hub** (untested on these boards): Settings › Zigbee radio
  firmware writes a Z-Stack `.hex` (or a whole-flash `.bin`) through the
  radio's ROM bootloader, keeping and restoring the network; it refuses an
  image whose bootloader pin is not DIO_15 active low, so a build for
  another pin cannot lock the radio out of its bootloader. `ncp bsl` on the
  console reads the chip ID, flash size and IEEE address through the
  bootloader (read only)
  ([lite-edition.md](lite-edition.md#flashing-the-radio-from-the-hub)).

## T-ETH-Lite ESP32: `zrh-teth`

`zrh-teth` (`firmware/teth`) is the gateway firmware with the lite
edition's **ZNP backend** alone ([lite-edition.md](lite-edition.md)),
`zrh-gw90`'s features (the full catalog's bank slots and web tools, the
Zigbee OTA image store) on the classic ESP32 gateways' **16 MB safeboot
table** (`firmware/gw90/partitions.csv`: the updater in `factory`, one
6 MiB app slot, 8 MiB `hubdata`), built **with PSRAM support**: the
WROVER-E's PSRAM gives it the PSRAM profile's limits (as `zrh-zbbp`) and
the built-in definition examples. No MQTT and no TLS: updates go through
its updater (`zrh-safeboot` with the feature `board-teth`). The host name
and the setup access point are `zrh-t-eth-lite-xxxx`.

**Get it** from a CI run of the pull request or of `main`: the artifact
**`teth-firmware`** has `zrh-teth-full.bin` (the whole 16 MB, written at
0x0), its parts (`bootloader-teth.bin` 0x1000, `partitions-teth.bin`
0x8000, `otadata-teth.bin` 0xE000, `zrh-safeboot-teth.bin` 0x10000,
`zrh-teth-app.bin` 0x200000, also the file for an update through the
updater), `zrh-teth.elf` and the size report.

**Install** with a 3.3 V USB-UART adapter and esptool 5 (esptool 4.x
spells the commands with underscores): adapter 5V → 5V IN (leave it off
when the PoE shield powers the board), GND → GND, RX → TXD (GPIO1), TX →
RXD (GPIO3). **Do not wire the adapter's DTR to IO0**, or disconnect it
after flashing: IO0 is the Ethernet's 50 MHz clock input, and a DTR line
held high breaks Ethernet. Without DTR/RTS start the ROM loader by hand:
**hold BOOT, press and release RESET, release BOOT**, before every esptool
command.

```sh
esptool --chip esp32 -p PORT erase-flash
esptool --chip esp32 -p PORT -b 460800 write-flash 0x0 zrh-teth-full.bin
```

Press RESET after the write. The image refuses an ESP32 older than
revision 3 (every WROVER-E is a D0WD-V3).

**First boot.** Open the console on the adapter at 115 200 8N1 and press
RESET. Expect lines like:

```text
zrh-gateway … on LilyGO T-ETH-Lite ESP32 (untested), reset: power-on
memory mode psram (… KiB PSRAM; the board has 8192 KiB)
flash 16384 KiB, table Ok(Safeboot16), running app @0x200000, boot app @0x200000
GPIO12 (MTDI) selects the flash/PSRAM voltage at reset (no eFuse override): the Ethernet PHY's power, …
NCP UART1: tx 4 rx 35 at 115200 Bd, no flow control
hub: application started on the ZNP backend (115200 Bd)
ethernet: up …
```

Then `info`, `board`, `net`, `hub`, `ncp bsl`, `mem`, `stacks` and
`token` (the API token for the web UI and Home Assistant), as on the
HMG-01 Plus ([hmg01-plus.md](hmg01-plus.md#4-first-boot)).

**No button, no LED.** BOOT is GPIO0, the Ethernet's clock input, and the
three LEDs (Power, LINK, ACT) are the power rail's and the PHY's (LINK
stays dark with the PHY at address 0, LilyGO's note). The steps that ask
for the hub's button take the console instead: `setup confirm` for the
setup access point's change, `link confirm` (or `token`) for the web UI's
**Get the token with the hub's button**; joining from the web UI or Home
Assistant.

**Network.** Ethernet first (DHCP). Without a cable: `wifi set <ssid>
<password>` on the console. Without either, 30 s after boot the hub opens
the setup access point `zrh-t-eth-lite-XXXX` ([setup.md](setup.md)).

**PoE.** LilyGO's PoE shield (IEEE 802.3af, Class 0; its 5 V module is
the DP9900M) plugs into the board's PoE header; the hub needs nothing for
it. With PoE power connect only GND, TXD and RXD of a USB-UART adapter
(not its 5 V), and keep the CC2652 module on the board's 3V3. Do not touch
the shield while it is powered (LilyGO's marking).

**GPIO12, the flash-voltage strap.** GPIO12 (MTDI) switches the RTL8201
and its 50 MHz oscillator on. It is also the ESP32's flash-voltage strap:
**high at a reset selects 1.8 V** for the flash and PSRAM, and the
WROVER-E's are 3.3 V parts. The board keeps GPIO12 low at reset (the
oscillator, and with it GPIO0's clock, stays off, so the ESP32 boots
normally), and the hub drives it high only when Ethernet starts, after
boot. GPIO12 is one of the ESP32's RTC pads: its pull-up and pull-down are
RTC IO register bits that survive the watchdog resets and a software
restart. So the hub and its updater never give it a pull-up (they
configure it as an output with the pull-up off and the pull-down on) and
pull it down again first thing at every boot: after any reset the PHY
stays off and MTDI reads low until Ethernet starts. The boot report says
whether the strap ("no eFuse override") or an eFuse decides. **Never add a
pull-up to GPIO12.** If a unit ever fails to boot after a brownout or a
watchdog reset with the PHY powered, burning the flash-voltage eFuse to
3.3 V (`espefuse set-flash-voltage 3.3V`) makes the strap irrelevant;
that is permanent and only right for 3.3 V flash (the WROVER-E's).

**Updates.** Settings › Firmware: the hub reboots into its updater (the
`factory` slot), which installs an uploaded `zrh-teth-…-app.bin` and boots
it on trial ([safeboot.md](safeboot.md)). It takes `zrh-teth-` images for
16 MB only. There are no online updates until `zrh-teth` is released.

**Size.** CI's `teth` job builds the app and its updater and gates them:
the app within the 6 MiB slot, the updater within its 1 984 KiB slot and
its static RAM, the stacks, no S32C1I compare-and-set in Rust code (the
Rust heap is in PSRAM).

## T-Internet-POE: `zrh-tipoe`

`zrh-tipoe` (`firmware/tipoe`) is `zrh-lite-znp`, the lite edition's ZNP
image for 4 MB boards without PSRAM, on this board's profile: the HMG-01
Plus's Ethernet and radio lines (the UZG-01 design) without its LED,
button and UART switch, which are the T-Internet-POE's TF card and free
header pins. The lite safeboot table (`firmware/lite/partitions-safeboot.csv`:
the updater in `factory`, one 2 880 KiB app slot, 256 KiB `hubdata`), no
MQTT or TLS, updates through its updater (`zrh-safeboot` with
`board-tipoe`). The host name and the setup access point are
`zrh-t-internet-poe-xxxx`. CI builds it in the `lite` job; the artifact
**`tipoe-firmware`** has `zrh-tipoe-full.bin` (the whole 4 MB, at 0x0) and
its parts (`bootloader-tipoe.bin` 0x1000, `partitions-tipoe.bin` 0x8000,
`otadata-tipoe.bin` 0xE000, `zrh-safeboot-tipoe.bin` 0x10000,
`zrh-tipoe-app.bin` 0xF0000).

Install it through the download header (EN, IO0, U0TXD, U0RXD) with a
USB-UART adapter, IO0 held low across a reset, as on the T-ETH-Lite:
`esptool --chip esp32 -p PORT erase-flash`, then `write-flash 0x0
zrh-tipoe-full.bin`. The board has no button or LED the hub uses: the
console's `setup confirm` and `link confirm` stand in for the button.

## Questions for the first run

- Does Ethernet come up after a power-on and after a software restart
  (the T-ETH-Lite's RTL8201 with its power on GPIO12; the
  T-Internet-POE's LAN8720 with its clock out of GPIO17)? Does `net` show
  the link and an address?
- T-ETH-Lite: does the boot report say the VDD_SDIO strap or the eFuse
  decides, and does the board boot after a reset with Ethernet running
  (RESET button, a watchdog reset)? Does the hub find the PSRAM (`memory
  mode psram`)?
- Does the ZNP session start, and does `ncp bsl` reach the module's
  bootloader on the recommended lines? Does the radio keep running across
  a host reset with the pull-ups fitted?
- Does a radio update from the hub work end to end, and an update through
  the updater over Ethernet?
- With PoE: does the board boot and run from PoE alone?

## Sources

- Xinyuan-LilyGO/LilyGO-T-ETH-Series (commit 060292e3):
  `examples/*/utilities.h` (each board's Ethernet, TF card, LED, modem and
  shield pins), `esphome/*.yaml` (the T-ETH-Lite's, T-ETH-Lite S3's and
  T-ETH-ELite's Ethernet) and `README.md` (modules, flash, PSRAM, the
  USB2TTL wiring, IO0 as the T-ETH-Lite's clock input, its dark LINK LED).
- Xinyuan-LilyGO/LilyGO-T-ETH-Series (commit 499e2918): `schematic/`
  `T-ETH-Lite-ESP32.pdf`, `T-ETH-Lite-ESP32S3.pdf`, `T-ETH-ELite.pdf`,
  `T-Internet-POE V2.pdf`, `T_POE_Pro(Final).pdf`: header pins, LEDs,
  buttons, the PHYs' power and reset.
- Xinyuan-LilyGO/T-Internet-COM (commit f53f1c54): `Schematic/LAN8720.pdf`
  (its 2×15 header).
- Xinyuan-LilyGO/documentation (commit 1f254ccc): the T-ETH-Lite's and
  T-ETH-Lite S3's pinout images.
- xyzroe/XZG `src/const/hw.cpp` (commit dd742192): the "LilyZig" board
  (T-Internet-POE with ZigStar's CC2652 shield: TX 4, RX 36, reset 16,
  BSL 32). XZG's T-ETH-Lite ESP32 wiring came from xyzroe directly; it is
  not in a published XZG commit.
- Koenkk's Z-Stack coordinator builds: the bootloader backdoor on DIO_15,
  active low.
