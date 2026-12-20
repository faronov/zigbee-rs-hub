//! The board compiler (RFC 0001, `docs/rfc/0001-declarative-board-definitions.md`).
//!
//! `boards/` holds the board registry as TOML: chips (silicon facts),
//! boards (one physical board each), partition layouts and release images.
//! [`Defs::load`]
//! reads it, [`Defs::validate`] checks it (the hub's own
//! `BoardProfile::check` on the value a board lowers to, plus what only a
//! full description allows) and [`Defs::lower`] turns a board into the
//! `hub_core::profile::BoardProfile` the firmware uses; [`Defs::plan`]
//! resolves an image (`images` module). Host only: nothing
//! here runs on a device, and no firmware build needs it.

pub mod images;
pub mod model;

pub use images::{
    IMAGES_JSON, ImagePlan, RESOURCES_JSON, SDKCONFIG_DIR, board_sdkconfig, gen_images,
    gen_resources, gen_sdkconfigs,
};

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use hub_core::profile as hp;
use model::*;

/// Everything under `boards/`, keyed by id (sorted: deterministic output).
#[derive(Debug, Default)]
pub struct Defs {
    pub chips: BTreeMap<String, Chip>,
    pub boards: BTreeMap<String, Board>,
    pub layouts: BTreeMap<String, Layout>,
    /// Release images, by release board id.
    pub images: BTreeMap<String, Image>,
    /// The file each board came from.
    pub board_files: BTreeMap<String, PathBuf>,
    /// The registry's directory ([`Defs::load`]'s `root`).
    pub root: PathBuf,
}

/// How bad a finding is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Severity {
    Info,
    Warning,
    Error,
}

/// One finding of [`Defs::validate`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    pub severity: Severity,
    /// The board, layout or image it is about.
    pub subject: String,
    pub message: String,
}

impl std::fmt::Display for Finding {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let s = match self.severity {
            Severity::Info => "info",
            Severity::Warning => "warning",
            Severity::Error => "error",
        };
        write!(f, "{s}: {}: {}", self.subject, self.message)
    }
}

/// The `.toml` files under `dir`, sorted. A directory that cannot be read
/// is an error: a misplaced registry must not validate as an empty one.
fn files(dir: &Path) -> Result<Vec<PathBuf>, String> {
    let mut out = Vec::new();
    let rd = std::fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    for e in rd {
        let p = e.map_err(|e| format!("{}: {e}", dir.display()))?.path();
        if p.is_dir() {
            out.extend(files(&p)?);
        } else if p.extension().is_some_and(|x| x == "toml") {
            out.push(p);
        }
    }
    out.sort();
    Ok(out)
}

fn read<T: serde::de::DeserializeOwned>(p: &Path) -> Result<T, String> {
    let text = std::fs::read_to_string(p).map_err(|e| format!("{}: {e}", p.display()))?;
    toml::from_str(&text).map_err(|e| format!("{}: {e}", p.display()))
}

fn insert<T>(map: &mut BTreeMap<String, T>, id: String, v: T, p: &Path) -> Result<(), String> {
    if map.insert(id.clone(), v).is_some() {
        return Err(format!("{}: duplicate id {id:?}", p.display()));
    }
    Ok(())
}

impl Defs {
    /// Reads `root` (`boards/`). Any unreadable, malformed or duplicate file
    /// is an error: nothing is skipped.
    pub fn load(root: &Path) -> Result<Defs, String> {
        let mut d = Defs {
            root: root.to_path_buf(),
            ..Defs::default()
        };
        for p in files(&root.join("chips"))? {
            let c: Chip = read(&p)?;
            insert(&mut d.chips, c.id.clone(), c, &p)?;
        }
        for p in files(&root.join("boards"))? {
            let b: Board = read(&p)?;
            d.board_files.insert(b.id.clone(), p.clone());
            insert(&mut d.boards, b.id.clone(), b, &p)?;
        }
        for p in files(&root.join("layouts"))? {
            let l: Layout = read(&p)?;
            insert(&mut d.layouts, l.id.clone(), l, &p)?;
        }
        for p in files(&root.join("images"))? {
            let i: Image = read(&p)?;
            insert(&mut d.images, i.id.clone(), i, &p)?;
        }
        Ok(d)
    }

    /// `path` (a file under [`Defs::root`]) as the repository names it:
    /// `boards/` and the path below the registry, `/`-separated on every
    /// OS. Independent of where the tree is checked out.
    pub fn registry_path(&self, path: &Path) -> Result<String, String> {
        let rel = path
            .strip_prefix(&self.root)
            .map_err(|_| format!("{} is not under {}", path.display(), self.root.display()))?;
        let parts: Vec<String> = rel
            .components()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect();
        Ok(format!("boards/{}", parts.join("/")))
    }

