//! The definition files of the board registry (`boards/`, RFC 0001), as the
//! board compiler reads them. Every struct refuses unknown keys: a misspelt
//! key is an error, not a silently ignored line. `cargo run -q --bin boardc -- schema` writes
//! the JSON Schema of these types (`boards/schema/*.schema.json`, for
//! editors); the tests check that the committed schema is the generated one.

use schemars::JsonSchema;
use serde::Deserialize;

// ---------------------------------------------------------------- chips

/// What a chip can do as a board's host or radio (`boards/chips/*.toml`):
/// facts of the silicon and package, never of a board.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Chip {
    /// Schema version of this file (1).
    pub schema: u32,
    /// Chip id (`esp32`, `esp32s3`, `esp32h2`, `efr32mg24`, `cc2652`).
    pub id: String,
    pub name: String,
    pub vendor: String,
    /// `host`, `ncp` or both.
    pub roles: Vec<ChipRole>,
    pub arch: String,
    /// ESP-IDF target (host chips).
    #[serde(default)]
    pub idf_target: Option<String>,
    /// Rust target triple of the hub's images (host chips).
    #[serde(default)]
    pub rust_target: Option<String>,
    /// GPIO capabilities (host chips): the compiler checks the lines outside
    /// the profile (PTA, undriven hardware) against them; hub-core's
    /// `HostChip` checks the profile's own.
    #[serde(default)]
    pub gpio: Option<GpioSpec>,
    /// Where the facts come from (datasheet, TRM, ESP-IDF source).
    pub sources: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum ChipRole {
    Host,
    Ncp,
}

/// GPIO facts of a host chip. Pin sets are range lists (`"0-21,33-48"`).
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GpioSpec {
    /// Pins that can drive an output (and are inputs).
    pub output: String,
    /// Pins that are inputs only (no output driver, no internal pulls).
    #[serde(default)]
    pub input_only: String,
    /// Strapping pins sampled at reset.
    pub strapping: Vec<u8>,
    /// SPI flash pins: never usable.
    pub flash: String,
    /// The chip select of an in-package PSRAM some packages have (ESP32
    /// D0WDR2-V3: GPIO16); reserved while that PSRAM is in use.
    #[serde(default)]
    pub in_package_psram_cs: Option<u8>,
    /// Pins an octal PSRAM takes (ESP32-S3 with 8 MB or more embedded).
    #[serde(default)]
    pub octal_psram: Option<String>,
    /// UART0 TX and RX (the ROM loader's port, a UART0 console).
    pub uart0: [u8; 2],
    /// USB D-/D+ (a USB console takes them).
    #[serde(default)]
    pub usb: Option<[u8; 2]>,
    /// The EMAC's fixed RMII data pins.
    #[serde(default)]
    pub rmii_data: Option<Vec<u8>>,
}

// ---------------------------------------------------------------- boards

