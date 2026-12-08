//! ESP Thread Border Router / Zigbee Gateway board, S3 side.
//!
//! Sources: Espressif "Hardware Platforms" (esp-thread-br docs, 1.2.1 GPIO
//! allocation) and the board schematic v1.3
//! (`esp_thread_br_zigbee_gw_schematics_v1.3.pdf`, "Interface" block: 0 Ω
//! links R14–R24). Both agree on every pin below.
//!
//! H2 side passives (schematic v1.3): `H2_EN` has a 10 kΩ pull-up (R2) and
//! 1 µF to GND (C5), so EN rises with τ ≈ 10 ms after release. `H2_GPIO8` has a
//! 10 kΩ pull-up (R3), as the H2 download strap needs. `H2_GPIO9` (BOOT) has
//! only the H2 button and the chip's internal pull-up.

/// S3 GPIO18 → R17 → H2 GPIO23 (U0RXD).
pub const UART_TX_TO_H2: i32 = 18;
/// S3 GPIO17 ← R16 ← H2 GPIO24 (U0TXD).
pub const UART_RX_FROM_H2: i32 = 17;
/// S3 GPIO7 → R14 → H2 EN (active low reset).
pub const H2_EN: i32 = 7;
/// S3 GPIO8 → R15 → H2 GPIO9 (boot strap, low at reset = ROM download).
pub const H2_BOOT: i32 = 8;

/// 4-wire PTA (optional, disabled by default in Espressif's firmware).
pub mod pta {
    /// S3 GPIO12 ↔ R23 ↔ H2 GPIO0.
    pub const REQUEST: i32 = 12;
    /// S3 GPIO10 ↔ R21 ↔ H2 GPIO2.
    pub const PRIORITY: i32 = 10;
    /// S3 GPIO13 ↔ R24 ↔ H2 GPIO1.
    pub const GRANT: i32 = 13;
    /// S3 GPIO11 ↔ R22 ↔ H2 GPIO3 (fourth wire, needed with an S3 host).
    pub const TX_LINE: i32 = 11;
}

/// "Reserved" 0 Ω links; candidates for RTS/CTS (ZRHP spec 11.5).
pub mod reserved {
    /// S3 GPIO6 ↔ R18 ↔ H2 GPIO12.
    pub const R18_S3: i32 = 6;
    /// S3 GPIO5 ↔ R19 ↔ H2 GPIO4.
    pub const R19_S3: i32 = 5;
    /// S3 GPIO4 ↔ R20 ↔ H2 GPIO5.
    pub const R20_S3: i32 = 4;
}

/// Optional W5500 Sub-Ethernet daughter board on SPI2 (J4).
pub mod w5500 {
    pub const SCLK: i32 = 21;
    pub const MOSI: i32 = 45;
    pub const MISO: i32 = 38;
    pub const CS: i32 = 41;
    pub const INT: i32 = 39;
    pub const RESET: i32 = 40;
}

/// Default H2 UART rate of Espressif's RCP firmware and of ZRHP on this board.
pub const DEFAULT_BAUD: u32 = 460_800;
/// Rate of the ESP32-H2 ROM boot log and of the ROM loader's first SYNC.
pub const ROM_BAUD: u32 = 115_200;

/// EN low time for a reset (RC discharge through the S3 pin is fast; the
/// ZRHP spec asks for at least 10 ms).
pub const RESET_PULSE_MS: u32 = 20;
/// BOOT stays low this long after EN is released, so the strap is still low
/// when EN crosses its threshold (τ ≈ 10 ms; esptool uses 50 ms).
pub const BOOT_HOLD_MS: u32 = 100;

