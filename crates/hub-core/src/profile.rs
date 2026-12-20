//! Board profiles: what a firmware needs to know about a host board (NCP
//! UART, NCP reset/loader lines, Ethernet, LED, button, console, flash and
//! PSRAM), as plain data checked on the host. The single source of the
//! pins of every board a firmware drives through a profile; the memory
//! limits of a boot still come from [`resources`](crate::resources).
//!
//! | Profile | Host | NCP | Uplink | Console | Flash / PSRAM |
//! |---|---|---|---|---|---|
//! | [`THREAD_BR`] | ESP32-S3 | ESP32-H2 | Wi-Fi (W5500 optional) | TinyUSB CDC | 8 MB (4 MB samples) / 2–8 MB |
//! | [`DONGLE_M`] | ESP32-D0WDR2-V3 | EFR32MG24 | IP101 RMII Ethernet, Wi-Fi | UART0 (CP2102N) | 16 MB / 2 MB |
//! | [`SLZB_06M`], [`SLZB_06MG24`] (untested) | classic ESP32 | EFR32MG21, EFR32MG24 (EZSP; `zrh-slzb06` is the SLZB-06M's) | LAN8720 RMII Ethernet, Wi-Fi | UART0 (USB bridge) | 16 MB / none |
//! | [`SLZB_06P7`], [`SLZB_06_CC2652P`] (untested, no image) | classic ESP32 | CC2652P7, CC2652P (ZNP) | LAN8720 RMII Ethernet, Wi-Fi | UART0 (USB bridge) | 16 MB / none |
//! | [`HMG01_PLUS`] (untested) | ESP32-WROOM-32 (D0WD-V3) | CC2652P7 (RF-BM-2652P4I, zigbee-rs ZRHP NCP) | LAN8720 RMII Ethernet, Wi-Fi | UART0 (CH340C) | 4 MB / none (lite edition) |
//! | [`ZBBRIDGE_PRO`] (field-tested) | ESP32-D0WD-V3 | CC2652P1F (SM-031, Z-Stack ZNP) | Wi-Fi | UART0 (header J3, no USB bridge) | 4 MB / 2 MB on GPIO18/GPIO5 (lite edition's `zrh-zbbp`) |
//! | [`AVATTO_GW90`] (field-tested) | ESP32-D0WDR2-V3 | CC2652P (Z-Stack ZNP) | LAN8720 RMII Ethernet (PoE), Wi-Fi | UART0 (USB bridge) | 16 MB / none usable (its in-package 2 MB PSRAM's chip select is the radio's reset line; `zrh-gw90`) |
//! | [`ZBBRIDGE_PR2`] | ESP32-S3 | ESP32-H2 | Wi-Fi | TinyUSB CDC (the USB-C port) | 16 MB / 8 MB octal (`zrh-pr2`) |
//! | [`ZB_GW03`] (field-tested) | ESP32-D0WDQ6-V3 | EFR32MG21 (CoolKit SM-011, EmberZNet ≥ 7.4 NCP) | LAN8720 RMII Ethernet, Wi-Fi | UART0 (debug pads, no USB bridge) | 4 MB / none (lite edition's `zrh-gw03`) |
//! | [`S3_MG21`] (untested, no image) | ESP32-S3 | EFR32MG21 (Ebyte E104, EZSP) | Wi-Fi | UART0 (CH340C) | 4 MB / 2 MB quad |
//! | [`S3_MG21_USJ`] (field-tested) | ESP32-S3 | EFR32MG21 (Ebyte E104, EZSP; the S3-MG21's harness) | Wi-Fi | USB-Serial-JTAG (the Super Mini's USB-C; the V5LAN rev1.1S has no CH340C) | 4 MB / 2 MB quad (`zrh-s3-mg21-usj`) |
//! | [`T_ETH_LITE`] (untested) | ESP32-WROVER-E (D0WD-V3) | an external CC2652 module (Z-Stack ZNP) | RTL8201 RMII Ethernet (PoE shield), Wi-Fi | UART0 (header, no USB bridge) | 16 MB / 8 MB quad on GPIO16/17 (`zrh-teth`, built in CI, not released) |
//! | [`T_ETH_LITE_S3`] (untested, no image) | ESP32-S3-WROOM-1 | an external CC2652 module (ZNP; suggested wiring) | W5500 SPI Ethernet (not driven), Wi-Fi | UART0 (header) | 16 MB / 8 MB octal |
//! | [`T_ETH_ELITE`] (untested, no image) | ESP32-S3-WROOM-1 | an external CC2652 module (ZNP) on the 40-pin header | W5500 SPI Ethernet without a reset line (not driven), PoE, Wi-Fi | UART0 (header) | 16 MB / 8 MB octal |
//! | [`T_INTERNET_POE`] (untested) | ESP32-WROOM-32E | an external CC2652 module (ZNP; XZG's LilyZig wiring) | LAN8720 RMII Ethernet (PoE), Wi-Fi | UART0 (download header) | 4 MB / none (lite edition's `zrh-tipoe`, built in CI, not released) |
//! | [`T_POE_PRO`], [`T_INTERNET_COM`] (untested, no image) | ESP32-WROVER(-E) | an external CC2652 module (ZNP) on the TFT / TF lines | LAN8720 RMII Ethernet, its clock out on GPIO0 (PoE on the T-POE-Pro), Wi-Fi | UART0 | 16 MB / 8 MB quad |
//! | [`DONGLE_MP10`] (untested) | ESP32-S3R8 | CC2674P10 (Z-Stack ZNP) | WCH CH390 SPI Ethernet (PoE), Wi-Fi | USB-Serial-JTAG (the USB-C port) | 16 MB / 8 MB octal (`zrh-mp10`) |
//!
//! Sources: [`board`](crate::board) for the Thread BR board (`firmware/hub`
//! still uses those constants directly). SONOFF Dongle Max (Dongle-M): the
//! GPIO table of SONOFF's guide "Running ESPHome firmware on Dongle-M"
//! (dongle.sonoff.tech, MG24 UART/reset/bootloader, RGB LED, button,
//! Ethernet MDC/MDIO/REF_CLK) and its ESPHome configuration (IP101, PHY
//! address 1, `CLK_EXT_IN` on GPIO0, PHY power on GPIO5, MG24 UART at
//! 115 200, bootloader entry = GPIO12 high across a GPIO15 reset pulse of
//! 100 ms); the classic ESP32's fixed RMII data pins (ESP32 TRM, EMAC); the
//! D0WDR2-V3 in-package PSRAM pins (ESP-IDF v5.5.1
//! `esp_psram_impl_quad.c`: CLK GPIO6, CS GPIO16); the unit's eFuses read
//! with hwlab `esprom` (flash on GPIO6–11, VDD_SDIO from the GPIO12 strap).
//! SMLIGHT SLZB-06 family: xyzroe/XZG `src/const/hw.cpp` (board
//! "SLZB-06": LAN8720 at address 1, PHY power GPIO16, MDC 23, MDIO 18,
//! `ETH_CLOCK_GPIO0_IN`; radio TX 17, RX 5, reset 33, BSL 32; button 35
//! idle high; UART switch GPIO4, driven low for the ESP32) and `main.cpp`
//! (the switch's level); not checked on a unit. HamGeek HMG-01 Plus (the
//! ZigStar UZG-01 design): XZG boards "HG POE Plus" / "UZG-01" (Ethernet
//! config 2: LAN8720 at address 0, power GPIO5, MDC 23, MDIO 18,
//! `ETH_CLOCK_GPIO17_OUT`; radio config 0: TX 4, RX 36, reset 16, BSL 32;
//! "mist" config 1: button 35 pressed low, UART switch 33 driven low,
//! mode LED 12 and power LED 14 active high), the radio side from
//! zigbee-rs `products/cc26x2-ncp` (variant `rf-bm-2652p4i`: UART DIO12/13
//! at 115 200, BSL DIO15 active low) and the friend's unit (PCB "HMG01
//! PLUS CC2652P7 V1.5", ESP32-D0WD-V3 rev v3.1, no PSRAM); the pins are
//! not checked on a unit. SONOFF Zigbee Bridge Pro (ZBBridge-P, board
//! V1.1): Tasmota's template "Sonoff Zigbee Pro" (`Sonoff_ZBPro.autoconf`
//! in Tasmota's `tools/fw_SonoffZigbeeBridgePro_cc2652`, decoded on
//! templates.blakadder.com/sonoff_ZBBridge-P.html: Zigbee Tx GPIO19, Rx
//! GPIO23, Rst 1 GPIO15, Rst 2 GPIO22, LedLink_i GPIO2, Led_i 1 GPIO21,
//! Buzzer GPIO4, "I2C" SDA GPIO25 / SCL GPIO26, Button 1 GPIO27) and
//! Tasmota's `cc2652_flasher.be` ("Rx=23 Tx=19 Rst-1=15 Rst-2=22"; the
//! radio's ROM bootloader entered by a reset with DIO_8 low, the CCFG
//! value `sonoff_zb_pro_flasher.be` checks); the ESP-PSRAM16H on GPIO18
//! (CS) and GPIO5 (CLK), not ESP-IDF's GPIO16/17 (Tasmota's
//! `platformio_tasmota_env32.ini`, env `tasmota32-zbbrdgpro`:
//! `CONFIG_D0WD_PSRAM_CLK_IO=5`, `CONFIG_D0WD_PSRAM_CS_IO=18`); the
//! LEDs' colours, the RTC (a DS1302-type 3-wire chip on GPIO14/25/26, not
//! I2C) and the stock radio firmware from Tasmota discussion #14419; the
//! chips from the tester's photos. Not run on a unit. AVATTO GW90-TI (the
//! UZG-01 design's pins on 16 MB flash): the vendor's open firmware,
//! AVATTO-smart/avatto-gw90-firmware `src/config.h` (LAN8720 at address 0,
//! MDC 23, MDIO 18, `ETH_CLOCK_GPIO17_OUT`, the PHY's reset GPIO5; radio
//! RX 36, TX 4, reset 16, BSL 32 with `NEED_BSL_PIN` 15 and level 0;
//! button 35; `MODE_SWITCH` 33; `LED_USB` (red) 12, `LED_PWR` (blue) 14)
//! and `src/main.cpp` (`setup()`: reset and BSL lines idle high, the
//! switch driven low for the radio's UART on the ESP32, the button read
//! pressed low without a pull-up, the blue LED on when high; `initLan()`:
//! GPIO5 low then high right before `ETH.begin()`), and yoziru's fork's
//! `ARCHITECTURE.md` (ESP32-D0WDR2-V3 read from its eFuses, PSRAM left
//! off for the radio's reset line, the stock 16 MB table); the in-package
//! PSRAM's chip select GPIO16 from ESP-IDF v5.5.1 `esp_psram_impl_quad.c`
//! (`D0WDR2_V3_PSRAM_CS_IO`); the owner's esptool report (D0WDR2-V3 rev
//! v3.1, 16 MB) and the stock image's headers (DIO, 40 MHz, 16 MB). Not
//! run on a unit. SONOFF Zigbee Bridge Pro Gen2 (ZBBridge-PR2): the
//! registers of a unit running the stock firmware (`board::pr2`, read
//! through its USB-Serial-JTAG), its flash and eFuses read the same way.
//! eWeLink ZB-GW03 (EACHEN ZbBridge Pro Ethernet, board ZB-GW03-V1.2):
//! Tasmota's template "ZB-GW03-V1.2" (templates.blakadder.com/ewelink_ZB-GW03,
//! byte for byte the template of a unit's Tasmota 9.5.0.8 settings: Zigbee
//! Tx GPIO2, Rx GPIO4, Rst 1 GPIO13, Rst 2 GPIO12, Led_i 1 GPIO14, LedLink
//! GPIO15, ETH POWER GPIO16, ETH MDIO GPIO18, ETH MDC GPIO23, I2C SCL
//! GPIO32 / SDA GPIO33, Button 1 GPIO34) with its Ethernet settings (LAN8720,
//! address 1, `ETH_CLOCK_GPIO17_OUT`); Tasmota 9.5.0's EFR32 flasher
//! (`xdrv_23_zigbee_9a_upload.ino`: Rst 2 low across a 100 ms Rst 1 pulse
//! enters the Gecko bootloader, both idle high); syssi/esphome-zb-gw03
//! (`packages/core.yaml`: GPIO13 the SM-011's nRST, GPIO12 its PA00, both
//! inverted; `green_led.yaml`: GPIO14 inverted); the module from
//! xsp1989/zigbeeFirmware (`ZigbeeBridge_SM-011-signed`: EFR32MG21A020F768IM32,
//! TX PB01, RX PB00, CTS/RTS PD03/PD04 unused, Gecko Bootloader 1.9.1 that
//! takes signed and encrypted images only, `ncp-uart-sw` at 115 200 with
//! XON/XOFF); the owner's esptool report (ESP32-D0WDQ6-V3 rev v3.0, 4 MB
//! Zbit flash, no PSRAM). Not run on a unit. LilyGO T-ETH-Lite (ESP32 and
//! ESP32-S3 models) and the rest of LilyGO's T-ETH series (T-ETH-ELite,
//! T-Internet-POE, T-POE-Pro, T-Internet-COM): Xinyuan-LilyGO/LilyGO-T-ETH-Series
//! `utilities.h` (Ethernet, TF card, LEDs), its ESPHome files, its
//! schematics (header pins) and LilyGO's pinout images; none has a Zigbee
//! radio, and each external CC2652's wiring is the hub's recommendation
//! (header pins clear of Ethernet, PSRAM, the TF card, the LEDs and
//! buttons, reset and BSL off the strapping pins; the T-Internet-POE's is
//! XZG's LilyZig wiring; docs/lilygo-t-eth.md). Not run on a unit. SONOFF
//! Dongle Max CC2674P10 (Dongle-MP10): the GPIO table and the ESPHome
//! configurations of SONOFF's guide "Running ESPHome firmware on
//! Dongle-MP10" (dongle.sonoff.tech: the radio's UART RX 18 / TX 17 at
//! 115 200, reset 21 and bootloader 16 both active low, the RGB LED on
//! 10/11/12, the button on GPIO0, the CH390 on SPI with MOSI 41, MISO 39,
//! CS 2, CLK 42 and its interrupt on 38) and SONOFF's stock image 2.0.0
//! (its partition table and image headers: 16 MB, DIO 80 MHz) and ZNP
//! build for the board (the CCFG's backdoor: DIO_15 active low;
//! docs/sonoff-dongle-mp10.md). Not run on a unit.