    /// The board as `hub_core::profile::BoardProfile` (strings leaked: a
    /// host tool's one-shot value).
    pub fn lower(&self, b: &Board) -> Result<hp::BoardProfile, String> {
        let host = match b.host.chip.as_str() {
            "esp32" => hp::HostChip::Esp32,
            "esp32s3" => hp::HostChip::Esp32S3,
            c => {
                return Err(format!(
                    "host chip {c:?} has no hub_core::profile::HostChip"
                ));
            }
        };
        let ncp = match b.ncp.chip.as_str() {
            "esp32h2" => hp::NcpChip::Esp32H2,
            "efr32mg24" => hp::NcpChip::Efr32Mg24,
            "efr32mg21" => hp::NcpChip::Efr32Mg21,
            "cc2652" => hp::NcpChip::Cc2652,
            "cc2674" => hp::NcpChip::Cc2674,
            c => return Err(format!("NCP chip {c:?} has no hub_core::profile::NcpChip")),
        };
        let line = |l: &Line| hp::LineSpec {
            baud: l.baud,
            flow: l.flow,
        };
        let uart = hp::NcpUart {
            port: b.link.host_uart,
            tx: b.link.host.tx,
            rx: b.link.host.rx,
            rts: b.link.host.rts,
            cts: b.link.host.cts,
            line: line(&b.link.line),
            fallback: b.link.fallback.as_ref().map(line),
            boost: b.link.boost.as_ref().map(line),
            protocol: protocol(b.link.protocol),
            other: b.link.other.first().map(|o| hp::NcpLink {
                protocol: protocol(o.protocol),
                line: line(&o.line),
                fallback: o.fallback.as_ref().map(line),
                boost: o.boost.as_ref().map(line),
            }),
        };
        let r = &b.ncp.reset;
        let control = hp::NcpControl {
            reset: Some(hp::Output {
                gpio: r.gpio,
                active_high: r.active == Level::High,
                open_drain: r.drive == Drive::OpenDrain,
            }),
            reset_ms: r.pulse_ms,
            loader: match &b.ncp.loader {
                Loader::EspRom { boot, hold_ms } => hp::NcpLoader::EspRom {
                    boot: out(boot),
                    hold_ms: *hold_ms,
                },
                Loader::GeckoUart {
                    boot,
                    baud,
                    setup_ms,
                    release_ms,
                    sealed,
                } => hp::NcpLoader::GeckoUart {
                    boot: out(boot),
                    baud: *baud,
                    setup_ms: *setup_ms,
                    release_ms: *release_ms,
                    sealed: *sealed,
                },
                Loader::TiRom { boot, dio, hold_ms } => hp::NcpLoader::TiRom {
                    boot: out(boot),
                    dio: *dio,
                    hold_ms: *hold_ms,
                },
            },
        };
        let ethernet = match &b.ethernet {
            None => hp::Ethernet::None,
            Some(Ethernet::Rmii {
                phy,
                mdc,
                mdio,
                clock,
                power,
                reset,
                phy_addr,
            }) => hp::Ethernet::Rmii {
                phy: match phy {
                    Phy::Ip101 => hp::Phy::Ip101,
                    Phy::Lan8720 => hp::Phy::Lan8720,
                    Phy::Rtl8201 => hp::Phy::Rtl8201,
                },
                mdc: *mdc,
                mdio: *mdio,
                clock: match clock {
                    RmiiClock::InGpio0 => hp::RmiiClock::InGpio0,
                    RmiiClock::OutGpio17 => hp::RmiiClock::OutGpio17,
                    RmiiClock::OutGpio0 => hp::RmiiClock::OutGpio0,
                },
                power: power.as_ref().map(out),
                reset: reset.as_ref().map(out),
                phy_addr: *phy_addr,
            },
            Some(Ethernet::W5500Spi {
                sclk,
                mosi,
                miso,
                cs,
                int,
                reset,
            }) => match reset {
                Some(reset) => hp::Ethernet::W5500 {
                    pins: [*sclk, *mosi, *miso, *cs, *int, *reset],
                },
                None => hp::Ethernet::W5500NoReset {
                    pins: [*sclk, *mosi, *miso, *cs, *int],
                },
            },
            Some(Ethernet::Ch390Spi {
                sclk,
                mosi,
                miso,
                cs,
                int,
            }) => hp::Ethernet::Ch390 {
                pins: [*sclk, *mosi, *miso, *cs, *int],
            },
        };
        let led_out = |l: &Led| hp::Output {
            gpio: l.gpio,
            active_high: l.active == Level::High,
            open_drain: false,
        };
        let roles: Vec<LedRole> = b.leds.iter().map(|l| l.role).collect();
        let led = match roles.as_slice() {
            [] => hp::Led::None,
            [LedRole::Status] => hp::Led::Single {
                led: led_out(&b.leds[0]),
            },
            [LedRole::Network, LedRole::Zigbee] => hp::Led::Pair {
                network: led_out(&b.leds[0]),
                zigbee: led_out(&b.leds[1]),
            },
            [LedRole::Red, LedRole::Green, LedRole::Blue] => hp::Led::Rgb {
                rgb: [
                    led_out(&b.leds[0]),
                    led_out(&b.leds[1]),
                    led_out(&b.leds[2]),
                ],
            },
            other => {
                return Err(format!(
                    "LED roles {other:?}: no hub LED driver for them (status | network+zigbee | red+green+blue)"
                ));
            }
        };
        let psram = b.host.psram.as_ref().filter(|p| p.usable);
        let memory = hp::Memory {
            flash: mib(b.host.flash.size_mb)?,
            psram: psram.map_or(Ok(0), |p| mib(p.size_mb))?,
            psram_pins: psram.and_then(|p| p.pins).map(|p| [p.cs, p.clk]),
            layout: self.profile_layout(&b.host.layout)?,
        };
        let untested = b.status == Status::Untested;
        let name = if untested {
            format!("{} (untested)", b.name)
        } else {
            b.name.clone()
        };
        Ok(hp::BoardProfile {
            id: leak(&b.id),
            name: leak(&name),
            host,
            ncp,
            uart,
            control,
            ethernet,
            led,
            button: b.button.as_ref().map(|x| hp::Input {
                gpio: x.gpio,
                active_low: x.active == Level::Low,
                pull_up: x.pull == Pull::InternalUp,
            }),
            console: match b.host.console {
                Console::Uart0 => hp::Console::Uart0,
                Console::TinyusbCdc => hp::Console::TinyUsbCdc,
                Console::UsbSerialJtag => hp::Console::UsbSerialJtag,
            },
            memory,
            pta: hp::Pta {
                lines: b.pta.as_ref().map(|p| hp::PtaLines {
                    request: p.host.request,
                    priority: p.host.priority,
                    grant: p.host.grant,
                    tx_line: p.host.tx_line,
                }),
                enabled: b.pta.as_ref().is_some_and(|p| p.enabled),
            },
            uart_mux: b.uart_mux.as_ref().map(out),
            buzzer: b.buzzer.as_ref().map(out),
            untested,
        })
    }