/// SONOFF Zigbee Bridge Pro Gen2 (ZBBridge-PR2), S3 side: an ESP32-S3 (16 MB
/// GigaDevice flash, 8 MB octal PSRAM) with an ESP32-H2, the H2 an 802.15.4
/// RCP in SONOFF's firmware (ESP-IDF v5.4.1, the Zigbee stack on the S3,
/// spinel over UART). Wi-Fi only; the USB-C port is the S3's native USB.
///
/// Sources: the GPIO matrix and IO_MUX registers of the running stock
/// firmware read through the S3's USB-Serial-JTAG (hwlab `espusbjtag`
/// memory reads at 0x60004000 and 0x60009000, its LEDC registers at
/// 0x60019000, its I2C1 registers at 0x60027000), against the ESP32-S3
/// datasheet's IO MUX table; no schematic. The H2's side of the lines
/// (its UART0 on GPIO24/23, EN, the GPIO9 strap) is the ROM loader's,
/// which the hub reaches through them. The LEDs' colours and levels: the
/// hub's `led test` with someone at the unit; the RTC, the buzzer and the
/// test pads: the FCC filing's internal photos.
///
/// | S3 pin | Stock firmware | Here |
/// |---|---|---|
/// | GPIO17 | IO_MUX function 2 (U1TXD), input off | UART1 TX → H2 |
/// | GPIO18 | IO_MUX function 2 (U1RXD), input on, idles high | UART1 RX ← H2 |
/// | GPIO7, GPIO8 | GPIO outputs, open drain, pull-up, released (high) | H2 EN, H2 BOOT (ESP-IDF's RCP update pins 7 and 8) |
/// | GPIO5 | LEDC low-speed channel 0, timer 0 at 1 kHz, 10 bits; duty 0 with short flashes to 100 % | the blue "Wi-Fi" LED (LED2), active high: the network and the hub |
/// | GPIO6 | GPIO output (push-pull), low, pull-up on | the green "Zigbee" LED (LED1), active high: the Zigbee network |
/// | GPIO14 | LEDC low-speed channel 2, timer 1 at 2.7 kHz, 13 bits, duty 0 (`gw_buzzer_alarm.c`, `LEDC_CHANNEL_BUZZER`) | the buzzer (B1): held low, never sounded |
/// | GPIO2, GPIO3 | I2C1 SCL, SDA (open drain): 7-byte reads after a register write (the time) | the BL8563 RTC (U9, I2C 0x51): not used |
/// | GPIO0, GPIO1 | inputs with pull-up, high | GPIO0 the BOOT strap and the pinhole button (KEY), low while pressed (`pins watch` at the unit); GPIO1 not used |
/// | GPIO15, GPIO16 | idle (no function routed) | UART1 RTS → H2 GPIO12 (its CTS), CTS ← H2 GPIO11 (its RTS), pulled down |
/// | GPIO47, GPIO48 | inputs without pull, low | not used |
///
/// The other S3 ↔ H2 lines (a throwaway H2 image toggling each H2 GPIO at
/// its own rate while the S3's `pins watch` counted the changes): the
/// Thread BR board's 4-wire PTA lines ([`crate::board::pta`]: S3 GPIO12 ↔ H2
/// GPIO0, GPIO13 ↔ GPIO1, GPIO10 ↔ GPIO2, GPIO11 ↔ GPIO3), not used, and
/// two more, S3 GPIO15 ↔ H2 GPIO12 and S3 GPIO16 ↔ H2 GPIO11, idle in
/// SONOFF's firmware: they carry RTS/CTS here ([`pr2::RTS_TO_H2`],
/// [`pr2::CTS_FROM_H2`]; the zigbee-rs NCP built with `zbbridge-pr2`, ZRHP
/// decision N11). The Thread BR board's RTS/CTS links (H2 GPIO4/5, its
/// R19/R20) are not wired; no Ethernet. The UART is the Thread BR board's
/// swapped: there S3 GPIO18 transmits to the H2.
pub mod pr2 {
    pub use super::{BOOT_HOLD_MS, RESET_PULSE_MS, ROM_BAUD};

    /// S3 GPIO17 (U1TXD) → H2 U0RXD.
    pub const UART_TX_TO_H2: i32 = 17;
    /// S3 GPIO18 (U1RXD) ← H2 U0TXD.
    pub const UART_RX_FROM_H2: i32 = 18;
    /// S3 GPIO7 → H2 EN (active low reset, open drain).
    pub const H2_EN: i32 = 7;
    /// S3 GPIO8 → H2 GPIO9 (boot strap, low at reset = ROM download; open drain).
    pub const H2_BOOT: i32 = 8;
    /// The blue "Wi-Fi" LED (LED2, top right with the USB-C port at the
    /// bottom), lit while high (LEDC PWM at 1 kHz in SONOFF's firmware).
    pub const WIFI_LED: i32 = 5;
    /// The green "Zigbee" LED (LED1, top left), lit while high (a plain
    /// output, low, in SONOFF's firmware).
    pub const ZIGBEE_LED: i32 = 6;
    /// The buzzer (B1; LEDC at 2.7 kHz in SONOFF's firmware): held low.
    pub const BUZZER: i32 = 14;
    /// I2C1 SCL and SDA of SONOFF's firmware: the BL8563 real-time clock
    /// (U9, a PCF8563 clone at address 0x51, 32.768 kHz crystal, a 2 F
    /// supercapacitor as its backup).
    pub const I2C_SCL: i32 = 2;
    /// See [`I2C_SCL`].
    pub const I2C_SDA: i32 = 3;
    /// S3 GPIO15 (U1RTS through the GPIO matrix) → H2 GPIO12 (the NCP's
    /// U0CTS, pulled down on the H2). XTAL_32K_P, unused (the RTC runs from
    /// the internal oscillator); no strapping, flash, PSRAM or USB pin.
    pub const RTS_TO_H2: i32 = 15;
    /// S3 GPIO16 (U1CTS, pulled down) ← H2 GPIO11 (the NCP's U0RTS).
    /// XTAL_32K_N, unused.
    pub const CTS_FROM_H2: i32 = 16;
    /// The zigbee-rs H2 NCP built for this board (`zbbridge-pr2`) starts
    /// at 921 600 with RTS/CTS, as the Thread BR board's.
    pub const FLOW_BAUD: u32 = 921_600;
    /// The rate the hub then switches to with `SYS_SET_UART` (RTS/CTS on).
    pub const BOOST_BAUD: u32 = 2_000_000;
    /// The NCP images from before the flow-control lines (built without
    /// them) start at 460 800 without flow control (their 2 MB flash also
    /// needs the NCP's 2 MB layout, `docs/sonoff-zbbridge-pr2.md`).
    pub const DEFAULT_BAUD: u32 = 460_800;
}