use core::fmt;

/// Host SoC.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostChip {
    /// Classic ESP32 (Xtensa LX6).
    Esp32,
    /// ESP32-S3 (Xtensa LX7).
    Esp32S3,
}

impl HostChip {
    /// Strapping pins sampled at reset.
    pub const fn strapping_pins(self) -> &'static [u8] {
        match self {
            HostChip::Esp32 => &[0, 2, 5, 12, 15],
            HostChip::Esp32S3 => &[0, 3, 45, 46],
        }
    }

    /// Pins the firmware must never touch: SPI flash and quad PSRAM. On the
    /// ESP32 that is GPIO6–11 plus GPIO16, the chip select of the
    /// D0WDR2-V3's in-package PSRAM (its clock shares GPIO6); a board
    /// without PSRAM may use GPIO16, one whose PSRAM chip has other pins
    /// loses those instead ([`BoardProfile::is_reserved`],
    /// [`Memory::psram_pins`]).
    pub const fn reserved_pins(self) -> &'static [u8] {
        match self {
            HostChip::Esp32 => &[6, 7, 8, 9, 10, 11, 16],
            HostChip::Esp32S3 => &[26, 27, 28, 29, 30, 31, 32],
        }
    }

    /// UART0's default TX and RX pins: the console when it is
    /// [`Console::Uart0`] (and the ROM loader's port).
    pub const fn uart0_pins(self) -> [u8; 2] {
        match self {
            HostChip::Esp32 => [1, 3],
            HostChip::Esp32S3 => [43, 44],
        }
    }

    /// Whether `gpio` exists and can drive an output.
    pub const fn is_output_capable(self, gpio: u8) -> bool {
        match self {
            // GPIO34–39 are input only.
            HostChip::Esp32 => matches!(gpio, 0..=5 | 12..=19 | 21..=23 | 25..=27 | 32 | 33),
            HostChip::Esp32S3 => matches!(gpio, 0..=21 | 33..=48),
        }
    }

    /// Whether `gpio` exists as an input.
    pub const fn is_input_capable(self, gpio: u8) -> bool {
        match self {
            HostChip::Esp32 => self.is_output_capable(gpio) || matches!(gpio, 34..=39),
            HostChip::Esp32S3 => self.is_output_capable(gpio),
        }
    }

    /// Whether `gpio` has internal pull-up and pull-down resistors: the
    /// ESP32's input-only GPIO34–39 have none (ESP-IDF's `gpio_pullup_en`
    /// refuses them with an error), so a line there is pulled on the board
    /// (the HMG-01 Plus's radio RX on GPIO36, its button on GPIO35).
    pub const fn has_pulls(self, gpio: u8) -> bool {
        self.is_output_capable(gpio)
    }

    /// ESP-IDF target name.
    pub const fn idf_target(self) -> &'static str {
        match self {
            HostChip::Esp32 => "esp32",
            HostChip::Esp32S3 => "esp32s3",
        }
    }
}

/// NCP SoC. The chip does not select the coordinator protocol: an
/// EFR32MG24 with stock EmberZNet speaks EZSP, a zigbee-rs NCP ZRHP.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NcpChip {
    /// ESP32-H2 (zigbee-rs `esp32-zigbee-ncp`).
    Esp32H2,
    /// Silicon Labs EFR32MG24.
    Efr32Mg24,
    /// Silicon Labs EFR32MG21 (64 KB RAM: EmberZNet only).
    Efr32Mg21,
    /// TI CC2652P/P7 (Z-Stack ZNP).
    Cc2652,
    /// TI CC2674P10 (Z-Stack ZNP; a CC13x4/CC26x4: its ROM bootloader's
    /// memory map is another, `tibsl::Family::Cc26x4`).
    Cc2674,
}

impl NcpChip {
    /// A TI radio's family (`None`: not a TI radio).
    pub const fn ti_family(self) -> Option<crate::tibsl::Family> {
        match self {
            NcpChip::Cc2652 => Some(crate::tibsl::Family::Cc26x2),
            NcpChip::Cc2674 => Some(crate::tibsl::Family::Cc26x4),
            NcpChip::Esp32H2 | NcpChip::Efr32Mg24 | NcpChip::Efr32Mg21 => None,
        }
    }
}

/// A host output driving a line of the board.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Output {
    /// GPIO number.
    pub gpio: u8,
    /// The line's active level is high.
    pub active_high: bool,
    /// Drive only the active-low level and float otherwise (the target has
    /// its own pull-up), so the host never fights the target's level.
    pub open_drain: bool,
}

impl Output {
    /// Push-pull, active high.
    pub const fn high(gpio: u8) -> Self {
        Self { gpio, active_high: true, open_drain: false }
    }
    /// Push-pull, active low.
    pub const fn low(gpio: u8) -> Self {
        Self { gpio, active_high: false, open_drain: false }
    }
    /// Open drain, active low.
    pub const fn low_od(gpio: u8) -> Self {
        Self { gpio, active_high: false, open_drain: true }
    }
    /// The pin level for "asserted" or "released".
    pub const fn level(&self, asserted: bool) -> bool {
        asserted == self.active_high
    }
}

/// A host input (button).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Input {
    /// GPIO number.
    pub gpio: u8,
    /// Pressed reads low.
    pub active_low: bool,
    /// Enable the internal pull-up (GPIO34–39 on the ESP32 have none; the
    /// board must pull them).
    pub pull_up: bool,
}

/// One UART line setting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LineSpec {
    /// Bit rate.
    pub baud: u32,
    /// RTS/CTS.
    pub flow: bool,
}

/// The NCP UART on the host side.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NcpUart {
    /// Host UART peripheral.
    pub port: u8,
    /// Host TX → NCP RX.
    pub tx: u8,
    /// Host RX ← NCP TX.
    pub rx: u8,
    /// Host RTS → NCP CTS, if wired.
    pub rts: Option<u8>,
    /// Host CTS ← NCP RTS, if wired.
    pub cts: Option<u8>,
    /// First line setting.
    pub line: LineSpec,
    /// Tried after [`NcpUart::line`] when no session comes up.
    pub fallback: Option<LineSpec>,
    /// Switched to with `SYS_SET_UART` once a session is up on a line the
    /// NCP reports RTS/CTS on (ZRHP 7.1: both sides revert when the new
    /// rate does not work; the NCP restarts at its own default).
    pub boost: Option<LineSpec>,
    /// The protocol of the radio firmware `line`, `fallback` and `boost`
    /// are for (the board's stock firmware, or the one its images expect).
    pub protocol: Protocol,
    /// Another radio firmware the board runs at other rates: the Dongle
    /// Max's MG24 with the zigbee-rs ZRHP NCP (460 800, then 115 200)
    /// instead of SONOFF's EmberZNet (115 200). Runtime overrides
    /// ([`BoardProfile::apply`]) change the board's own rates only.
    pub other: Option<NcpLink>,
}

/// The host protocol a radio firmware speaks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Protocol {
    /// EmberZNet NCP (EZSP over ASH).
    Ezsp,
    /// The zigbee-rs NCP (ZRHP).
    Zrhp,
    /// Z-Stack ZNP (MT).
    Znp,
}

/// One radio firmware's line settings ([`NcpUart::other`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NcpLink {
    /// The firmware's protocol.
    pub protocol: Protocol,
    /// First line setting.
    pub line: LineSpec,
    /// Tried after `line`.
    pub fallback: Option<LineSpec>,
    /// Switched to with `SYS_SET_UART` (ZRHP).
    pub boost: Option<LineSpec>,
}

impl NcpUart {
    /// The line settings to try, in order.
    pub fn lines(&self) -> impl Iterator<Item = LineSpec> + '_ {
        core::iter::once(self.line).chain(self.fallback)
    }

    /// The line settings of the radio firmware speaking `protocol`: the
    /// other firmware's ([`NcpUart::other`]) when it is that one, else the
    /// board's own.
    pub fn link(&self, protocol: Protocol) -> NcpLink {
        match self.other {
            Some(o) if o.protocol == protocol => o,
            _ => NcpLink { protocol, line: self.line, fallback: self.fallback, boost: self.boost },
        }
    }

    /// The first line setting of the radio firmware speaking `protocol`
    /// (the rate its backend starts at).
    pub fn line_for(&self, protocol: Protocol) -> LineSpec {
        self.link(protocol).line
    }

    /// [`NcpUart::lines`] for the radio firmware speaking `protocol`.
    pub fn lines_for(&self, protocol: Protocol) -> impl Iterator<Item = LineSpec> {
        let l = self.link(protocol);
        core::iter::once(l.line).chain(l.fallback)
    }
    /// Whether RTS/CTS can be used at all.
    pub const fn flow_wired(&self) -> bool {
        self.rts.is_some() && self.cts.is_some()
    }
}