    fn profile_layout(&self, id: &str) -> Result<hp::FlashLayout, String> {
        let l = self
            .layouts
            .get(id)
            .ok_or_else(|| format!("unknown layout {id:?}"))?;
        Ok(match l.profile_layout {
            ProfileLayout::Safeboot4 => hp::FlashLayout::Safeboot4,
            ProfileLayout::Safeboot8 => hp::FlashLayout::Safeboot8,
            ProfileLayout::DongleStock16 => hp::FlashLayout::DongleStock16,
            ProfileLayout::Gateway16 => hp::FlashLayout::Gateway16,
            ProfileLayout::Lite4 => hp::FlashLayout::Lite4,
            ProfileLayout::Safeboot16 => hp::FlashLayout::Safeboot16,
        })
    }

    /// Every finding over every definition, sorted (errors last).
    pub fn validate(&self) -> Vec<Finding> {
        let mut f = Vec::new();
        for c in self.chips.values() {
            check_chip(c, &mut f);
        }
        for b in self.boards.values() {
            self.check_board(b, &mut f);
        }
        for l in self.layouts.values() {
            check_layout(l, &mut f);
        }
        for i in self.images.values() {
            self.check_image(i, &mut f);
        }
        f.sort_by(|a, b| (a.severity, &a.subject).cmp(&(b.severity, &b.subject)));
        f
    }

    fn check_board(&self, b: &Board, f: &mut Vec<Finding>) {
        let mut push = |severity, message: String| {
            f.push(Finding {
                severity,
                subject: b.id.clone(),
                message,
            })
        };
        if b.schema != 1 {
            push(
                Severity::Error,
                format!("schema {} (this compiler reads 1)", b.schema),
            );
        }
        if b.sources.is_empty() {
            push(Severity::Error, "no sources: every pin needs one".into());
        }
        let host = match self.chips.get(&b.host.chip) {
            Some(c) if c.roles.contains(&ChipRole::Host) => c,
            _ => {
                return push(
                    Severity::Error,
                    format!(
                        "host chip {:?} is not a host chip of boards/chips",
                        b.host.chip
                    ),
                );
            }
        };
        if !self
            .chips
            .get(&b.ncp.chip)
            .is_some_and(|c| c.roles.contains(&ChipRole::Ncp))
        {
            push(
                Severity::Error,
                format!(
                    "NCP chip {:?} is not an NCP chip of boards/chips",
                    b.ncp.chip
                ),
            );
        }
        let mut sizes = BTreeSet::new();
        for v in &b.ncp.flash_variants {
            if !sizes.insert(v.flash_mb) {
                push(
                    Severity::Error,
                    format!("NCP flash variant of {} MB twice", v.flash_mb),
                );
            }
            if !b.ncp.firmware_targets.contains(&v.firmware_target) {
                push(
                    Severity::Error,
                    format!(
                        "NCP flash variant of {} MB: {:?} is not one of its firmware_targets",
                        v.flash_mb, v.firmware_target
                    ),
                );
            }
        }
        if !b.ncp.flash_variants.is_empty() && b.ncp.flash_mb.is_some() {
            push(
                Severity::Error,
                "NCP flash_mb and flash_variants: one size or several".into(),
            );
        }
        if b.link.other.len() > 1 {
            push(
                Severity::Error,
                "more than one other radio firmware in [[link.other]] (hub-core holds one)".into(),
            );
        }
        for o in &b.link.other {
            if o.protocol == b.link.protocol {
                push(
                    Severity::Error,
                    format!(
                        "[[link.other]] repeats the link's own protocol {:?}",
                        o.protocol
                    ),
                );
            }
            if o.protocol == Protocol::Zrhp && o.target.is_none() {
                push(
                    Severity::Error,
                    "a ZRHP firmware in [[link.other]] needs its zigbee-rs release `target`".into(),
                );
            }
        }
        // The zigbee-rs NCP does not run on the EFR32MG21 (64 KB of RAM).
        if b.ncp.chip == "efr32mg21"
            && (b.link.protocol == Protocol::Zrhp
                || b.link.other.iter().any(|o| o.protocol == Protocol::Zrhp))
        {
            push(
                Severity::Error,
                "ZRHP on an EFR32MG21: the zigbee-rs NCP does not run on it".into(),
            );
        }
        match &b.link.ncp {
            None => push(Severity::Info, "NCP side of the link not described".into()),
            Some(n) => {
                let h = &b.link.host;
                if h.rts.is_some() != n.cts.is_some() || h.cts.is_some() != n.rts.is_some() {
                    push(
                        Severity::Error,
                        "flow-control lines described on one side of the link only".into(),
                    );
                }
            }
        }
        // The wiring, on the default module and on every variant: a
        // variant's PSRAM (octal: GPIO33-37 on the S3; an external chip's
        // CS/CLK) takes pins the default's does not.
        self.check_pins(b, host, "", f);
        for v in &b.variants {
            self.check_pins(&with_variant(b, v), host, &format!("variant {}: ", v.id), f);
        }
        self.check_memory(b, host, f);
    }