/// One physical board (`boards/boards/<vendor>/<board>.toml`): what is on
/// it and how it is wired. No firmware policy (editions, memory budgets,
/// release channels): those belong to images (RFC 0001, §5.2).
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Board {
    /// Schema version of this file (1).
    pub schema: u32,
    /// Hardware id: stable, lower case. The hub's host name and setup
    /// access point (`zrh-<id>-xxxx`) derive from it: never renamed.
    pub id: String,
    /// Display name (` (untested)` is added for untested boards).
    pub name: String,
    /// The name of the board's `hub_core::profile` constant (default: the
    /// id in upper case, `-` as `_`).
    #[serde(default)]
    pub rust_const: Option<String>,
    pub vendor: String,
    pub model: String,
    /// PCB revisions this file describes (`["V1.1"]`; empty: unknown).
    #[serde(default)]
    pub revisions: Vec<String>,
    /// How far the wiring is proven.
    pub status: Status,
    /// Where every pin comes from.
    pub sources: Vec<String>,
    pub host: Host,
    pub ncp: Ncp,
    /// The host ↔ NCP UART.
    pub link: Link,
    #[serde(default)]
    pub ethernet: Option<Ethernet>,
    #[serde(default)]
    pub leds: Vec<Led>,
    #[serde(default)]
    pub button: Option<Button>,
    /// A switch connecting the NCP UART to the host (asserted) or to the
    /// board's USB bridge.
    #[serde(default)]
    pub uart_mux: Option<Out>,
    /// A buzzer, held at its inactive level.
    #[serde(default)]
    pub buzzer: Option<Out>,
    /// Packet traffic arbitration lines between host Wi-Fi and the NCP.
    #[serde(default)]
    pub pta: Option<Pta>,
    /// Hardware on the board that no firmware drives (yet): its pins are
    /// checked against the driven ones, never configured.
    #[serde(default)]
    pub present: Vec<Present>,
    /// Module variants of the board (flash / PSRAM); `host` is the default.
    #[serde(default)]
    pub variants: Vec<Variant>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum Status {
    /// The release's hardware checklist passed on a unit.
    HilQualified,
    /// A unit runs the hub (pins confirmed on it), no full checklist.
    FieldTested,
    /// Bring-up on a unit; parts confirmed, the rest pending.
    BringUp,
    /// Pins from vendor sources only; no unit has run the hub.
    Untested,
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Host {
    /// A chip of `boards/chips` with the `host` role.
    pub chip: String,
    /// Package or module (`ESP32-D0WDR2-V3`).
    #[serde(default)]
    pub package: Option<String>,
    pub console: Console,
    pub flash: Flash,
    #[serde(default)]
    pub psram: Option<Psram>,
    /// The partition layout (`boards/layouts`) of the board's images.
    pub layout: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum Console {
    Uart0,
    TinyusbCdc,
    /// The ESP32-S3's USB-Serial-JTAG (GPIO19/20).
    UsbSerialJtag,
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Flash {
    pub size_mb: u32,
    pub mode: FlashMode,
    pub freq_mhz: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum FlashMode {
    Qio,
    Qout,
    Dio,
    Dout,
}

/// PSRAM physically present. `usable = false` records PSRAM the firmware
/// must not enable (its chip select is wired to something else).
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Psram {
    pub size_mb: u32,
    pub mode: PsramMode,
    /// In the chip's package (its chip select is the chip's
    /// `in_package_psram_cs`).
    #[serde(default)]
    pub in_package: bool,
    /// A separate PSRAM chip's chip select and clock, where not ESP-IDF's
    /// defaults (`CONFIG_D0WD_PSRAM_CS_IO`, `CONFIG_D0WD_PSRAM_CLK_IO`).
    #[serde(default)]
    pub pins: Option<PsramPins>,
    pub usable: bool,
    #[serde(default)]
    pub note: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum PsramMode {
    Quad,
    Octal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, serde::Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PsramPins {
    pub cs: u8,
    pub clk: u8,
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Ncp {
    /// A chip of `boards/chips` with the `ncp` role.
    pub chip: String,
    /// Module or exact part (`RF-BM-2652P4I`, `EFR32MG24A420F1536IM48`).
    #[serde(default)]
    pub part: Option<String>,
    /// The radio's flash when every board has the same (else
    /// `flash_variants`).
    #[serde(default)]
    pub flash_mb: Option<u32>,
    /// Radio modules of this board that differ in flash: each size with the
    /// zigbee-rs NCP release built for it. The hub picks the image by the
    /// size the NCP reports (`SYS_GET_INFO.flash_size`).
    #[serde(default)]
    pub flash_variants: Vec<NcpFlashVariant>,
    /// zigbee-rs NCP release board ids that fit this radio as wired.
    #[serde(default)]
    pub firmware_targets: Vec<String>,
    pub reset: Reset,
    pub loader: Loader,
}

/// One flash size of a board's radio module ([`Ncp::flash_variants`]).
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct NcpFlashVariant {
    pub flash_mb: u32,
    /// The zigbee-rs NCP release board id built for this flash (one of
    /// `firmware_targets`).
    pub firmware_target: String,
    /// Where this size is found.
    #[serde(default)]
    pub note: Option<String>,
}

/// The NCP reset line (asserted = in reset).
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Reset {
    pub gpio: u8,
    pub active: Level,
    #[serde(default)]
    pub drive: Drive,
    pub pulse_ms: u32,
}

/// How the host puts the NCP into its serial loader.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
pub enum Loader {
    /// ESP ROM loader: `boot` held across the reset release.
    EspRom { boot: Out, hold_ms: u32 },
    /// Silicon Labs Gecko bootloader (UART XMODEM).
    GeckoUart {
        boot: Out,
        baud: u32,
        setup_ms: u32,
        release_ms: u32,
        /// The bootloader takes only images its vendor signed and encrypted
        /// (the ZB-GW03's CoolKit SM-011); absent: plain GBLs.
        #[serde(default)]
        sealed: bool,
    },
    /// TI CC13xx/CC26xx ROM bootloader backdoor on `dio`.
    TiRom { boot: Out, dio: u8, hold_ms: u32 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum Level {
    High,
    Low,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum Drive {
    #[default]
    PushPull,
    /// Drives only the active (low) level, floats otherwise.
    OpenDrain,
}

/// A host output.
#[derive(Debug, Clone, Copy, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Out {
    pub gpio: u8,
    pub active: Level,
    #[serde(default)]
    pub drive: Drive,
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Link {
    /// Host UART peripheral.
    pub host_uart: u8,
    /// Host side: TX → NCP RX, RX ← NCP TX, RTS → NCP CTS, CTS ← NCP RTS.
    pub host: UartPins,
    /// The NCP side of the same lines (pin names of the NCP chip).
    #[serde(default)]
    pub ncp: Option<NcpUartPins>,
    /// The protocol of the radio firmware the rates below are for: the
    /// board's stock firmware, or the one its images expect.
    pub protocol: Protocol,
    /// First line setting.
    pub line: Line,
    #[serde(default)]
    pub fallback: Option<Line>,
    /// Rate `SYS_SET_UART` moves a session to.
    #[serde(default)]
    pub boost: Option<Line>,
    /// Another radio firmware the board runs, at its own rates (at most
    /// one, of another protocol).
    #[serde(default)]
    pub other: Vec<OtherLink>,
}

/// A host protocol of radio firmware.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum Protocol {
    /// EmberZNet NCP (EZSP over ASH).
    Ezsp,
    /// The zigbee-rs NCP.
    Zrhp,
    /// Z-Stack ZNP.
    Znp,
}

/// Another radio firmware's line settings.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OtherLink {
    pub protocol: Protocol,
    /// The zigbee-rs NCP release image id, for a ZRHP firmware.
    #[serde(default)]
    pub target: Option<String>,
    pub line: Line,
    #[serde(default)]
    pub fallback: Option<Line>,
    #[serde(default)]
    pub boost: Option<Line>,
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct UartPins {
    pub tx: u8,
    pub rx: u8,
    #[serde(default)]
    pub rts: Option<u8>,
    #[serde(default)]
    pub cts: Option<u8>,
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct NcpUartPins {
    pub uart: u8,
    pub tx: String,
    pub rx: String,
    #[serde(default)]
    pub rts: Option<String>,
    #[serde(default)]
    pub cts: Option<String>,
}

#[derive(Debug, Clone, Copy, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Line {
    pub baud: u32,
    pub flow: bool,
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
pub enum Ethernet {
    /// The classic ESP32's EMAC with an RMII PHY.
    Rmii {
        phy: Phy,
        mdc: u8,
        mdio: u8,
        clock: RmiiClock,
        #[serde(default)]
        power: Option<Out>,
        #[serde(default)]
        reset: Option<Out>,
        phy_addr: u8,
    },
    /// A W5500 on SPI (pins checked; no firmware drives it yet).
    W5500Spi {
        sclk: u8,
        mosi: u8,
        miso: u8,
        cs: u8,
        int: u8,
        /// RSTn, where the host drives it.
        #[serde(default)]
        reset: Option<u8>,
    },
    /// A WCH CH390 (MAC and PHY) on SPI; its reset is not the host's.
    Ch390Spi {
        sclk: u8,
        mosi: u8,
        miso: u8,
        cs: u8,
        int: u8,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum Phy {
    Ip101,
    Lan8720,
    Rtl8201,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum RmiiClock {
    /// From the board's oscillator into GPIO0.
    InGpio0,
    /// From the ESP32's APLL out on GPIO17.
    OutGpio17,
    /// From the ESP32's APLL out on GPIO0.
    OutGpio0,
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Led {
    pub role: LedRole,
    pub gpio: u8,
    pub active: Level,
    #[serde(default)]
    pub colour: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum LedRole {
    Status,
    Network,
    Zigbee,
    Red,
    Green,
    Blue,
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Button {
    pub gpio: u8,
    pub active: Level,
    pub pull: Pull,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum Pull {
    /// The chip's internal pull-up.
    InternalUp,
    /// A resistor on the board.
    Board,
    None,
}

/// The 4-wire PTA link between host Wi-Fi and the NCP radio: present
/// means wired (a hardware fact); `enabled` is the firmware's decision.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Pta {
    pub host: PtaPins,
    /// The NCP side (pin names).
    #[serde(default)]
    pub ncp: Option<[String; 4]>,
    /// The firmware may drive the lines (no shipped board enables PTA yet).
    pub enabled: bool,
}

#[derive(Debug, Clone, Copy, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PtaPins {
    pub request: u8,
    pub grant: u8,
    pub priority: u8,
    pub tx_line: u8,
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Present {
    /// `rtc`, `led`, `button`, `test-pad`, ...
    pub kind: String,
    #[serde(default)]
    pub part: Option<String>,
    #[serde(default)]
    pub bus: Option<String>,
    #[serde(default)]
    pub address: Option<u8>,
    pub pins: Vec<u8>,
    #[serde(default)]
    pub note: Option<String>,
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Variant {
    pub id: String,
    pub title: String,
    pub flash_mb: u32,
    #[serde(default)]
    pub psram: Option<Psram>,
    pub layout: String,
}

// ---------------------------------------------------------------- layouts

/// A partition table (`boards/layouts/*.toml`).
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Layout {
    pub schema: u32,
    /// The release manifest's `layout` (`safeboot-16mb`).
    pub id: String,
    pub title: String,
    pub flash_mb: u32,
    /// `hub_core::profile::FlashLayout` variant this is.
    pub profile_layout: ProfileLayout,
    /// The CSV files in the tree that must hold exactly this table.
    #[serde(default)]
    pub csv: Vec<String>,
    pub partitions: Vec<Partition>,
}

/// `hub_core::profile::FlashLayout`'s variants, by name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
pub enum ProfileLayout {
    Safeboot4,
    Safeboot8,
    DongleStock16,
    Gateway16,
    Lite4,
    Safeboot16,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Partition {
    pub name: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub subtype: String,
    pub offset: u32,
    pub size: u32,
}

// ---------------------------------------------------------------- images

/// A release image (`boards/images/*.toml`): one firmware build for one
/// board, the unit the release manifest lists. Policy, not wiring: the
/// board file says what is on the board, the image what is built for it
/// and how it is released (RFC 0001, §5.2).
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Image {
    /// Schema version of this file (1).
    pub schema: u32,
    /// The release manifest's board id: the image's update channel (the
    /// hub's update check and the updater look it up). Never renamed.
    pub id: String,
    /// The firmware name: `CONFIG_APP_PROJECT_VER`'s prefix
    /// (`<firmware>-<version>`), the binary's name and the release assets'
    /// prefix. Never renamed.
    pub firmware: String,
    /// The board (`boards/boards`) the image is built for.
    pub board: String,
    /// One of the board's module `variants` (flash, PSRAM, layout); none:
    /// the board's `host`.
    #[serde(default)]
    pub variant: Option<String>,
    pub edition: Edition,
    /// The release manifest's `title`.
    pub title: String,
    /// The radio firmware the image runs with (the manifest's `radio`),
    /// where the release table says it.
    #[serde(default)]
    pub radio: Option<String>,
    /// The hub features in the image (the manifest's `features`).
    pub features: Vec<String>,
    /// Marked experimental in the release manifest.
    pub experimental: bool,
    /// What has run on hardware (the manifest's `hardware_status`), where
    /// the release lists one.
    #[serde(default)]
    pub hardware_status: Option<String>,
    /// Installable through the web flasher.
    pub web_install: bool,
    /// The web flasher erases the whole flash before it writes the image.
    pub usb_erase: bool,
    /// The manifest's `note`, where the release table holds it (otherwise
    /// the release tool writes it).
    #[serde(default)]
    pub note: Option<String>,
    /// The manifest's `connect` (how the board's USB reaches the ROM
    /// loader), where the release table holds it.
    #[serde(default)]
    pub connect: Option<String>,
    /// The manifest's `connect_steps`.
    #[serde(default)]
    pub connect_steps: Vec<String>,
    /// A feature of the crate the image needs: the release skips the image
    /// while the crate lacks it (the S3's developer edition and `dev`).
    #[serde(default)]
    pub requires_feature: Option<String>,
    /// How the web flasher tells the image from its siblings.
    #[serde(default)]
    pub flasher: Option<Flasher>,
    pub build: Build,
    /// The image's updater (the safeboot layouts' `factory` slot).
    #[serde(default)]
    pub updater: Option<Updater>,
}

/// The web flasher's choice among the images of one board.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Flasher {
    /// The chip's embedded PSRAM sizes (MB, from its eFuses) this image is
    /// offered for (the manifest's `match.embedded_psram_mb`); empty: any.
    #[serde(default)]
    pub embedded_psram_mb: Vec<u32>,
    /// Images offered as one entry (the manifest's `size_group`), and its
    /// title.
    #[serde(default)]
    pub size_group: Option<String>,
    #[serde(default)]
    pub size_group_title: Option<String>,
    /// Seconds the flasher waits for Improv Serial's Wi-Fi setup after the
    /// install (the manifest's `improv`); none: no Improv.
    #[serde(default)]
    pub improv_wait_s: Option<u32>,
}

/// The hub editions (`docs/lite-edition.md`, `docs/matter-bridge.md`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum Edition {
    Full,
    Lite,
    Matter,
    /// The developer edition: a full or gateway image with the feature `dev`.
    Devtools,
}

/// How the image's app is built.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Build {
    /// The firmware crate (`firmware/gw90`): its package and binary are
    /// named after the image's `firmware`.
    #[serde(rename = "crate")]
    pub krate: String,
    /// The crate's Cargo package and binary (default: the image's
    /// `firmware`).
    #[serde(default)]
    pub package: Option<String>,
    /// `--features` of the release build (`cargo build --release --locked
    /// --features …` in the crate); empty: its default features.
    #[serde(default)]
    pub cargo_features: Vec<String>,
    /// Built with the crate's default features (`false`:
    /// `--no-default-features`).
    #[serde(default = "yes")]
    pub default_features: bool,
    /// `tools/build-hub-firmware.sh --layout` value that builds the app (its
    /// sdkconfig list in `ESP_IDF_SDKCONFIG_DEFAULTS`, `--psram` from the
    /// image's PSRAM); none: `cargo build` in the crate with its
    /// `esp_idf_sdkconfig_defaults`.
    #[serde(default)]
    pub script: Option<String>,
    /// Another image (its id) whose boot files (bootloader, partition table,
    /// otadata) and updater this image ships: that image's files, by name
    /// (zrh-lite-znp: zrh-lite's; zrh-pr2-matter: zrh-pr2's).
    #[serde(default)]
    pub shares: Option<String>,
    /// Another image (its id) whose ESP-IDF build's bootloader this image
    /// ships, under its own name (the Thread BR board's images: the one built
    /// into `target/`).
    #[serde(default)]
    pub bootloader_from: Option<String>,
    /// The ESP-IDF build's flash size (MB) where the packaging writes the
    /// image header's (`tools/make-app-image.sh FLASH_SIZE`): the S3's 8 MB
    /// images are built with the 4 MB sdkconfig.
    #[serde(default)]
    pub idf_flash_mb: Option<u32>,
    /// The Cargo target directory of the release build (another sdkconfig,
    /// another directory).
    pub target_dir: String,
    /// The image's own sdkconfig defaults files, in order. Its board
    /// fragment (the flash, PSRAM and chip revision settings, generated
    /// under `boards/generated/sdkconfig/`) follows them: the crate's
    /// `esp_idf_sdkconfig_defaults` or the build's
    /// `ESP_IDF_SDKCONFIG_DEFAULTS` is this list and then the fragment.
    pub sdkconfig: Vec<String>,
    /// The partition table's CSV: one of the layout's `csv`.
    pub csv: String,
    /// The layout's partition the app is written to.
    pub app_partition: String,
    /// The lowest chip revision the image runs on (`CONFIG_ESP32_REV_MIN`,
    /// esptool's `min_rev_full`: 300 = v3.0); 0: any.
    #[serde(default)]
    pub min_rev_full: u32,
}

/// How the image's updater (`firmware/safeboot`) is built.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Updater {
    #[serde(rename = "crate")]
    pub krate: String,
    /// `tools/build-hub-firmware.sh --layout` value that builds it.
    pub build: String,
    /// The crate's features for this board.
    #[serde(default)]
    pub features: Vec<String>,
    /// Where `tools/build-hub-firmware.sh` keeps the build.
    pub target_dir: String,
    /// The layout's partition the updater is written to.
    pub partition: String,
    /// Its release asset: `zrh-safeboot-<version>-<suffix>.bin`.
    pub suffix: String,
}

fn yes() -> bool {
    true
}