/// How the host gets the NCP into a serial loader.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NcpLoader {
    /// ESP ROM serial loader: `boot` held during the reset release
    /// (ESP32-H2 GPIO9 strap).
    EspRom {
        /// BOOT strap line.
        boot: Output,
        /// BOOT stays asserted this long after the reset release.
        hold_ms: u32,
    },
    /// Silicon Labs Gecko bootloader (UART XMODEM menu): `boot` asserted,
    /// reset pulse, `boot` released after `release_ms`.
    GeckoUart {
        /// Bootloader entry line.
        boot: Output,
        /// Bootloader UART rate (fixed in the bootloader image).
        baud: u32,
        /// `boot` asserted this long before the reset pulse.
        setup_ms: u32,
        /// `boot` released this long after the reset release.
        release_ms: u32,
        /// The stock bootloader takes only images its vendor signed and
        /// encrypted (the ZB-GW03's CoolKit SM-011; one reflashed over SWD
        /// with an open bootloader takes plain images too:
        /// `hub_core::gecko::gbl::Policy::sm011`, `hub_core::gecko::Takes`);
        /// `false`: plain GBLs (the MG24's; an EFR32MG21's on the Egony
        /// S3-MG21: `Policy::mg21`).
        sealed: bool,
    },
    /// TI CC13xx/CC26xx ROM serial bootloader: `boot` (the pin the
    /// radio's CCFG names as the bootloader backdoor: `dio`, DIO15 on the
    /// RF-BM-2652P4I, DIO8 on the Zigbee Bridge Pro's SM-031) asserted
    /// across a reset pulse and released `hold_ms` after the reset
    /// release; the ROM bootloader then auto-detects the rate on its UART
    /// (the NCP UART's pins). A radio image's CCFG must keep that pin and
    /// `boot`'s active level ([`crate::tibsl::Plan::check`]).
    TiRom {
        /// Bootloader backdoor line.
        boot: Output,
        /// The radio's DIO the backdoor line reaches.
        dio: u8,
        /// `boot` stays asserted this long after the reset release.
        hold_ms: u32,
    },
}

/// NCP reset and loader lines.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NcpControl {
    /// Reset line (active level = in reset).
    pub reset: Option<Output>,
    /// Reset pulse length.
    pub reset_ms: u32,
    /// Serial loader.
    pub loader: NcpLoader,
}

impl NcpControl {
    /// The TI ROM bootloader's backdoor as a radio image's CCFG must name
    /// it (`None`: another loader).
    pub const fn ti_backdoor(&self) -> Option<crate::tibsl::Backdoor> {
        match self.loader {
            NcpLoader::TiRom { boot, dio, .. } => Some(crate::tibsl::Backdoor { dio, active_high: boot.active_high }),
            _ => None,
        }
    }

    /// The loader's entry line.
    pub const fn boot(&self) -> Output {
        match self.loader {
            NcpLoader::EspRom { boot, .. } | NcpLoader::GeckoUart { boot, .. } | NcpLoader::TiRom { boot, .. } => boot,
        }
    }
}

/// Ethernet PHY.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phy {
    /// IC Plus IP101GA/GRI.
    Ip101,
    /// Microchip LAN8720A.
    Lan8720,
    /// Realtek RTL8201F (LilyGO T-ETH-Lite).
    Rtl8201,
}

/// The RMII 50 MHz reference clock.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RmiiClock {
    /// From the board's oscillator into GPIO0 (ESP-IDF `EMAC_CLK_EXT_IN`).
    InGpio0,
    /// From the ESP32's APLL, inverted, out on GPIO17 into the PHY's
    /// REF_CLK (`EMAC_CLK_OUT_180_GPIO`, Arduino `ETH_CLOCK_GPIO17_OUT`).
    OutGpio17,
    /// From the ESP32's APLL out on GPIO0 (`EMAC_APPL_CLK_OUT_GPIO`,
    /// Arduino `ETH_CLOCK_GPIO0_OUT`: the LilyGO T-POE-Pro and
    /// T-Internet-COM).
    OutGpio0,
}

impl RmiiClock {
    /// The clock's GPIO and whether the host drives it.
    pub const fn pin(self) -> (u8, bool) {
        match self {
            RmiiClock::InGpio0 => (0, false),
            RmiiClock::OutGpio17 => (17, true),
            RmiiClock::OutGpio0 => (0, true),
        }
    }
}

/// Ethernet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ethernet {
    /// None: Wi-Fi only.
    None,
    /// Classic ESP32 internal EMAC over RMII; data pins [`RMII_DATA_PINS`].
    Rmii {
        /// PHY.
        phy: Phy,
        /// MDC.
        mdc: u8,
        /// MDIO.
        mdio: u8,
        /// 50 MHz reference clock.
        clock: RmiiClock,
        /// PHY (and oscillator) power, asserted before the EMAC starts.
        power: Option<Output>,
        /// The PHY's reset input (nRST, active low) where the board drives
        /// it: pulsed before the EMAC starts, then again by ESP-IDF's PHY
        /// driver (`reset_gpio_num`) once the EMAC drives the RMII clock, so
        /// a PHY clocked from the ESP32 leaves reset with its clock running.
        /// Never a power line: a pulse there would stop the PHY's oscillator.
        reset: Option<Output>,
        /// PHY MDIO address.
        phy_addr: u8,
    },
    /// W5500 on SPI (Thread BR daughter board, not driven by any firmware
    /// yet): SCLK, MOSI, MISO, CS, INT, RESET.
    W5500 {
        /// Pins.
        pins: [u8; 6],
    },
    /// W5500 on SPI whose RSTn the host does not drive (the LilyGO
    /// T-ETH-ELite: its reset resistor is not fitted): SCLK, MOSI, MISO,
    /// CS, INT.
    W5500NoReset {
        /// Pins.
        pins: [u8; 5],
    },
    /// WCH CH390 (MAC and PHY) on SPI, its reset not wired to the host (the
    /// SONOFF Dongle-MP10): SCLK, MOSI, MISO, CS, INT. Driven by the
    /// gateway firmware with the feature `eth-ch390` (`zrh-mp10`).
    Ch390 {
        /// Pins.
        pins: [u8; 5],
    },
}

impl Ethernet {
    /// The SPI Ethernet's pins (SCLK, MOSI, MISO, CS, INT), if it is one.
    pub const fn spi_pins(&self) -> Option<[u8; 5]> {
        match *self {
            Ethernet::W5500 { pins: [sclk, mosi, miso, cs, int, _] } => Some([sclk, mosi, miso, cs, int]),
            Ethernet::W5500NoReset { pins } | Ethernet::Ch390 { pins } => Some(pins),
            Ethernet::None | Ethernet::Rmii { .. } => None,
        }
    }
}

/// ESP-IDF's eFuse package id of the ESP32-D0WDR2-V3
/// (`EFUSE_RD_CHIP_VER_PKG_ESP32D0WDR2V3`, `esp_efuse_get_pkg_ver`).
pub const PKG_ESP32_D0WDR2_V3: u32 = 7;

/// The chip select of the ESP32-D0WDR2-V3's in-package PSRAM (ESP-IDF
/// v5.5.1 `esp_psram_impl_quad.c`, `D0WDR2_V3_PSRAM_CS_IO`); its clock is
/// the flash's (GPIO6) and its data lines are the flash's.
pub const D0WDR2_V3_PSRAM_CS: u8 = 16;

/// Fixed RMII data pins of the classic ESP32 EMAC: TXD0 19, TX_EN 21,
/// TXD1 22, RXD0 25, RXD1 26, CRS_DV 27.
pub const RMII_DATA_PINS: [u8; 6] = [19, 21, 22, 25, 26, 27];

/// Status LED.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Led {
    /// None the firmware drives.
    None,
    /// Discrete RGB LED, one GPIO per colour (PWM capable).
    Rgb {
        /// Red, green, blue.
        rgb: [Output; 3],
    },
    /// One single-colour LED: the state as blink patterns.
    Single {
        /// The LED.
        led: Output,
    },
    /// Two single-colour LEDs: one for the network and the hub, one for the
    /// Zigbee network (the ZBBridge-PR2's "Wi-Fi" and "Zigbee" LEDs).
    Pair {
        /// The network's and the hub's LED.
        network: Output,
        /// The Zigbee network's LED.
        zigbee: Output,
    },
}

/// The host's side of a 4-wire PTA (packet traffic arbitration) link to
/// the NCP radio, the host leading (ZRHP spec 11.5): the NCP raises
/// `request` and `priority`, the host answers on `grant` and signals its
/// own transmissions on `tx_line`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PtaLines {
    /// NCP → host: the radio wants the air.
    pub request: u8,
    /// NCP → host: its request is a priority one.
    pub priority: u8,
    /// Host → NCP: the air is the radio's.
    pub grant: u8,
    /// Host → NCP: the host's Wi-Fi transmits.
    pub tx_line: u8,
}

/// PTA between the host's Wi-Fi and the NCP radio: wiring (a hardware fact)
/// and use (a firmware decision) kept apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pta {
    /// The lines, when the board wires them (`None`: no PTA).
    pub lines: Option<PtaLines>,
    /// The firmware may drive them (never without `lines`; no shipped
    /// board enables PTA yet).
    pub enabled: bool,
}

impl Pta {
    /// No PTA lines.
    pub const NONE: Pta = Pta { lines: None, enabled: false };

    /// Whether the board wires the four lines.
    pub const fn wired(&self) -> bool {
        self.lines.is_some()
    }
}

/// Firmware console.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Console {
    /// UART0 (on the Dongle-M behind the CP2102N USB bridge).
    Uart0,
    /// TinyUSB CDC-ACM 1 (the Thread BR firmware's console).
    TinyUsbCdc,
    /// The ESP32-S3's USB-Serial-JTAG (its USB D-/D+ on GPIO19/20): the
    /// board's only USB port (the SONOFF Dongle-MP10), the ROM loader's too.
    UsbSerialJtag,
}

/// Partition table a board's firmware runs with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FlashLayout {
    /// The 4 MB safeboot layout (`firmware/hub/partitions-4mb.csv`).
    Safeboot4,
    /// The 8 MB safeboot layout (`firmware/hub/partitions-8mb.csv`).
    Safeboot8,
    /// SONOFF's stock 16 MB table of the Dongle-M, never changed
    /// (`firmware/donglem/partitions.csv`): the stock application in
    /// `ota_0`, the hub in `ota_1` (6 MiB each); the hub's data go into
    /// the `files` region once claimed ([`dongle_files`](crate::layout::dongle_files)).
    DongleStock16,
    /// The hub's own 16 MB table for a classic ESP32 gateway
    /// (`firmware/slzb06/partitions.csv`): A/B app slots of 6 MiB and a
    /// `files` region with the Dongle-M's map, claimed blank at the first
    /// boot.
    Gateway16,
    /// The lite edition's 4 MB tables (`hub_core::layout::lite`): one app
    /// slot of 2 880 KiB at 0xF0000 and `hubdata` of 256 KiB; the install
    /// table `firmware/lite/partitions-safeboot.csv` has the updater
    /// (`firmware/safeboot`) at 0x10000, which 0.5.0's interim
    /// `partitions.csv` left free (its app slot at the same place).
    Lite4,
    /// The 16 MB safeboot table (`hub_core::layout::safeboot16`): the
    /// classic ESP32 gateways' (`firmware/gw90/partitions.csv`) and the
    /// ZBBridge-PR2's S3 (`firmware/hub/partitions-16mb.csv`), the same:
    /// the updater (`firmware/safeboot`) 1 984 KiB at 0x10000, one 6 MiB
    /// app slot at 0x200000 and `hubdata` of 8 MiB at 0x800000 (the
    /// gateways' 1 920 KiB map, then the Zigbee OTA image store).
    Safeboot16,
}