    /// The board's wiring (`at`: "" for the default module, "variant x: "
    /// for a variant): hub-core's check on the lowered profile, then the PTA
    /// lines and undriven hardware against the chip and the driven lines.
    fn check_pins(&self, b: &Board, host: &Chip, at: &str, f: &mut Vec<Finding>) {
        let mut push = |severity, message: String| {
            f.push(Finding {
                severity,
                subject: b.id.clone(),
                message,
            })
        };
        // The hub's own wiring check, on the value the firmware would get.
        let p = match self.lower(b) {
            Ok(p) => p,
            Err(e) => return push(Severity::Error, format!("{at}{e}")),
        };
        if let Err(i) = p.check() {
            push(Severity::Error, format!("{at}BoardProfile::check: {i}"));
        }
        // Straps and the info lines once, for the default module.
        for s in p.straps().filter(|_| at.is_empty()) {
            let (sev, what) = match s {
                hp::Strap::FlashVoltage(g) => (
                    Severity::Warning,
                    format!("GPIO{g} drives the flash-voltage strap (MTDI): low at every reset"),
                ),
                hp::Strap::DownloadMode(g) => (
                    Severity::Info,
                    format!("GPIO{g} is the download-mode strap"),
                ),
                hp::Strap::Benign(g) => (
                    Severity::Info,
                    format!("GPIO{g} is a strapping pin (default level at reset)"),
                ),
            };
            push(sev, what);
        }
        // What only the full description allows.
        // The other lines, to check the PTA lines and undriven hardware
        // against (hub-core's check also sees the PTA lines; undriven
        // hardware it never sees).
        let mut driven = BTreeSet::new();
        collect_pins(
            &hp::BoardProfile {
                pta: hp::Pta::NONE,
                ..p
            },
            &mut driven,
        );
        let mut extra: BTreeMap<u8, String> = BTreeMap::new();
        if let Some(pta) = &b.pta {
            let h = &pta.host;
            for (g, what) in [
                (h.request, "request"),
                (h.grant, "grant"),
                (h.priority, "priority"),
                (h.tx_line, "tx_line"),
            ] {
                if let Some(other) = extra.insert(g, format!("PTA {what}")) {
                    push(
                        Severity::Error,
                        format!("{at}GPIO{g} is both PTA {what} and {other}"),
                    );
                }
                if driven.contains(&g) {
                    push(
                        Severity::Error,
                        format!("{at}PTA line GPIO{g} is also a driven line"),
                    );
                }
                if let Some(why) = unusable_pin(host, b, g) {
                    push(Severity::Error, format!("{at}PTA {what} on GPIO{g}: {why}"));
                }
            }
        }
        for x in &b.present {
            for g in &x.pins {
                if let Some(why) = unusable_pin(host, b, *g) {
                    push(
                        Severity::Error,
                        format!("{at}GPIO{g} of the {} (present, not driven): {why}", x.kind),
                    );
                }
                if let Some(other) = extra.insert(*g, x.kind.clone()) {
                    push(
                        Severity::Error,
                        format!(
                            "{at}GPIO{g} of the {} (present, not driven) is also {other}",
                            x.kind
                        ),
                    );
                }
                if driven.contains(g) {
                    push(
                        Severity::Error,
                        format!(
                            "{at}GPIO{g} of the {} (present, not driven) is also a driven line",
                            x.kind
                        ),
                    );
                }
            }
            if at.is_empty() {
                push(
                    Severity::Info,
                    format!(
                        "{}{} present, not driven",
                        x.kind,
                        x.part.as_ref().map(|p| format!(" {p}")).unwrap_or_default()
                    ),
                );
            }
        }
    }

    fn check_memory(&self, b: &Board, host: &Chip, f: &mut Vec<Finding>) {
        let mut push = |severity, message: String| {
            f.push(Finding {
                severity,
                subject: b.id.clone(),
                message,
            })
        };
        let gpio = host.gpio.as_ref();
        // The board's PSRAM and every variant's, against the chip's facts.
        let psrams = b.host.psram.iter().map(|p| (String::new(), p)).chain(
            b.variants
                .iter()
                .filter_map(|v| v.psram.as_ref().map(|p| (format!("variant {}: ", v.id), p))),
        );
        for (at, ps) in psrams {
            if ps.in_package && ps.pins.is_some() {
                push(
                    Severity::Error,
                    format!("{at}in-package PSRAM has no pins of its own"),
                );
            }
            if ps.in_package && gpio.and_then(|g| g.in_package_psram_cs).is_none() {
                push(
                    Severity::Error,
                    format!("{at}in-package PSRAM on a chip without one"),
                );
            }
            if ps.mode == PsramMode::Octal && gpio.and_then(|g| g.octal_psram.as_ref()).is_none() {
                push(
                    Severity::Error,
                    format!("{at}octal PSRAM on a chip without it"),
                );
            }
        }
        if let Some(ps) = &b.host.psram
            && !ps.usable
        {
            let cs = gpio.and_then(|g| g.in_package_psram_cs);
            let mut used = BTreeSet::new();
            if let Ok(p) = self.lower(b) {
                collect_pins(&p, &mut used);
            }
            match cs {
                Some(cs) if ps.in_package && used.contains(&cs) => push(
                    Severity::Warning,
                    format!(
                        "unusable in-package PSRAM: GPIO{cs} (its chip select) is a driven line; images must be \
                         built without PSRAM and drive GPIO{cs} low only with the flash bus idle (gateway lines::quiet_low)"
                    ),
                ),
                _ => push(
                    Severity::Info,
                    "PSRAM present but not usable: images built without PSRAM".into(),
                ),
            }
        }
        match self.layouts.get(&b.host.layout) {
            Some(l) if l.flash_mb > b.host.flash.size_mb => push(
                Severity::Error,
                format!(
                    "layout {} needs {} MB of flash, the board has {}",
                    l.id, l.flash_mb, b.host.flash.size_mb
                ),
            ),
            Some(_) => {}
            None => push(
                Severity::Error,
                format!("unknown layout {:?}", b.host.layout),
            ),
        }
        let mut ids = BTreeSet::new();
        for v in &b.variants {
            if !ids.insert(&v.id) {
                push(Severity::Error, format!("variant {} twice", v.id));
            }
            match self.layouts.get(&v.layout) {
                Some(l) if l.flash_mb > v.flash_mb => push(
                    Severity::Error,
                    format!("variant {}: layout {} does not fit", v.id, l.id),
                ),
                Some(_) => {}
                None => push(
                    Severity::Error,
                    format!("variant {}: unknown layout {:?}", v.id, v.layout),
                ),
            }
        }
        if b.status == Status::Untested {
            push(
                Severity::Warning,
                "untested: pins from vendor sources only; no unit has run the hub".into(),
            );
        }
    }
}

const MIB: u32 = 1024 * 1024;

/// `mb` MiB in bytes, as `Memory` holds them (u32).
fn mib(mb: u32) -> Result<u32, String> {
    mb.checked_mul(MIB)
        .ok_or_else(|| format!("{mb} MB does not fit the profile's u32 byte count"))
}

fn protocol(p: Protocol) -> hp::Protocol {
    match p {
        Protocol::Ezsp => hp::Protocol::Ezsp,
        Protocol::Zrhp => hp::Protocol::Zrhp,
        Protocol::Znp => hp::Protocol::Znp,
    }
}

fn leak(s: &str) -> &'static str {
    Box::leak(s.to_owned().into_boxed_str())
}

fn out(o: &Out) -> hp::Output {
    hp::Output {
        gpio: o.gpio,
        active_high: o.active == Level::High,
        open_drain: o.drive == Drive::OpenDrain,
    }
}

/// Every GPIO the profile drives or reads (as `BoardProfile::pins`, which
/// is private).
pub fn collect_pins(p: &hp::BoardProfile, s: &mut BTreeSet<u8>) {
    s.extend([p.uart.tx, p.uart.rx]);
    s.extend(p.uart.rts);
    s.extend(p.uart.cts);
    s.extend(p.control.reset.map(|r| r.gpio));
    s.insert(p.control.boot().gpio);
    match p.ethernet {
        hp::Ethernet::None => {}
        hp::Ethernet::Rmii {
            mdc,
            mdio,
            clock,
            power,
            reset,
            ..
        } => {
            s.extend([mdc, mdio, clock.pin().0]);
            s.extend(power.map(|o| o.gpio));
            s.extend(reset.map(|o| o.gpio));
            s.extend(hp::RMII_DATA_PINS);
        }
        hp::Ethernet::W5500 { pins } => s.extend(pins),
        hp::Ethernet::W5500NoReset { pins } | hp::Ethernet::Ch390 { pins } => s.extend(pins),
    }
    match p.led {
        hp::Led::None => {}
        hp::Led::Rgb { rgb } => s.extend(rgb.map(|o| o.gpio)),
        hp::Led::Single { led } => {
            s.insert(led.gpio);
        }
        hp::Led::Pair { network, zigbee } => s.extend([network.gpio, zigbee.gpio]),
    }
    s.extend(p.button.map(|b| b.gpio));
    s.extend(p.uart_mux.map(|o| o.gpio));
    s.extend(p.buzzer.map(|o| o.gpio));
    if let Some(l) = p.pta.lines {
        s.extend([l.request, l.priority, l.grant, l.tx_line]);
    }
}