/// Memory of the host module.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Memory {
    /// Flash size.
    pub flash: u32,
    /// PSRAM size (0: none).
    pub psram: u32,
    /// The PSRAM's chip select and clock on a classic ESP32-D0WD with an
    /// external PSRAM chip, as its image's ESP-IDF build names them
    /// (`CONFIG_D0WD_PSRAM_CS_IO`, `CONFIG_D0WD_PSRAM_CLK_IO`; ESP-IDF's
    /// defaults GPIO16 and GPIO17, the Zigbee Bridge Pro's GPIO18 and
    /// GPIO5). `None`: the D0WDR2-V3's in-package PSRAM (chip select
    /// GPIO16, the clock on the flash's GPIO6), or no PSRAM.
    pub psram_pins: Option<[u8; 2]>,
    /// Partition table of the board's product image.
    pub layout: FlashLayout,
}

/// One host board.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BoardProfile {
    /// Short id (`thread-br`, `dongle-m`).
    pub id: &'static str,
    /// Human-readable name.
    pub name: &'static str,
    /// Host SoC.
    pub host: HostChip,
    /// NCP SoC.
    pub ncp: NcpChip,
    /// NCP UART.
    pub uart: NcpUart,
    /// NCP reset and loader lines.
    pub control: NcpControl,
    /// Ethernet.
    pub ethernet: Ethernet,
    /// Status LED.
    pub led: Led,
    /// User button.
    pub button: Option<Input>,
    /// Console.
    pub console: Console,
    /// Flash and PSRAM.
    pub memory: Memory,
    /// 4-wire PTA between host Wi-Fi and the NCP radio: the lines, if the
    /// board has them, and whether the firmware may use them.
    pub pta: Pta,
    /// A switch that connects the NCP's UART to the host or to the board's
    /// USB bridge: asserted from the first instructions (the host's).
    pub uart_mux: Option<Output>,
    /// A buzzer: driven to its inactive level from the first instructions
    /// and never sounded.
    pub buzzer: Option<Output>,
    /// Not run on a unit yet: pins from vendor sources only.
    pub untested: bool,
}

const MIB: u32 = 1024 * 1024;

// The board constants (THREAD_BR, DONGLE_M, SLZB_06M, SLZB_06MG24,
// SLZB_06P7, SLZB_06_CC2652P, HMG01_PLUS, ZBBRIDGE_PRO, AVATTO_GW90,
// ZBBRIDGE_PR2, ZB_GW03, S3_MG21, S3_MG21_USJ, DONGLE_MP10, …), generated from the board
// registry: boards/boards/*.toml, `cargo run --bin boardc -- gen` (RFC 0001;
// CI fails when the file is stale). Each board file carries the sources and
// the reasons behind its pins.
include!("generated/profiles.rs");

/// All profiles.
// Sorted, one entry per line: additions from parallel pull requests merge
// without conflicts (CONTRIBUTING.md, "Registries and lists").
pub const ALL: &[&BoardProfile] = &[
    &AVATTO_GW90,
    &DONGLE_M,
    &DONGLE_MP10,
    &HMG01_PLUS,
    &S3_MG21,
    &S3_MG21_USJ,
    &SLZB_06M,
    &SLZB_06MG24,
    &SLZB_06P7,
    &SLZB_06_CC2652P,
    &THREAD_BR,
    &T_ETH_ELITE,
    &T_ETH_LITE,
    &T_ETH_LITE_S3,
    &T_INTERNET_COM,
    &T_INTERNET_POE,
    &T_POE_PRO,
    &ZBBRIDGE_PR2,
    &ZBBRIDGE_PRO,
    &ZB_GW03,
];

/// Look a profile up by [`BoardProfile::id`].
pub fn by_id(id: &str) -> Option<&'static BoardProfile> {
    ALL.iter().copied().find(|p| p.id == id)
}

/// A wiring problem found by [`BoardProfile::check`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Issue {
    /// Two functions share a GPIO.
    Conflict(u8),
    /// The GPIO is flash/PSRAM, or the console's (UART0 TX/RX, the S3's
    /// USB D-/D+).
    Reserved(u8),
    /// An output on an input-only or missing GPIO.
    NotOutput(u8),
    /// An input on a missing GPIO.
    NotInput(u8),
    /// Flow control on without RTS/CTS pins.
    FlowWithoutPins,
    /// The NCP UART is the console UART.
    ConsoleUart,
    /// The serial loader has no reset line.
    LoaderLines,
    /// PTA enabled on a board without the PTA lines.
    PtaWithoutLines,
    /// An internal pull-up asked for on a GPIO without one (ESP32
    /// GPIO34–39).
    NoPullUp(u8),
    /// The Ethernet PHY's reset on the ESP32-D0WDR2-V3's in-package PSRAM
    /// chip select ([`D0WDR2_V3_PSRAM_CS`]): ESP-IDF's PHY driver pulses it
    /// with a plain write, not with the flash bus idle
    /// ([`BoardProfile::psram_cs_line`]).
    PhyResetOnPsramCs(u8),
}

impl fmt::Display for Issue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Issue::Conflict(g) => write!(f, "GPIO{g} is used twice"),
            Issue::Reserved(g) => write!(f, "GPIO{g} belongs to flash/PSRAM or the console"),
            Issue::NotOutput(g) => write!(f, "GPIO{g} cannot drive an output"),
            Issue::NotInput(g) => write!(f, "GPIO{g} is not an input"),
            Issue::FlowWithoutPins => write!(f, "flow control needs both RTS and CTS"),
            Issue::ConsoleUart => write!(f, "the NCP UART is the console UART"),
            Issue::LoaderLines => write!(f, "the serial loader needs a reset line"),
            Issue::PtaWithoutLines => write!(f, "PTA enabled without the PTA lines"),
            Issue::NoPullUp(g) => write!(f, "GPIO{g} has no internal pull-up"),
            Issue::PhyResetOnPsramCs(g) => {
                write!(f, "GPIO{g} may be an in-package PSRAM's chip select: not the PHY's reset (ESP-IDF pulses it at any time)")
            }
        }
    }
}

/// A strapping pin the profile uses, with what goes wrong if it is not in
/// its default state at a host reset.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Strap {
    /// ESP32 MTDI (GPIO12): high at reset selects a 1.8 V VDD_SDIO and the
    /// 3.3 V flash and PSRAM do not work, unless an eFuse fixes the voltage.
    FlashVoltage(u8),
    /// GPIO0: low at reset enters the ROM download mode (on the Dongle-M
    /// also the RMII reference clock input).
    DownloadMode(u8),
    /// Boot-mode or log straps that only matter if the line is held in a
    /// non-default state at reset (ESP32 GPIO2/5/15, S3 GPIO3/45/46).
    Benign(u8),
}

/// Error of [`BoardProfile::apply`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OverrideError<'a> {
    /// Not `key=value`.
    Syntax(&'a str),
    /// Unknown key.
    Key(&'a str),
    /// Bad value.
    Value(&'a str),
    /// The result does not pass [`BoardProfile::check`].
    Wiring(Issue),
}

impl fmt::Display for OverrideError<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            OverrideError::Syntax(s) => write!(f, "expected key=value, got {s:?}"),
            OverrideError::Key(s) => write!(f, "unknown key {s:?} (tx rx rts cts reset reset_od baud flow fallback)"),
            OverrideError::Value(s) => write!(f, "bad value in {s:?}"),
            OverrideError::Wiring(i) => write!(f, "{i}"),
        }
    }
}

fn parse_gpio(v: &str) -> Option<Option<u8>> {
    match v {
        "none" | "-" => Some(None),
        _ => v.strip_prefix("gpio").unwrap_or(v).parse().ok().map(Some),
    }
}

fn parse_baud(v: &str) -> Option<u32> {
    v.parse().ok().filter(|b| (9_600..=3_000_000).contains(b))
}

impl BoardProfile {
    /// Every GPIO the profile uses, with whether it is driven.
    fn pins(&self, mut f: impl FnMut(u8, bool)) {
        f(self.uart.tx, true);
        f(self.uart.rx, false);
        if let Some(p) = self.uart.rts {
            f(p, true);
        }
        if let Some(p) = self.uart.cts {
            f(p, false);
        }
        if let Some(r) = self.control.reset {
            f(r.gpio, true);
        }
        f(self.control.boot().gpio, true);
        match self.ethernet {
            Ethernet::None => {}
            Ethernet::Rmii { mdc, mdio, clock, power, reset, .. } => {
                f(mdc, true);
                f(mdio, true);
                let (clk, driven) = clock.pin();
                f(clk, driven);
                for p in [power, reset].into_iter().flatten() {
                    f(p.gpio, true);
                }
                for p in RMII_DATA_PINS {
                    f(p, true);
                }
            }
            Ethernet::W5500 { pins } => {
                for (i, p) in pins.into_iter().enumerate() {
                    // MISO and INT are inputs.
                    f(p, !matches!(i, 2 | 4));
                }
            }
            Ethernet::W5500NoReset { pins } | Ethernet::Ch390 { pins } => {
                for (i, p) in pins.into_iter().enumerate() {
                    f(p, !matches!(i, 2 | 4));
                }
            }
        }
        match self.led {
            Led::None => {}
            Led::Rgb { rgb } => {
                for o in rgb {
                    f(o.gpio, true);
                }
            }
            Led::Single { led } => f(led.gpio, true),
            Led::Pair { network, zigbee } => {
                f(network.gpio, true);
                f(zigbee.gpio, true);
            }
        }
        if let Some(b) = self.button {
            f(b.gpio, false);
        }
        if let Some(m) = self.uart_mux {
            f(m.gpio, true);
        }
        if let Some(b) = self.buzzer {
            f(b.gpio, true);
        }
        // Wired PTA lines are taken whether or not the firmware uses them:
        // they reach the NCP's GPIOs.
        if let Some(l) = self.pta.lines {
            f(l.request, false);
            f(l.priority, false);
            f(l.grant, true);
            f(l.tx_line, true);
        }
    }

    /// The line the firmware drives that is also the chip select of the
    /// host's unused in-package PSRAM, on a chip of eFuse package `pkg`:
    /// GPIO16 of an ESP32-D0WDR2-V3 whose image does not use its PSRAM (the
    /// GW90-TI's radio reset). The PSRAM sits on the flash's clock and data
    /// lines: selected in the middle of a flash transfer, it may decode the
    /// rest as one of its read commands and drive a data line until it is
    /// deselected, so the firmware drives this line low only with the
    /// flash bus idle (`firmware/gateway` `lines::set_level`: the NCP's
    /// reset and loader lines, the UART switch, a PHY's power line, each
    /// latched at its idle level before it drives). [`Self::check`]
    /// refuses a PHY reset there, which ESP-IDF pulses itself. Selected
    /// between transfers it takes the next command, a flash DIO read
    /// (0xBB) or a write (`docs/avatto-gw90.md`), and drives nothing.
    pub fn psram_cs_line(&self, pkg: u32) -> Option<u8> {
        let mut driven = false;
        self.pins(|g, out| driven |= out && g == D0WDR2_V3_PSRAM_CS);
        (self.host == HostChip::Esp32 && pkg == PKG_ESP32_D0WDR2_V3 && self.memory.psram == 0 && driven).then_some(D0WDR2_V3_PSRAM_CS)
    }

    /// Whether `gpio` is flash or PSRAM ([`HostChip::reserved_pins`]); on
    /// a classic ESP32 without PSRAM GPIO16 is free, with a PSRAM chip of
    /// its own pins ([`Memory::psram_pins`]) those are reserved instead;
    /// an S3 with 8 MB of PSRAM or more (octal) loses GPIO33–37 too.
    pub fn is_reserved(&self, gpio: u8) -> bool {
        let psram = self.memory.psram > 0;
        match (self.host, self.memory.psram_pins) {
            (HostChip::Esp32, Some(pins)) if psram => pins.contains(&gpio) || (gpio != 16 && self.host.reserved_pins().contains(&gpio)),
            (HostChip::Esp32, _) if gpio == 16 => psram,
            // The S3's octal PSRAM (8 MB and more embedded) also takes GPIO33–37.
            (HostChip::Esp32S3, _) if self.memory.psram >= 8 * MIB && (33..=37).contains(&gpio) => true,
            _ => self.host.reserved_pins().contains(&gpio),
        }
    }