/// The board as fitted with module variant `v`: its flash, PSRAM and layout.
pub(crate) fn with_variant(b: &Board, v: &Variant) -> Board {
    let mut x = b.clone();
    x.host.flash.size_mb = v.flash_mb;
    x.host.psram = v.psram.clone();
    x.host.layout = v.layout.clone();
    x
}

/// Why `gpio` cannot carry a line on board `b` (host chip `chip`): missing,
/// flash, PSRAM in use, or the console's pins. `None`: usable. Direction is
/// not checked (PTA lines and undriven hardware have none the hub drives).
fn unusable_pin(chip: &Chip, b: &Board, gpio: u8) -> Option<String> {
    let g = chip.gpio.as_ref()?;
    let sets = (|| {
        Ok::<_, String>((
            ranges(&g.output)?,
            ranges(&g.input_only)?,
            ranges(&g.flash)?,
            g.octal_psram.as_deref().map(ranges).transpose()?,
        ))
    })();
    let (output, input_only, flash, octal) = match sets {
        Ok(x) => x,
        Err(e) => {
            return Some(format!(
                "the {} chip file's GPIO sets do not parse ({e})",
                chip.id
            ));
        }
    };
    let psram = b.host.psram.as_ref().filter(|p| p.usable);
    if flash.contains(&gpio) {
        Some("a flash pin".into())
    } else if !output.contains(&gpio) && !input_only.contains(&gpio) {
        Some(format!("no such GPIO on the {}", chip.id))
    } else if psram.is_some_and(|p| p.in_package) && g.in_package_psram_cs == Some(gpio) {
        Some("the in-package PSRAM's chip select".into())
    } else if psram.is_some_and(|p| p.mode == PsramMode::Octal)
        && octal.is_some_and(|o| o.contains(&gpio))
    {
        Some("an octal PSRAM pin".into())
    } else if psram
        .and_then(|p| p.pins)
        .is_some_and(|p| p.cs == gpio || p.clk == gpio)
    {
        Some("the PSRAM chip's chip select or clock".into())
    } else if b.host.console == Console::Uart0 && g.uart0.contains(&gpio) {
        Some("the UART0 console".into())
    } else if matches!(b.host.console, Console::TinyusbCdc | Console::UsbSerialJtag)
        && g.usb.is_some_and(|u| u.contains(&gpio))
    {
        Some("the USB console".into())
    } else {
        None
    }
}

fn check_chip(c: &Chip, f: &mut Vec<Finding>) {
    let mut push = |message: String| {
        f.push(Finding {
            severity: Severity::Error,
            subject: format!("chip {}", c.id),
            message,
        })
    };
    if c.schema != 1 {
        push(format!("schema {} (this compiler reads 1)", c.schema));
    }
    if c.roles.is_empty() {
        push("no roles (host, ncp)".into());
    }
    if c.roles.contains(&ChipRole::Host)
        && (c.gpio.is_none() || c.idf_target.is_none() || c.rust_target.is_none())
    {
        push("a host chip needs gpio, idf_target and rust_target".into());
    }
    if let Some(g) = &c.gpio {
        for (what, s) in [
            ("output", Some(&g.output)),
            ("input_only", Some(&g.input_only)),
            ("flash", Some(&g.flash)),
            ("octal_psram", g.octal_psram.as_ref()),
        ] {
            if let Some(Err(e)) = s.map(|s| ranges(s)) {
                push(format!("gpio.{what}: {e}"));
            }
        }
    }
}

fn check_layout(l: &Layout, f: &mut Vec<Finding>) {
    let mut push = |message: String| {
        f.push(Finding {
            severity: Severity::Error,
            subject: format!("layout {}", l.id),
            message,
        })
    };
    if l.schema != 1 {
        push(format!("schema {} (this compiler reads 1)", l.schema));
    }
    // u64: offsets and sizes from a file may not add up within u32.
    let mut end = 0x9000u64; // the partition table at 0x8000 takes 4 KiB
    for p in &l.partitions {
        let align = if p.kind == "app" { 0x1_0000 } else { 0x1000 };
        if p.offset % align != 0 || p.size % 0x1000 != 0 {
            push(format!(
                "{}: offset {:#x} / size {:#x} not aligned ({align:#x})",
                p.name, p.offset, p.size
            ));
        }
        if u64::from(p.offset) < end {
            push(format!(
                "{}: at {:#x}, overlaps what ends at {end:#x}",
                p.name, p.offset
            ));
        }
        end = u64::from(p.offset) + u64::from(p.size);
    }
    if end > u64::from(l.flash_mb) * u64::from(MIB) {
        push(format!("ends at {end:#x}, past {} MB", l.flash_mb));
    }
}