    /// Check the wiring against the host chip: conflicts, flash/PSRAM pins,
    /// pin capabilities, flow control and loader lines. Returns the first
    /// issue.
    pub fn check(&self) -> Result<(), Issue> {
        let mut seen = 0u64;
        let mut issue = None;
        // The console's pins: the S3's USB D-/D+, or UART0 TX/RX. An
        // override that took them would leave no console to undo it.
        let usb = self.host == HostChip::Esp32S3 && matches!(self.console, Console::TinyUsbCdc | Console::UsbSerialJtag);
        let uart0 = self.console == Console::Uart0;
        self.pins(|g, out| {
            if issue.is_some() {
                return;
            }
            let bit = 1u64 << (g & 63);
            issue = if g > 48 {
                Some(Issue::NotInput(g))
            } else if seen & bit != 0 {
                Some(Issue::Conflict(g))
            } else if self.is_reserved(g)
                || (usb && matches!(g, 19 | 20))
                || (uart0 && self.host.uart0_pins().contains(&g))
            {
                Some(Issue::Reserved(g))
            } else if out && !self.host.is_output_capable(g) {
                Some(Issue::NotOutput(g))
            } else if !out && !self.host.is_input_capable(g) {
                Some(Issue::NotInput(g))
            } else {
                None
            };
            seen |= bit;
        });
        if let Some(i) = issue {
            return Err(i);
        }
        let other = self.uart.other.iter().flat_map(|o| core::iter::once(o.line).chain(o.fallback).chain(o.boost));
        if self.uart.lines().chain(self.uart.boost).chain(other).any(|l| l.flow) && !self.uart.flow_wired() {
            return Err(Issue::FlowWithoutPins);
        }
        if self.console == Console::Uart0 && self.uart.port == 0 {
            return Err(Issue::ConsoleUart);
        }
        if self.control.reset.is_none() {
            return Err(Issue::LoaderLines);
        }
        if self.pta.enabled && !self.pta.wired() {
            return Err(Issue::PtaWithoutLines);
        }
        if let Some(b) = self.button
            && b.pull_up
            && !self.host.has_pulls(b.gpio)
        {
            return Err(Issue::NoPullUp(b.gpio));
        }
        if let Ethernet::Rmii { reset: Some(r), .. } = self.ethernet
            && self.host == HostChip::Esp32
            && r.gpio == D0WDR2_V3_PSRAM_CS
        {
            return Err(Issue::PhyResetOnPsramCs(r.gpio));
        }
        Ok(())
    }

    /// Strapping pins the profile uses (report them at boot; see
    /// [`Strap`]).
    pub fn straps(&self) -> impl Iterator<Item = Strap> + '_ {
        let mut out = [None; 24];
        let mut n = 0;
        self.pins(|g, driven| {
            if n < out.len() && self.host.strapping_pins().contains(&g) {
                out[n] = Some(match (self.host, g, driven) {
                    (HostChip::Esp32, 12, true) => Strap::FlashVoltage(g),
                    (_, 0, _) => Strap::DownloadMode(g),
                    _ => Strap::Benign(g),
                });
                n += 1;
            }
        });
        out.into_iter().flatten()
    }

    /// Apply overrides of the NCP wiring, `key=value` separated by spaces
    /// or commas: `tx`, `rx`, `rts`, `cts`, `reset` (GPIO or `none`),
    /// `reset_od` (0/1), `baud`, `flow` (0/1), `fallback` (baud or `none`),
    /// `boost` (baud with RTS/CTS, or `none`).
    /// The result must pass [`BoardProfile::check`]; on error the profile
    /// is unchanged.
    pub fn apply<'a>(&mut self, overrides: &'a str) -> Result<(), OverrideError<'a>> {
        let mut p = *self;
        for kv in overrides.split([' ', ',', '\n']).filter(|s| !s.is_empty()) {
            let (k, v) = kv.split_once('=').ok_or(OverrideError::Syntax(kv))?;
            let bad = OverrideError::Value(kv);
            let gpio = || parse_gpio(v).ok_or(bad);
            let flag = || match v {
                "0" | "off" | "false" => Ok(false),
                "1" | "on" | "true" => Ok(true),
                _ => Err(bad),
            };
            match k {
                "tx" => p.uart.tx = gpio()?.ok_or(bad)?,
                "rx" => p.uart.rx = gpio()?.ok_or(bad)?,
                "rts" => p.uart.rts = gpio()?,
                "cts" => p.uart.cts = gpio()?,
                "reset" => {
                    let od = p.control.reset.is_some_and(|r| r.open_drain);
                    p.control.reset = gpio()?.map(|g| Output { gpio: g, active_high: false, open_drain: od });
                }
                "reset_od" => {
                    let od = flag()?;
                    if let Some(r) = &mut p.control.reset {
                        r.open_drain = od;
                    }
                }
                "baud" => p.uart.line.baud = parse_baud(v).ok_or(bad)?,
                "flow" => p.uart.line.flow = flag()?,
                "fallback" => {
                    p.uart.fallback = match v {
                        "none" => None,
                        _ => Some(LineSpec { baud: parse_baud(v).ok_or(bad)?, flow: false }),
                    }
                }
                "boost" => {
                    p.uart.boost = match v {
                        "none" => None,
                        _ => Some(LineSpec { baud: parse_baud(v).ok_or(bad)?, flow: true }),
                    }
                }
                _ => return Err(OverrideError::Key(k)),
            }
        }
        p.check().map_err(OverrideError::Wiring)?;
        *self = p;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The S3 boards' profiles (generated from boards/) and the raw pins
    /// of `crate::board` the bridge firmware still drives directly: the same
    /// lines.
    #[test]
    fn s3_profiles_agree_with_the_raw_board_pins() {
        use crate::board as b;
        let p = THREAD_BR;
        assert_eq!((p.uart.tx, p.uart.rx), (b::UART_TX_TO_H2 as u8, b::UART_RX_FROM_H2 as u8));
        assert_eq!((p.uart.rts, p.uart.cts), (Some(b::reserved::R20_S3 as u8), Some(b::reserved::R19_S3 as u8)));
        assert_eq!((p.control.reset, p.control.reset_ms), (Some(Output::low_od(b::H2_EN as u8)), b::RESET_PULSE_MS));
        assert_eq!(p.control.loader, NcpLoader::EspRom { boot: Output::low_od(b::H2_BOOT as u8), hold_ms: b::BOOT_HOLD_MS });
        assert_eq!(p.uart.fallback, Some(LineSpec { baud: b::DEFAULT_BAUD, flow: false }));
        assert_eq!(
            p.ethernet,
            Ethernet::W5500 { pins: [b::w5500::SCLK, b::w5500::MOSI, b::w5500::MISO, b::w5500::CS, b::w5500::INT, b::w5500::RESET].map(|g| g as u8) }
        );
        let p = ZBBRIDGE_PR2;
        assert_eq!((p.uart.tx, p.uart.rx), (b::pr2::UART_TX_TO_H2 as u8, b::pr2::UART_RX_FROM_H2 as u8));
        assert_eq!((p.uart.rts, p.uart.cts), (Some(b::pr2::RTS_TO_H2 as u8), Some(b::pr2::CTS_FROM_H2 as u8)));
        assert_eq!((p.control.reset, p.control.reset_ms), (Some(Output::low_od(b::pr2::H2_EN as u8)), b::pr2::RESET_PULSE_MS));
        assert_eq!(p.control.loader, NcpLoader::EspRom { boot: Output::low_od(b::pr2::H2_BOOT as u8), hold_ms: b::pr2::BOOT_HOLD_MS });
        assert_eq!(
            (p.uart.line, p.uart.fallback, p.uart.boost),
            (
                LineSpec { baud: b::pr2::FLOW_BAUD, flow: true },
                Some(LineSpec { baud: b::pr2::DEFAULT_BAUD, flow: false }),
                Some(LineSpec { baud: b::pr2::BOOST_BAUD, flow: true })
            )
        );
        assert_eq!(p.led, Led::Pair { network: Output::high(b::pr2::WIFI_LED as u8), zigbee: Output::high(b::pr2::ZIGBEE_LED as u8) });
        assert_eq!(p.buzzer, Some(Output::high(b::pr2::BUZZER as u8)));
        // Both boards wire the same four PTA lines (`board::pta`).
        let lines = PtaLines {
            request: b::pta::REQUEST as u8,
            priority: b::pta::PRIORITY as u8,
            grant: b::pta::GRANT as u8,
            tx_line: b::pta::TX_LINE as u8,
        };
        for p in [THREAD_BR, ZBBRIDGE_PR2] {
            assert_eq!(p.pta, Pta { lines: Some(lines), enabled: false }, "{}", p.id);
        }
    }

    /// PTA: wiring and use kept apart. Wired lines belong to the NCP whether
    /// or not the firmware uses them (an override cannot take them); no
    /// board enables PTA yet; enabling it needs the lines.
    #[test]
    fn pta_lines_are_wiring_and_enabling_needs_them() {
        // PTA comes from a board's `[pta]` wiring, not from its host chip:
        // an S3 board may leave the lines unwired. Only the zigbee-rs H2 NCP
        // answers on them.
        for &p in ALL {
            assert!(!p.pta.enabled, "{}", p.id);
            assert!(!p.pta.wired() || p.ncp == NcpChip::Esp32H2, "{}", p.id);
        }
        assert!(THREAD_BR.pta.wired() && ZBBRIDGE_PR2.pta.wired());
        let mut p = THREAD_BR;
        assert_eq!(p.apply("tx=12"), Err(OverrideError::Wiring(Issue::Conflict(12))));
        assert_eq!(p.apply("rts=13"), Err(OverrideError::Wiring(Issue::Conflict(13))));
        let mut d = DONGLE_M;
        d.pta.enabled = true;
        assert_eq!(d.check(), Err(Issue::PtaWithoutLines));
        let mut t = THREAD_BR;
        t.pta.enabled = true;
        assert_eq!(t.check(), Ok(()));
    }

    #[test]
    fn shipped_profiles_pass_the_wiring_check() {
        for &p in ALL {
            assert_eq!(p.check(), Ok(()), "{}", p.id);
            assert_eq!(by_id(p.id), Some(p));
        }
    }

    /// The ESP32's input-only pads have no pull resistors: the firmware
    /// leaves the HMG-01 Plus's radio RX (GPIO36) and button (GPIO35)
    /// without one, and a profile that asks for one there is refused.
    #[test]
    fn input_only_pads_get_no_pull() {
        for g in 34..=39 {
            assert!(HostChip::Esp32.is_input_capable(g) && !HostChip::Esp32.has_pulls(g), "GPIO{g}");
        }
        assert!([0, 4, 5, 16, 32, 33].into_iter().all(|g| HostChip::Esp32.has_pulls(g)));
        assert!((0..=21).chain(33..=48).all(|g| HostChip::Esp32S3.has_pulls(g)));
        assert!(!HMG01_PLUS.host.has_pulls(HMG01_PLUS.uart.rx));
        let b = HMG01_PLUS.button.unwrap();
        assert!(!b.pull_up && !HMG01_PLUS.host.has_pulls(b.gpio));
        let mut p = HMG01_PLUS;
        p.button = Some(Input { pull_up: true, ..b });
        assert_eq!(p.check(), Err(Issue::NoPullUp(35)));
        p.button = Some(Input { gpio: 13, ..b });
        assert_eq!(p.check(), Ok(()));
    }

    /// The Zigbee Bridge Pro's pins are those of Tasmota's template (the
    /// profile's source): its 36 positions are the ESP32's GPIO0–5, 9, 10,
    /// 12–27, 6–8, 11 and 32–39; a component is its Tasmota index × 32
    /// plus the instance (Tasmota `tasmota_template.h`).
    #[test]
    fn the_zigbee_bridge_pro_has_tasmotas_pins() {
        const TEMPLATE: [u16; 36] =
            [0, 0, 576, 0, 480, 0, 0, 0, 0, 1, 1, 5792, 0, 0, 0, 3552, 0, 320, 5793, 3584, 0, 640, 608, 32, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0];
        const GPIO: [u8; 36] =
            [0, 1, 2, 3, 4, 5, 9, 10, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25, 26, 27, 6, 7, 8, 11, 32, 33, 34, 35, 36, 37, 38, 39];
        let at = |code: u16| GPIO[TEMPLATE.iter().position(|&c| c == code).expect("in the template")];
        let p = ZBBRIDGE_PRO;
        // Zigbee Tx / Rx (Tasmota 111, 112), Rst 1 / Rst 2 (181, two instances).
        assert_eq!((p.uart.tx, p.uart.rx), (at(111 * 32), at(112 * 32)));
        assert_eq!((p.control.reset.unwrap(), p.control.boot()), (Output::low(at(181 * 32)), Output::low(at(181 * 32 + 1))));
        // LedLink_i (18): low is on. Button 1 (1). Buzzer (15): high sounds.
        assert_eq!(p.led, Led::Single { led: Output::low(at(18 * 32)) });
        assert_eq!(p.button.map(|b| (b.gpio, b.active_low)), Some((at(32), true)));
        assert_eq!(p.buzzer, Some(Output::high(at(15 * 32))));
        // Led_i 1 (10) and "I2C" SDA / SCL (20, 19: a 3-wire RTC) stay
        // undriven.
        let mut used = 0u64;
        p.pins(|g, _| used |= 1 << g);
        for free in [at(10 * 32), at(20 * 32), at(19 * 32)] {
            assert_eq!(used & 1 << free, 0, "GPIO{free}");
        }
        // Its PSRAM's chip select GPIO18 and clock GPIO5 (Tasmota builds
        // with them), never taken by an override, and not ESP-IDF's
        // GPIO16/17; the Dongle Max's in-package PSRAM holds GPIO16, the
        // HMG-01 Plus (no PSRAM) uses it.
        assert!(p.is_reserved(18) && p.is_reserved(5) && !p.is_reserved(16) && !p.is_reserved(17));
        assert!(p.is_reserved(6) && p.is_reserved(11));
        assert!(DONGLE_M.is_reserved(16) && !HMG01_PLUS.is_reserved(16));
        let mut o = p;
        assert_eq!(o.apply("tx=18"), Err(OverrideError::Wiring(Issue::Reserved(18))));
        assert_eq!(o, p);
    }

    /// Tasmota's template "ZB-GW03-V1.2" (blakadder's, the same as a
    /// unit's Tasmota 9.5.0.8 settings), in Tasmota's GPIO order as the
    /// Zigbee Bridge Pro's.
    #[test]
    fn the_zb_gw03_has_tasmotas_pins() {
        const TEMPLATE: [u16; 36] =
            [0, 0, 3552, 0, 3584, 0, 0, 0, 5793, 5792, 320, 544, 5536, 0, 5600, 0, 0, 0, 0, 5568, 0, 0, 0, 0, 0, 0, 0, 0, 608, 640, 32, 0, 0, 0, 0, 0];
        const GPIO: [u8; 36] =
            [0, 1, 2, 3, 4, 5, 9, 10, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25, 26, 27, 6, 7, 8, 11, 32, 33, 34, 35, 36, 37, 38, 39];
        let at = |code: u16| GPIO[TEMPLATE.iter().position(|&c| c == code).expect("in the template")];
        let p = ZB_GW03;
        assert_eq!(p.check(), Ok(()));
        // Zigbee Tx / Rx (111, 112), Rst 1 / Rst 2 (181, two instances).
        assert_eq!((p.uart.tx, p.uart.rx), (at(111 * 32), at(112 * 32)));
        assert_eq!((p.control.reset.unwrap(), p.control.boot()), (Output::low(at(181 * 32)), Output::low(at(181 * 32 + 1))));
        assert!(matches!(p.control.loader, NcpLoader::GeckoUart { baud: 115_200, sealed: true, .. }));
        // ETH POWER (173), MDC (174), MDIO (175); Tasmota's `eth_type` 0
        // (LAN8720), `eth_address` 1, `eth_clk_mode` 3 (GPIO17 out).
        assert_eq!(
            p.ethernet,
            Ethernet::Rmii {
                phy: Phy::Lan8720,
                mdc: at(174 * 32),
                mdio: at(175 * 32),
                clock: RmiiClock::OutGpio17,
                power: Some(Output::high(at(173 * 32))),
                reset: None,
                phy_addr: 1,
            }
        );
        // Led_i 1 (10): low is on. Button 1 (1).
        assert_eq!(p.led, Led::Single { led: Output::low(at(10 * 32)) });
        assert_eq!(p.button.map(|b| (b.gpio, b.active_low, b.pull_up)), Some((at(32), true, false)));
        // LedLink (17, the red LED on the MTDO strap) and the EEPROM's I2C
        // SCL / SDA (19, 20) stay undriven.
        let mut used = 0u64;
        p.pins(|g, _| used |= 1 << g);
        for free in [at(17 * 32), at(19 * 32), at(20 * 32)] {
            assert_eq!(used & 1 << free, 0, "GPIO{free}");
        }
        // GPIO16 (the PHY's power) is free on a chip without PSRAM; GPIO12
        // (the bootloader line) is the flash-voltage strap.
        assert!(!p.is_reserved(16) && p.is_reserved(6) && p.is_reserved(11));
        assert!(p.straps().any(|s| s == Strap::FlashVoltage(12)));
        assert!(!p.uart.flow_wired());
        assert_eq!(by_id("eachen-zb-gw03"), Some(&ZB_GW03));
    }

    /// The updater holds the first of `psram_pins` high (deselected) and
    /// the second low: they must be the image's chip select and clock.
    #[test]
    fn the_zigbee_bridge_pro_psram_pins_are_its_images_chip_select_and_clock() {
        // The image's board fragment (generated from boards/ by tools/boardc: RFC 0001 PR 9), last in
        // firmware/zbbp's sdkconfig list.
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let manifest = std::fs::read_to_string(root.join("firmware/zbbp/Cargo.toml")).unwrap();
        let list = manifest.lines().find_map(|l| l.strip_prefix("esp_idf_sdkconfig_defaults = ")).unwrap();
        let fragment = list.trim_end_matches(['"', ']']).rsplit('"').next().unwrap();
        assert!(fragment.starts_with("boards/generated/sdkconfig/"), "{fragment}");
        let sdkconfig = std::fs::read_to_string(root.join(fragment)).unwrap();
        let pin = |key: &str| -> u8 {
            let line = sdkconfig.lines().find_map(|l| l.strip_prefix(key)?.strip_prefix('=')).expect(key);
            line.trim().parse().expect(key)
        };
        assert_eq!(ZBBRIDGE_PRO.memory.psram_pins, Some([pin("CONFIG_D0WD_PSRAM_CS_IO"), pin("CONFIG_D0WD_PSRAM_CLK_IO")]));
    }

    #[test]
    fn dongle_m_reports_its_straps_and_has_no_flow_control() {
        let mut straps = [None; 8];
        for (i, s) in DONGLE_M.straps().enumerate() {
            straps[i] = Some(s);
        }
        for s in [Strap::FlashVoltage(12), Strap::DownloadMode(0), Strap::Benign(15), Strap::Benign(5), Strap::Benign(2)] {
            assert!(straps.contains(&Some(s)), "{s:?}");
        }
        assert!(!DONGLE_M.uart.flow_wired());
        assert!(DONGLE_M.uart.lines().all(|l| !l.flow));
    }

    #[test]
    fn overrides_change_the_line_and_keep_the_rest() {
        let mut p = DONGLE_M;
        p.apply("baud=460800, fallback=115200").unwrap();
        assert_eq!(p.uart.line, LineSpec { baud: 460_800, flow: false });
        assert_eq!(p.uart.fallback, Some(LineSpec { baud: 115_200, flow: false }));
        assert_eq!((p.uart.tx, p.uart.rx, p.control), (17, 13, DONGLE_M.control));

        let mut p = THREAD_BR;
        p.apply("reset_od=0 flow=0 fallback=none").unwrap();
        assert_eq!(p.control.reset, Some(Output::low(7)));
        assert!(!p.uart.line.flow && p.uart.fallback.is_none());
    }

    #[test]
    fn slzb_06_is_an_untested_gateway_without_psram() {
        let p = SLZB_06M;
        assert!(p.untested && !DONGLE_M.untested && !THREAD_BR.untested);
        assert_eq!(p.memory.psram, 0);
        assert_eq!(p.memory.layout, FlashLayout::Gateway16);
        // GPIO16 powers its PHY: free without in-package PSRAM, the
        // D0WDR2-V3's PSRAM chip select on the Dongle-M.
        assert!(!p.is_reserved(16) && DONGLE_M.is_reserved(16));
        assert_eq!(
            p.ethernet,
            Ethernet::Rmii { phy: Phy::Lan8720, mdc: 23, mdio: 18, clock: RmiiClock::InGpio0, power: Some(Output::high(16)), reset: None, phy_addr: 1 }
        );
        assert_eq!((p.uart.tx, p.uart.rx, p.uart.line.baud), (17, 5, 115_200));
        assert_eq!(p.uart_mux, Some(Output::low(4)));
        // The LEDs sit on the MTDI strap: the profile drives none.
        assert_eq!(p.led, Led::None);
        assert!(p.straps().all(|s| !matches!(s, Strap::FlashVoltage(_))));
        // The UART switch is one of the profile's lines.
        let mut d = p;
        assert_eq!(d.apply("rx=4"), Err(OverrideError::Wiring(Issue::Conflict(4))));
    }

    #[test]
    fn hmg01_plus_is_the_lite_board() {
        let p = HMG01_PLUS;
        assert!(p.untested);
        assert_eq!((p.memory.flash, p.memory.psram, p.memory.layout), (4 * MIB, 0, FlashLayout::Lite4));
        assert_eq!((p.ncp, p.uart.tx, p.uart.rx, p.uart.line), (NcpChip::Cc2652, 4, 36, LineSpec { baud: 115_200, flow: false }));
        assert_eq!(p.control.reset, Some(Output::low(16)));
        assert_eq!(p.control.loader, NcpLoader::TiRom { boot: Output::low(32), dio: 15, hold_ms: 200 });
        assert_eq!(p.control.boot(), Output::low(32));
        // The LAN8720 takes its clock from GPIO17: GPIO16 (free without
        // PSRAM) resets the radio, GPIO0 is left alone.
        assert_eq!(
            p.ethernet,
            Ethernet::Rmii { phy: Phy::Lan8720, mdc: 23, mdio: 18, clock: RmiiClock::OutGpio17, power: None, reset: Some(Output::low(5)), phy_addr: 0 }
        );
        assert!(!p.is_reserved(16) && !p.is_reserved(17));
        let mut straps = [None; 8];
        for (i, s) in p.straps().enumerate() {
            straps[i] = Some(s);
        }
        assert_eq!(straps[..2], [Some(Strap::Benign(5)), None], "only the PHY reset line is a strap");
        assert_eq!(p.led, Led::Single { led: Output::high(14) });
        assert_eq!(p.uart_mux, Some(Output::low(33)));
        // GPIO17 is the clock, GPIO36 input only.
        let mut d = p;
        assert_eq!(d.apply("tx=17"), Err(OverrideError::Wiring(Issue::Conflict(17))));
        assert_eq!(d.apply("tx=36 rx=4"), Err(OverrideError::Wiring(Issue::NotOutput(36))));
        assert_eq!(d, HMG01_PLUS);
    }

    /// The GW90-TI's pins are the `#define`s of the vendor's `config.h`
    /// (the profile's source; `setup()` in `main.cpp` gives the levels).
    /// No PSRAM in its profile: the D0WDR2-V3's in-package PSRAM is
    /// selected with GPIO16, this board's radio reset.
    #[test]
    fn the_gw90_has_the_vendors_pins() {
        const CONFIG_H: &str = "\
            #define ETH_POWER_PIN_ALTERNATIVE_1   5\n\
            #define ETH_ADDR_1                    0\n\
            #define ETH_MDC_PIN_1                 23\n\
            #define ETH_MDIO_PIN_1                18\n\
            #define CC2652P_RST                   16\n\
            #define CC2652P_FLASH                 32\n\
            #define CC2652P_RXD                   36\n\
            #define CC2652P_TXD                   4\n\
            #define BTN                           35\n\
            #define MODE_SWITCH                   33\n\
            #define NEED_BSL_PIN 15\n\
            #define NEED_BSL_LEVEL 0\n";
        let def = |name: &str| -> u8 {
            CONFIG_H
                .lines()
                .find_map(|l| l.trim().strip_prefix("#define ")?.strip_prefix(name)?.trim().parse().ok())
                .expect(name)
        };
        let p = AVATTO_GW90;
        assert!(!p.untested && p.check().is_ok());
        assert_eq!((p.uart.tx, p.uart.rx, p.uart.line), (def("CC2652P_TXD"), def("CC2652P_RXD"), LineSpec { baud: 115_200, flow: false }));
        assert_eq!(p.control.reset, Some(Output::low(def("CC2652P_RST"))));
        assert_eq!(
            p.control.loader,
            NcpLoader::TiRom { boot: Output::low(def("CC2652P_FLASH")), dio: def("NEED_BSL_PIN"), hold_ms: 200 }
        );
        assert_eq!(def("NEED_BSL_LEVEL"), u8::from(p.control.ti_backdoor().unwrap().active_high));
        assert_eq!(
            p.ethernet,
            Ethernet::Rmii {
                phy: Phy::Lan8720,
                mdc: def("ETH_MDC_PIN_1"),
                mdio: def("ETH_MDIO_PIN_1"),
                clock: RmiiClock::OutGpio17,
                power: None,
                reset: Some(Output::low(def("ETH_POWER_PIN_ALTERNATIVE_1"))),
                phy_addr: def("ETH_ADDR_1"),
            }
        );
        assert_eq!(p.button, Some(Input { gpio: def("BTN"), active_low: true, pull_up: false }));
        assert_eq!(p.uart_mux, Some(Output::low(def("MODE_SWITCH"))));
        // `LED_PWR` (blue, GPIO14) only: `LED_USB` sits on the MTDI strap.
        assert_eq!(p.led, Led::Single { led: Output::high(14) });
        assert!(p.straps().all(|s| !matches!(s, Strap::FlashVoltage(_))));
        // 16 MB, the 16 MB safeboot table, no usable PSRAM: GPIO16 is free
        // for the radio's reset (the Dongle Max's in-package PSRAM holds it).
        assert_eq!((p.memory.flash, p.memory.psram, p.memory.layout), (16 * MIB, 0, FlashLayout::Safeboot16));
        assert!(!p.is_reserved(16) && !p.is_reserved(17) && DONGLE_M.is_reserved(16));
        // The UZG-01 design: the HMG-01 Plus's wiring on another module.
        // (Its radio's stock Z-Stack speaks ZNP; the HMG-01 Plus's profile is
        // for the zigbee-rs NCP: the same rates.)
        assert_eq!((p.uart.protocol, HMG01_PLUS.uart.protocol), (Protocol::Znp, Protocol::Zrhp));
        assert_eq!((NcpUart { protocol: Protocol::Zrhp, ..p.uart }, p.control, p.ethernet, p.led, p.button, p.uart_mux), (
            HMG01_PLUS.uart,
            HMG01_PLUS.control,
            HMG01_PLUS.ethernet,
            HMG01_PLUS.led,
            HMG01_PLUS.button,
            HMG01_PLUS.uart_mux
        ));
        assert_eq!(by_id("avatto-gw90"), Some(&AVATTO_GW90));
        // GPIO5 is the LAN8720's nRST (ESP-IDF pulses it again with the clock
        // running); the Dongle Max's GPIO5 and the SLZB-06's GPIO16 power
        // their PHY's oscillator and are never reset lines.
        for b in [DONGLE_M, SLZB_06M] {
            assert!(matches!(b.ethernet, Ethernet::Rmii { power: Some(_), reset: None, .. }), "{}", b.id);
        }
    }

    /// The T-ETH-Lite's Ethernet pins are LilyGO's `utilities.h`; its WROVER-E's
    /// PSRAM takes GPIO16 and GPIO17, and the PHY's power is the MTDI strap.
    /// The CC2652's lines leave the TF card (GPIO5/13/14/34) free.
    #[test]
    fn the_t_eth_lite_has_lilygos_ethernet_and_a_radio_clear_of_the_tf_card() {
        const UTILITIES_H: &str = "\
            #define ETH_ADDR                        0\n\
            #define ETH_RESET_PIN                   -1\n\
            #define ETH_MDC_PIN                     23\n\
            #define ETH_POWER_PIN                   12\n\
            #define ETH_MDIO_PIN                    18\n\
            #define SD_MISO_PIN                     34\n\
            #define SD_MOSI_PIN                     13\n\
            #define SD_SCLK_PIN                     14\n\
            #define SD_CS_PIN                       5\n";
        let def = |name: &str| -> u8 {
            UTILITIES_H
                .lines()
                .find_map(|l| l.trim().strip_prefix("#define ")?.strip_prefix(name)?.trim().parse().ok())
                .expect(name)
        };
        let p = T_ETH_LITE;
        assert!(p.untested && p.check().is_ok());
        assert_eq!(
            p.ethernet,
            Ethernet::Rmii {
                phy: Phy::Rtl8201,
                mdc: def("ETH_MDC_PIN"),
                mdio: def("ETH_MDIO_PIN"),
                clock: RmiiClock::InGpio0,
                power: Some(Output::high(def("ETH_POWER_PIN"))),
                reset: None,
                phy_addr: def("ETH_ADDR"),
            }
        );
        assert_eq!((p.ncp, p.uart.port, p.uart.tx, p.uart.rx, p.uart.protocol), (NcpChip::Cc2652, 1, 4, 35, Protocol::Znp));
        assert!(!p.uart.flow_wired());
        assert_eq!(p.control.reset, Some(Output::low(33)));
        assert_eq!(p.control.loader, NcpLoader::TiRom { boot: Output::low(32), dio: 15, hold_ms: 200 });
        let mut used = 0u64;
        p.pins(|g, _| used |= 1 << g);
        for sd in ["SD_MISO_PIN", "SD_MOSI_PIN", "SD_SCLK_PIN", "SD_CS_PIN"] {
            assert_eq!(used & 1 << def(sd), 0, "{sd}");
        }
        assert!(p.straps().any(|s| s == Strap::FlashVoltage(12)) && p.straps().any(|s| s == Strap::DownloadMode(0)));
        assert_eq!((p.memory.flash, p.memory.psram, p.memory.layout), (16 * MIB, 8 * MIB, FlashLayout::Safeboot16));
        assert!(p.is_reserved(16) && p.is_reserved(17) && !AVATTO_GW90.is_reserved(17));
        let mut t = p;
        assert_eq!(t.apply("tx=17"), Err(OverrideError::Wiring(Issue::Reserved(17))));
        assert_eq!(by_id("t-eth-lite"), Some(&T_ETH_LITE));
    }

    /// Every LilyGO T-ETH board's external CC2652: reset and BSL are
    /// outputs off the strapping pins and off the ESP32's pins pulled down
    /// at reset (GPIO4 is; a radio there would sit in reset or in its
    /// bootloader while the host restarts), so with their pull-ups the
    /// radio keeps running across a host reset; the boards' Ethernet as
    /// LilyGO's `utilities.h` has it.
    #[test]
    fn the_lilygo_t_eth_series_radios_keep_reset_and_bsl_off_the_straps() {
        let series = [T_ETH_LITE, T_ETH_LITE_S3, T_ETH_ELITE, T_INTERNET_POE, T_POE_PRO, T_INTERNET_COM];
        for p in series {
            assert!(p.untested && p.check().is_ok(), "{}", p.id);
            assert_eq!((p.ncp, p.uart.protocol, p.uart.line.baud), (NcpChip::Cc2652, Protocol::Znp, 115_200), "{}", p.id);
            let pulled_down: &[u8] = if p.host == HostChip::Esp32 { &[2, 4, 12] } else { &[] };
            for line in [p.control.reset.unwrap(), p.control.boot()] {
                assert!(!line.active_high, "{}", p.id);
                assert!(!p.host.strapping_pins().contains(&line.gpio), "{}: GPIO{} is a strap", p.id, line.gpio);
                assert!(!pulled_down.contains(&line.gpio), "{}: GPIO{} is pulled down at reset", p.id, line.gpio);
            }
            assert_eq!(by_id(p.id), Some(&p));
        }
        assert_eq!(T_ETH_LITE_S3.ethernet, Ethernet::W5500 { pins: [10, 12, 11, 9, 13, 14] });
        assert_eq!(T_ETH_ELITE.ethernet, Ethernet::W5500NoReset { pins: [48, 21, 47, 45, 14] });
        assert!((33..=37).all(|g| T_ETH_LITE_S3.is_reserved(g) && T_ETH_ELITE.is_reserved(g)));
        // T-Internet-POE: the UZG-01 design's Ethernet and XZG's LilyZig radio
        // lines, the HMG-01 Plus's; 4 MB, no PSRAM.
        assert_eq!(T_INTERNET_POE.ethernet, HMG01_PLUS.ethernet);
        assert_eq!((T_INTERNET_POE.uart.tx, T_INTERNET_POE.uart.rx), (4, 36));
        assert_eq!(T_INTERNET_POE.control, HMG01_PLUS.control);
        assert_eq!((T_INTERNET_POE.memory.flash, T_INTERNET_POE.memory.psram), (4 * MIB, 0));
        // T-POE-Pro and T-Internet-COM: the clock out of GPIO0, which the
        // host drives (the download strap).
        for p in [T_POE_PRO, T_INTERNET_COM] {
            assert!(matches!(p.ethernet, Ethernet::Rmii { clock: RmiiClock::OutGpio0, phy: Phy::Lan8720, phy_addr: 0, .. }), "{}", p.id);
            assert!(p.straps().any(|s| s == Strap::DownloadMode(0)), "{}", p.id);
        }
        assert_eq!(RmiiClock::OutGpio0.pin(), (0, true));
    }

    /// The ZBBridge-PR2 is the Thread BR board's design with the UART
    /// swapped (S3 GPIO17 transmits), RTS/CTS on its spare lines and nothing
    /// on the reserved links: the lines its stock firmware set up and the
    /// spare lines a probe found (`board::pr2`).
    #[test]
    fn the_zbbridge_pr2_has_its_stock_firmwares_lines() {
        let p = ZBBRIDGE_PR2;
        assert!(!p.untested && p.check().is_ok());
        assert_eq!((p.host, p.ncp, p.console, p.ethernet), (HostChip::Esp32S3, NcpChip::Esp32H2, Console::TinyUsbCdc, Ethernet::None));
        assert_eq!((p.uart.tx, p.uart.rx), (THREAD_BR.uart.rx, THREAD_BR.uart.tx), "the Thread BR board's UART, swapped");
        // RTS GPIO15 → H2 GPIO12 (its CTS), CTS GPIO16 ← H2 GPIO11 (its RTS).
        assert_eq!((p.uart.rts, p.uart.cts), (Some(15), Some(16)));
        assert!(p.uart.flow_wired());
        // The flow-control NCP first, then an image from before the lines;
        // then SYS_SET_UART to the higher rate, RTS/CTS kept.
        let lines: std::vec::Vec<_> = p.uart.lines().map(|l| (l.baud, l.flow)).collect();
        assert_eq!(lines, [(921_600, true), (460_800, false)]);
        assert_eq!(p.uart.boost, Some(LineSpec { baud: 2_000_000, flow: true }));
        // The Thread BR board does not switch.
        assert_eq!(THREAD_BR.uart.boost, None);
        // EN and BOOT as on the Thread BR board (ESP-IDF's RCP update pins).
        assert_eq!(p.control, THREAD_BR.control);
        assert_eq!(p.led, Led::Pair { network: Output::high(5), zigbee: Output::high(6) });
        assert_eq!(p.buzzer, Some(Output::high(14)));
        assert_eq!((p.memory.flash, p.memory.psram, p.memory.layout), (16 * MIB, 8 * MIB, FlashLayout::Safeboot16));
        // Octal PSRAM: GPIO33–37 are its; the Thread BR profile (2 MB) keeps them.
        assert!((26..=37).all(|g| p.is_reserved(g)) && !THREAD_BR.is_reserved(33));
        // The pinhole button on GPIO0 (BOOT), active low.
        assert_eq!(p.button, Some(Input { gpio: 0, active_low: true, pull_up: true }));
        // The reserved links' GPIO4 is free; the button's GPIO0, the LEDs'
        // GPIO5 and GPIO6, the PTA lines on GPIO10-13 (wired to the H2, not
        // used), the buzzer's GPIO14 and RTS/CTS on GPIO15/16 are taken, the
        // RTC's I2C bus left alone.
        let mut used = 0u64;
        p.pins(|g, _| used |= 1 << g);
        assert_eq!(used, [0, 5, 6, 7, 8, 10, 11, 12, 13, 14, 15, 16, 17, 18].iter().fold(0, |m, g| m | 1 << g));
        let mut o = p;
        assert_eq!(o.apply("rts=none boost=none"), Err(OverrideError::Wiring(Issue::FlowWithoutPins)));
        assert_eq!(o.apply("rts=none cts=none flow=0 boost=2000000"), Err(OverrideError::Wiring(Issue::FlowWithoutPins)));
        assert_eq!(o.apply("rx=35"), Err(OverrideError::Wiring(Issue::Reserved(35))));
        assert_eq!(o, p);
        assert_eq!(by_id("sonoff-zbbridge-pr2"), Some(&ZBBRIDGE_PR2));
    }

    /// GPIO16 is the chip select of a D0WDR2-V3's unused in-package PSRAM
    /// where a line the firmware writes through `lines::set_level` sits on
    /// it: the radio's reset (the GW90-TI; an HMG-01 Plus built on that
    /// chip) or a PHY's power line (the SLZB-06's oscillator, on such a
    /// chip). Not on another package, nor where the PSRAM is in use (the
    /// Dongle Max: GPIO16 reserved) or nothing drives GPIO16. A PHY reset
    /// there, which ESP-IDF writes itself, is refused by the check.
    #[test]
    fn a_line_on_the_unused_in_package_psrams_chip_select_is_known() {
        let other = PKG_ESP32_D0WDR2_V3 - 6;
        assert_eq!(AVATTO_GW90.psram_cs_line(PKG_ESP32_D0WDR2_V3), Some(16));
        assert_eq!(AVATTO_GW90.psram_cs_line(other), None);
        assert_eq!(HMG01_PLUS.psram_cs_line(PKG_ESP32_D0WDR2_V3), Some(16));
        assert_eq!(HMG01_PLUS.psram_cs_line(other), None);
        assert_eq!(SLZB_06M.psram_cs_line(PKG_ESP32_D0WDR2_V3), Some(16));
        for p in [&DONGLE_M, &ZBBRIDGE_PRO, &THREAD_BR] {
            assert_eq!(p.psram_cs_line(PKG_ESP32_D0WDR2_V3), None, "{}", p.id);
        }
        let mut moved = AVATTO_GW90;
        moved.apply("reset=13").unwrap();
        assert_eq!(moved.psram_cs_line(PKG_ESP32_D0WDR2_V3), None);
        // The PHY's reset moved onto GPIO16: refused (a power line there passes: the SLZB-06's).
        let Ethernet::Rmii { phy, mdc, mdio, clock, phy_addr, .. } = moved.ethernet else { unreachable!() };
        moved.ethernet = Ethernet::Rmii { phy, mdc, mdio, clock, power: None, reset: Some(Output::low(16)), phy_addr };
        assert_eq!(moved.check(), Err(Issue::PhyResetOnPsramCs(16)));
        assert_eq!(SLZB_06M.check(), Ok(()));
    }

    /// The SLZB-06 family, one profile per radio (RFC 0001, decision Q3):
    /// the same ESP32 side, each its radio and loader.
    #[test]
    fn the_slzb_06_family_differs_only_in_its_radio() {
        let family = [SLZB_06M, SLZB_06MG24, SLZB_06P7, SLZB_06_CC2652P];
        for p in family {
            let uart = NcpUart { protocol: SLZB_06M.uart.protocol, ..p.uart };
            let same = BoardProfile { id: SLZB_06M.id, name: SLZB_06M.name, ncp: SLZB_06M.ncp, control: SLZB_06M.control, uart, ..p };
            assert_eq!(same, SLZB_06M, "{}", p.id);
            assert!(p.untested && p.check().is_ok(), "{}", p.id);
            assert_eq!(by_id(p.id).copied(), Some(p));
        }
        assert_eq!(family.map(|p| p.ncp), [NcpChip::Efr32Mg21, NcpChip::Efr32Mg24, NcpChip::Cc2652, NcpChip::Cc2652]);
        assert_eq!(family.map(|p| p.uart.protocol), [Protocol::Ezsp, Protocol::Ezsp, Protocol::Znp, Protocol::Znp]);
        assert!(matches!(SLZB_06MG24.control.loader, NcpLoader::GeckoUart { .. }));
        assert_eq!(SLZB_06P7.control.ti_backdoor(), SLZB_06_CC2652P.control.ti_backdoor());
        assert!(SLZB_06P7.control.ti_backdoor().is_some() && SLZB_06M.control.ti_backdoor().is_none());
        // The family's old single id is gone (a different radio may not reuse it).
        assert_eq!(by_id("slzb-06"), None);
    }

    /// Line settings per radio firmware: the Dongle Max's MG24 runs
    /// SONOFF's EmberZNet at 115 200 or the zigbee-rs ZRHP NCP at 460 800
    /// with a 115 200 fallback; every other board one set for all.
    /// Overrides change the board's own set only.
    #[test]
    fn line_settings_follow_the_radio_firmware() {
        let ezsp: std::vec::Vec<_> = DONGLE_M.uart.lines_for(Protocol::Ezsp).collect();
        let zrhp: std::vec::Vec<_> = DONGLE_M.uart.lines_for(Protocol::Zrhp).collect();
        assert_eq!(ezsp, [LineSpec { baud: 115_200, flow: false }]);
        assert_eq!(zrhp, [LineSpec { baud: 460_800, flow: false }, LineSpec { baud: 115_200, flow: false }]);
        assert_eq!(DONGLE_M.uart.link(Protocol::Zrhp).boost, None);
        for p in ALL.iter().copied().filter(|p| p.id != DONGLE_M.id) {
            assert_eq!(p.uart.other, None, "{}", p.id);
            for proto in [Protocol::Ezsp, Protocol::Zrhp, Protocol::Znp] {
                assert!(p.uart.lines_for(proto).eq(p.uart.lines()), "{}", p.id);
                assert_eq!(p.uart.link(proto).boost, p.uart.boost, "{}", p.id);
            }
        }
        let mut d = DONGLE_M;
        d.apply("baud=230400").unwrap();
        assert_eq!(d.uart.lines_for(Protocol::Ezsp).next(), Some(LineSpec { baud: 230_400, flow: false }));
        assert_eq!(d.uart.link(Protocol::Zrhp), DONGLE_M.uart.link(Protocol::Zrhp));
        assert_eq!(DONGLE_M.uart.line_for(Protocol::Ezsp), LineSpec { baud: 115_200, flow: false });
        assert_eq!(DONGLE_M.uart.line_for(Protocol::Zrhp), LineSpec { baud: 460_800, flow: false });
        // A board whose own firmware is the zigbee-rs NCP, with EmberZNet as
        // the other one: EZSP starts at EmberZNet's rate, never at ZRHP's.
        let mut z = DONGLE_M;
        z.uart.protocol = Protocol::Zrhp;
        (z.uart.line, z.uart.fallback) = (LineSpec { baud: 460_800, flow: false }, Some(LineSpec { baud: 115_200, flow: false }));
        z.uart.other = Some(NcpLink { protocol: Protocol::Ezsp, line: LineSpec { baud: 57_600, flow: false }, fallback: None, boost: None });
        assert_eq!(z.uart.line_for(Protocol::Ezsp).baud, 57_600);
        assert!(z.uart.lines_for(Protocol::Ezsp).map(|l| l.baud).eq([57_600]));
        assert_eq!(z.uart.line_for(Protocol::Zrhp).baud, 460_800);
        // Flow control in the other firmware's settings needs RTS/CTS too.
        let mut f = DONGLE_M;
        f.uart.other = Some(NcpLink { boost: Some(LineSpec { baud: 2_000_000, flow: true }), ..DONGLE_M.uart.other.unwrap() });
        assert_eq!(f.check(), Err(Issue::FlowWithoutPins));
    }

    #[test]
    fn bad_overrides_leave_the_profile_unchanged() {
        let mut d = DONGLE_M;
        // GPIO34 is input only; GPIO25 an RMII data pin; GPIO16 the PSRAM's CS.
        assert_eq!(d.apply("tx=34"), Err(OverrideError::Wiring(Issue::NotOutput(34))));
        assert_eq!(d.apply("rx=25"), Err(OverrideError::Wiring(Issue::Conflict(25))));
        assert_eq!(d.apply("rx=16"), Err(OverrideError::Wiring(Issue::Reserved(16))));
        // GPIO1/GPIO3 are the UART0 console's TX/RX.
        assert_eq!(d.apply("tx=3"), Err(OverrideError::Wiring(Issue::Reserved(3))));
        assert_eq!(d.apply("reset=1"), Err(OverrideError::Wiring(Issue::Reserved(1))));
        assert_eq!(d.apply("rts=3"), Err(OverrideError::Wiring(Issue::Reserved(3))));
        assert_eq!(d.apply("flow=1"), Err(OverrideError::Wiring(Issue::FlowWithoutPins)));
        assert_eq!(d.apply("reset=none"), Err(OverrideError::Wiring(Issue::LoaderLines)));
        assert_eq!(d.apply("speed=1"), Err(OverrideError::Key("speed")));
        assert_eq!(d.apply("baud=fast"), Err(OverrideError::Value("baud=fast")));
        assert_eq!(d.apply("baud=1200"), Err(OverrideError::Value("baud=1200")));
        assert_eq!(d.apply("tx"), Err(OverrideError::Syntax("tx")));
        assert_eq!(d, DONGLE_M);
    }
}