/// Parses `"0-21,33-48"`.
pub fn ranges(s: &str) -> Result<BTreeSet<u8>, String> {
    let mut out = BTreeSet::new();
    for part in s.split(',').map(str::trim).filter(|p| !p.is_empty()) {
        let (a, b) = part.split_once('-').unwrap_or((part, part));
        let (a, b): (u8, u8) = (
            a.parse().map_err(|_| format!("bad range {part:?}"))?,
            b.parse().map_err(|_| format!("bad range {part:?}"))?,
        );
        if a > b {
            return Err(format!("bad range {part:?}"));
        }
        out.extend(a..=b);
    }
    Ok(out)
}

/// The rows of an ESP-IDF partition CSV (comments and blank lines left
/// out; offsets and sizes in hex, decimal, `K` or `M`).
pub fn parse_csv(text: &str) -> Result<Vec<Partition>, String> {
    let num = |s: &str| -> Result<u32, String> {
        let s = s.trim();
        let bad = |e: &dyn std::fmt::Display| format!("{s:?}: {e}");
        if let Some(h) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
            u32::from_str_radix(h, 16).map_err(|e| bad(&e))
        } else if let Some(k) = s.strip_suffix('K') {
            k.parse::<u32>()
                .map_err(|e| bad(&e))?
                .checked_mul(1024)
                .ok_or_else(|| bad(&"too large"))
        } else if let Some(m) = s.strip_suffix('M') {
            m.parse::<u32>()
                .map_err(|e| bad(&e))?
                .checked_mul(MIB)
                .ok_or_else(|| bad(&"too large"))
        } else {
            s.parse().map_err(|e| bad(&e))
        }
    };
    let mut out = Vec::new();
    for line in text.lines() {
        let line = line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let c: Vec<&str> = line.split(',').map(str::trim).collect();
        if c.len() < 5 {
            return Err(format!("short row {line:?}"));
        }
        out.push(Partition {
            name: c[0].into(),
            kind: c[1].into(),
            subtype: c[2].into(),
            offset: num(c[3])?,
            size: num(c[4])?,
        });
    }
    Ok(out)
}

/// The name of a board's `hub_core::profile` constant.
pub fn const_name(b: &Board) -> String {
    b.rust_const
        .clone()
        .unwrap_or_else(|| b.id.to_ascii_uppercase().replace('-', "_"))
}

fn rs_out(o: &hp::Output) -> String {
    match (o.active_high, o.open_drain) {
        (true, false) => format!("Output::high({})", o.gpio),
        (false, false) => format!("Output::low({})", o.gpio),
        (false, true) => format!("Output::low_od({})", o.gpio),
        (true, true) => format!(
            "Output {{ gpio: {}, active_high: true, open_drain: true }}",
            o.gpio
        ),
    }
}

fn rs_opt<T>(x: &Option<T>, f: impl Fn(&T) -> String) -> String {
    x.as_ref()
        .map_or_else(|| "None".into(), |v| format!("Some({})", f(v)))
}

fn rs_line(l: &hp::LineSpec) -> String {
    format!("LineSpec {{ baud: {}, flow: {} }}", l.baud, l.flow)
}

fn rs_bytes(n: u32) -> String {
    if n != 0 && n.is_multiple_of(MIB) {
        format!("{} * MIB", n / MIB)
    } else {
        n.to_string()
    }
}

/// Where the generated profile constants go, relative to the repository root.
pub const PROFILES_RS: &str = "crates/hub-core/src/generated/profiles.rs";

/// The `hub_core::profile` constants as Rust source, one per board sorted
/// by id, for `include!` in `crates/hub-core/src/profile.rs`
/// ([`PROFILES_RS`]). Deterministic: the same registry gives the same bytes.
pub fn gen_profiles(defs: &Defs) -> Result<String, String> {
    let mut s = String::from(
        "// @generated by tools/boardc (`cargo run --bin boardc -- gen`) from boards/boards/*.\n\
         // Do not edit: change the board file and regenerate. Included by\n\
         // crates/hub-core/src/profile.rs.\n",
    );
    for b in defs.boards.values() {
        let p = defs.lower(b).map_err(|e| format!("{}: {e}", b.id))?;
        let file = defs.registry_path(&defs.board_files[&b.id])?;
        let u = &p.uart;
        let c = &p.control;
        let loader = match c.loader {
            hp::NcpLoader::EspRom { boot, hold_ms } => format!(
                "NcpLoader::EspRom {{ boot: {}, hold_ms: {hold_ms} }}",
                rs_out(&boot)
            ),
            hp::NcpLoader::GeckoUart {
                boot,
                baud,
                setup_ms,
                release_ms,
                sealed,
            } => format!(
                "NcpLoader::GeckoUart {{ boot: {}, baud: {baud}, setup_ms: {setup_ms}, release_ms: {release_ms}, sealed: {sealed} }}",
                rs_out(&boot)
            ),
            hp::NcpLoader::TiRom { boot, dio, hold_ms } => {
                format!(
                    "NcpLoader::TiRom {{ boot: {}, dio: {dio}, hold_ms: {hold_ms} }}",
                    rs_out(&boot)
                )
            }
        };
        let ethernet = match p.ethernet {
            hp::Ethernet::None => "Ethernet::None".into(),
            hp::Ethernet::Rmii {
                phy,
                mdc,
                mdio,
                clock,
                power,
                reset,
                phy_addr,
            } => format!(
                "Ethernet::Rmii {{\n        phy: Phy::{phy:?},\n        mdc: {mdc},\n        mdio: {mdio},\n        clock: RmiiClock::{clock:?},\n        power: {},\n        reset: {},\n        phy_addr: {phy_addr},\n    }}",
                rs_opt(&power, rs_out),
                rs_opt(&reset, rs_out)
            ),
            hp::Ethernet::W5500 { pins } => format!("Ethernet::W5500 {{ pins: {pins:?} }}"),
            hp::Ethernet::W5500NoReset { pins } => {
                format!("Ethernet::W5500NoReset {{ pins: {pins:?} }}")
            }
            hp::Ethernet::Ch390 { pins } => format!("Ethernet::Ch390 {{ pins: {pins:?} }}"),
        };
        let led = match p.led {
            hp::Led::None => "Led::None".into(),
            hp::Led::Single { led } => format!("Led::Single {{ led: {} }}", rs_out(&led)),
            hp::Led::Pair { network, zigbee } => format!(
                "Led::Pair {{ network: {}, zigbee: {} }}",
                rs_out(&network),
                rs_out(&zigbee)
            ),
            hp::Led::Rgb { rgb } => format!(
                "Led::Rgb {{ rgb: [{}, {}, {}] }}",
                rs_out(&rgb[0]),
                rs_out(&rgb[1]),
                rs_out(&rgb[2])
            ),
        };
        let m = &p.memory;
        let _ = write!(
            s,
            "\n/// {title}: `{file}` ({status}).\n\
             pub const {cname}: BoardProfile = BoardProfile {{\n    \
             id: {id:?},\n    \
             name: {name:?},\n    \
             host: HostChip::{host:?},\n    \
             ncp: NcpChip::{ncp:?},\n    \
             uart: NcpUart {{\n        port: {port},\n        tx: {tx},\n        rx: {rx},\n        rts: {rts:?},\n        cts: {cts:?},\n        \
             line: {line},\n        fallback: {fallback},\n        boost: {boost},\n        protocol: Protocol::{proto:?},\n        other: {other},\n    }},\n    \
             control: NcpControl {{ reset: {reset}, reset_ms: {reset_ms}, loader: {loader} }},\n    \
             ethernet: {ethernet},\n    \
             led: {led},\n    \
             button: {button},\n    \
             console: Console::{console:?},\n    \
             memory: Memory {{ flash: {flash}, psram: {psram}, psram_pins: {pp:?}, layout: FlashLayout::{layout:?} }},\n    \
             pta: {pta},\n    \
             uart_mux: {mux},\n    \
             buzzer: {buzzer},\n    \
             untested: {untested},\n}};\n",
            name = p.name,
            file = file,
            title = b.name,
            status = match b.status {
                Status::HilQualified => "hil-qualified",
                Status::FieldTested => "field-tested",
                Status::BringUp => "bring-up",
                Status::Untested => "untested",
            },
            cname = const_name(b),
            id = p.id,
            host = p.host,
            ncp = p.ncp,
            port = u.port,
            tx = u.tx,
            rx = u.rx,
            rts = u.rts,
            cts = u.cts,
            line = rs_line(&u.line),
            fallback = rs_opt(&u.fallback, rs_line),
            boost = rs_opt(&u.boost, rs_line),
            proto = u.protocol,
            other = rs_opt(&u.other, |o| format!(
                "NcpLink {{ protocol: Protocol::{:?}, line: {}, fallback: {}, boost: {} }}",
                o.protocol,
                rs_line(&o.line),
                rs_opt(&o.fallback, rs_line),
                rs_opt(&o.boost, rs_line)
            )),
            reset = rs_opt(&c.reset, rs_out),
            reset_ms = c.reset_ms,
            button = rs_opt(&p.button, |x| format!(
                "Input {{ gpio: {}, active_low: {}, pull_up: {} }}",
                x.gpio, x.active_low, x.pull_up
            )),
            console = p.console,
            flash = rs_bytes(m.flash),
            psram = rs_bytes(m.psram),
            pp = m.psram_pins,
            layout = m.layout,
            pta = match p.pta {
                hp::Pta {
                    lines: None,
                    enabled: false,
                } => "Pta::NONE".to_string(),
                hp::Pta { lines, enabled } => format!(
                    "Pta {{ lines: {}, enabled: {enabled} }}",
                    rs_opt(&lines, |l| format!(
                        "PtaLines {{ request: {}, priority: {}, grant: {}, tx_line: {} }}",
                        l.request, l.priority, l.grant, l.tx_line
                    ))
                ),
            },
            mux = rs_opt(&p.uart_mux, rs_out),
            buzzer = rs_opt(&p.buzzer, rs_out),
            untested = p.untested,
        );
    }
    Ok(s)
}

/// The JSON Schemas of the definition files, by file name.
pub fn schemas() -> Vec<(&'static str, String)> {
    let one = |s: schemars::schema::RootSchema| serde_json::to_string_pretty(&s).unwrap() + "\n";
    vec![
        ("board.schema.json", one(schemars::schema_for!(Board))),
        ("chip.schema.json", one(schemars::schema_for!(Chip))),
        ("image.schema.json", one(schemars::schema_for!(Image))),
        ("layout.schema.json", one(schemars::schema_for!(Layout))),
    ]
}
