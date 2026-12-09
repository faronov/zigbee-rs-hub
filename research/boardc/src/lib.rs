//! RFC 0001 proof of concept: a host-side board compiler.
//!
//! `defs/` holds chips, boards, partition layouts, resource profiles,
//! editions and images as TOML. [`Defs::load`] reads them, [`Defs::validate`]
//! checks them (the hub's own `BoardProfile::check` plus what only a full
//! description allows), [`Defs::lower`] turns a board into the
//! `hub_core::profile::BoardProfile` the firmware uses today and
//! [`gen_rust`] writes that value as Rust source. Nothing here runs on a
//! device.

pub mod model;

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use hub_core::profile as hp;
use model::*;

/// Everything under `defs/`, keyed by id (sorted: deterministic output).
#[derive(Debug, Default)]
pub struct Defs {
    pub chips: BTreeMap<String, Chip>,
    pub boards: BTreeMap<String, Board>,
    pub layouts: BTreeMap<String, Layout>,
    pub resources: BTreeMap<String, ResourceProfile>,
    pub editions: BTreeMap<String, Edition>,
    pub images: BTreeMap<String, Image>,
    /// The file each board came from.
    pub board_files: BTreeMap<String, PathBuf>,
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

fn files(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let Ok(rd) = std::fs::read_dir(dir) else {
        return out;
    };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            out.extend(files(&p));
        } else if p.extension().is_some_and(|x| x == "toml") {
            out.push(p);
        }
    }
    out.sort();
    out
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
    /// Reads `root` (`defs/`). Any unreadable, malformed or duplicate file
    /// is an error: nothing is skipped.
    pub fn load(root: &Path) -> Result<Defs, String> {
        let mut d = Defs::default();
        for p in files(&root.join("chips")) {
            let c: Chip = read(&p)?;
            insert(&mut d.chips, c.id.clone(), c, &p)?;
        }
        for p in files(&root.join("boards")) {
            let b: Board = read(&p)?;
            d.board_files.insert(b.id.clone(), p.clone());
            insert(&mut d.boards, b.id.clone(), b, &p)?;
        }
        for p in files(&root.join("layouts")) {
            let l: Layout = read(&p)?;
            insert(&mut d.layouts, l.id.clone(), l, &p)?;
        }
        for p in files(&root.join("profiles/resources")) {
            let r: ResourceProfile = read(&p)?;
            insert(&mut d.resources, r.id.clone(), r, &p)?;
        }
        for p in files(&root.join("profiles/editions")) {
            let e: Edition = read(&p)?;
            insert(&mut d.editions, e.id.clone(), e, &p)?;
        }
        for p in files(&root.join("images")) {
            let i: Image = read(&p)?;
            insert(&mut d.images, i.id.clone(), i, &p)?;
        }
        Ok(d)
    }

    /// The board as `hub_core::profile::BoardProfile` (strings leaked: a
    /// host tool's one-shot value).
    pub fn lower(&self, b: &Board) -> Result<hp::BoardProfile, String> {
        let host = match b.host.chip.as_str() {
            "esp32" => hp::HostChip::Esp32,
            "esp32s3" => hp::HostChip::Esp32S3,
            c => {
                return Err(format!("host chip {c:?} has no hub_core::profile::HostChip"));
            }
        };
        let ncp = match b.ncp.chip.as_str() {
            "esp32h2" => hp::NcpChip::Esp32H2,
            "efr32mg24" => hp::NcpChip::Efr32Mg24,
            "efr32mg21" => hp::NcpChip::Efr32Mg21,
            "cc2652" => hp::NcpChip::Cc2652,
            c => return Err(format!("NCP chip {c:?} has no hub_core::profile::NcpChip")),
        };
        let line = |l: &Line| hp::LineSpec { baud: l.baud, flow: l.flow };
        let uart = hp::NcpUart {
            port: b.link.host_uart,
            tx: b.link.host.tx,
            rx: b.link.host.rx,
            rts: b.link.host.rts,
            cts: b.link.host.cts,
            line: line(&b.link.line),
            fallback: b.link.fallback.as_ref().map(line),
            boost: b.link.boost.as_ref().map(line),
        };
        let r = &b.ncp.reset;
        let control = hp::NcpControl {
            reset: Some(hp::Output { gpio: r.gpio, active_high: r.active == Level::High, open_drain: r.drive == Drive::OpenDrain }),
            reset_ms: r.pulse_ms,
            loader: match &b.ncp.loader {
                Loader::EspRom { boot, hold_ms } => hp::NcpLoader::EspRom { boot: out(boot), hold_ms: *hold_ms },
                Loader::GeckoUart { boot, baud, setup_ms, release_ms } => {
                    hp::NcpLoader::GeckoUart { boot: out(boot), baud: *baud, setup_ms: *setup_ms, release_ms: *release_ms }
                }
                Loader::TiRom { boot, dio, hold_ms } => hp::NcpLoader::TiRom { boot: out(boot), dio: *dio, hold_ms: *hold_ms },
            },
        };
        let ethernet = match &b.ethernet {
            None => hp::Ethernet::None,
            Some(Ethernet::Rmii { phy, mdc, mdio, clock, power, reset, phy_addr }) => hp::Ethernet::Rmii {
                phy: match phy {
                    Phy::Ip101 => hp::Phy::Ip101,
                    Phy::Lan8720 => hp::Phy::Lan8720,
                },
                mdc: *mdc,
                mdio: *mdio,
                clock: match clock {
                    RmiiClock::InGpio0 => hp::RmiiClock::InGpio0,
                    RmiiClock::OutGpio17 => hp::RmiiClock::OutGpio17,
                },
                power: power.as_ref().map(out),
                reset: reset.as_ref().map(out),
                phy_addr: *phy_addr,
            },
            Some(Ethernet::W5500Spi { sclk, mosi, miso, cs, int, reset }) => {
                hp::Ethernet::W5500 { pins: [*sclk, *mosi, *miso, *cs, *int, *reset] }
            }
        };
        let led_out = |l: &Led| hp::Output { gpio: l.gpio, active_high: l.active == Level::High, open_drain: false };
        let roles: Vec<LedRole> = b.leds.iter().map(|l| l.role).collect();
        let led = match roles.as_slice() {
            [] => hp::Led::None,
            [LedRole::Status] => hp::Led::Single { led: led_out(&b.leds[0]) },
            [LedRole::Network, LedRole::Zigbee] => hp::Led::Pair { network: led_out(&b.leds[0]), zigbee: led_out(&b.leds[1]) },
            [LedRole::Red, LedRole::Green, LedRole::Blue] => {
                hp::Led::Rgb { rgb: [led_out(&b.leds[0]), led_out(&b.leds[1]), led_out(&b.leds[2])] }
            }
            other => {
                return Err(format!("LED roles {other:?}: no hub LED driver for them (status | network+zigbee | red+green+blue)"));
            }
        };
        let psram = b.host.psram.as_ref().filter(|p| p.usable);
        let memory = hp::Memory {
            flash: b.host.flash.size_mb * MIB,
            psram: psram.map_or(0, |p| p.size_mb * MIB),
            psram_pins: psram.and_then(|p| p.pins).map(|p| [p.cs, p.clk]),
            layout: self.profile_layout(&b.host.layout)?,
        };
        let untested = b.status == Status::Untested;
        let name = if untested { format!("{} (untested)", b.name) } else { b.name.clone() };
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
            },
            memory,
            pta: b.pta.as_ref().is_some_and(|p| p.state == PtaState::Declared),
            uart_mux: b.uart_mux.as_ref().map(out),
            buzzer: b.buzzer.as_ref().map(out),
            untested,
        })
    }

    fn profile_layout(&self, id: &str) -> Result<hp::FlashLayout, String> {
        let l = self.layouts.get(id).ok_or_else(|| format!("unknown layout {id:?}"))?;
        Ok(match l.profile_layout.as_str() {
            "Safeboot4" => hp::FlashLayout::Safeboot4,
            "Safeboot8" => hp::FlashLayout::Safeboot8,
            "DongleStock16" => hp::FlashLayout::DongleStock16,
            "Gateway16" => hp::FlashLayout::Gateway16,
            "Lite4" => hp::FlashLayout::Lite4,
            "Safeboot16" => hp::FlashLayout::Safeboot16,
            o => return Err(format!("layout {id:?}: unknown FlashLayout {o:?}")),
        })
    }

    /// Every finding over every definition, sorted (errors last).
    pub fn validate(&self) -> Vec<Finding> {
        let mut f = Vec::new();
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
        let mut push = |severity, message: String| f.push(Finding { severity, subject: b.id.clone(), message });
        if b.schema != 1 {
            push(Severity::Error, format!("schema {} (this compiler reads 1)", b.schema));
        }
        if b.sources.is_empty() {
            push(Severity::Error, "no sources: every pin needs one".into());
        }
        let host = match self.chips.get(&b.host.chip) {
            Some(c) if c.roles.contains(&ChipRole::Host) => c,
            _ => {
                return push(Severity::Error, format!("host chip {:?} is not a host chip of defs/chips", b.host.chip));
            }
        };
        if !self.chips.get(&b.ncp.chip).is_some_and(|c| c.roles.contains(&ChipRole::Ncp)) {
            push(Severity::Error, format!("NCP chip {:?} is not an NCP chip of defs/chips", b.ncp.chip));
        }
        // The hub's own wiring check, on the value the firmware would get.
        let p = match self.lower(b) {
            Ok(p) => p,
            Err(e) => return push(Severity::Error, e),
        };
        if let Err(i) = p.check() {
            push(Severity::Error, format!("BoardProfile::check: {i}"));
        }
        for s in p.straps() {
            let (sev, what) = match s {
                hp::Strap::FlashVoltage(g) => {
                    (Severity::Warning, format!("GPIO{g} drives the flash-voltage strap (MTDI): low at every reset"))
                }
                hp::Strap::DownloadMode(g) => (Severity::Info, format!("GPIO{g} is the download-mode strap")),
                hp::Strap::Benign(g) => (Severity::Info, format!("GPIO{g} is a strapping pin (default level at reset)")),
            };
            push(sev, what);
        }
        // What only the full description allows.
        let mut driven = BTreeSet::new();
        collect_pins(&p, &mut driven);
        if let Some(pta) = &b.pta {
            for g in [pta.host.request, pta.host.grant, pta.host.priority, pta.host.tx_line] {
                if driven.contains(&g) {
                    push(Severity::Error, format!("PTA line GPIO{g} is also a driven line"));
                }
            }
        }
        for x in &b.present {
            for g in &x.pins {
                if driven.contains(g) {
                    push(Severity::Error, format!("GPIO{g} of the {} (present, not driven) is also a driven line", x.kind));
                }
            }
            push(Severity::Info, format!("{}{} present, not driven", x.kind, x.part.as_ref().map(|p| format!(" {p}")).unwrap_or_default()));
        }
        match &b.link.ncp {
            None => push(Severity::Info, "NCP side of the link not described".into()),
            Some(n) => {
                let h = &b.link.host;
                if h.rts.is_some() != n.cts.is_some() || h.cts.is_some() != n.rts.is_some() {
                    push(Severity::Error, "flow-control lines described on one side of the link only".into());
                }
            }
        }
        self.check_memory(b, host, f);
    }

    fn check_memory(&self, b: &Board, host: &Chip, f: &mut Vec<Finding>) {
        let mut push = |severity, message: String| f.push(Finding { severity, subject: b.id.clone(), message });
        let gpio = host.gpio.as_ref();
        // The board's PSRAM and every variant's, against the chip's facts.
        let psrams = b
            .host
            .psram
            .iter()
            .map(|p| (String::new(), p))
            .chain(b.variants.iter().filter_map(|v| v.psram.as_ref().map(|p| (format!("variant {}: ", v.id), p))));
        for (at, ps) in psrams {
            if ps.in_package && ps.pins.is_some() {
                push(Severity::Error, format!("{at}in-package PSRAM has no pins of its own"));
            }
            if ps.in_package && gpio.and_then(|g| g.in_package_psram_cs).is_none() {
                push(Severity::Error, format!("{at}in-package PSRAM on a chip without one"));
            }
            if ps.mode == PsramMode::Octal && gpio.and_then(|g| g.octal_psram.as_ref()).is_none() {
                push(Severity::Error, format!("{at}octal PSRAM on a chip without it"));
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
                _ => push(Severity::Info, "PSRAM present but not usable: images built without PSRAM".into()),
            }
        }
        match self.layouts.get(&b.host.layout) {
            Some(l) if l.flash_mb > b.host.flash.size_mb => {
                push(Severity::Error, format!("layout {} needs {} MB of flash, the board has {}", l.id, l.flash_mb, b.host.flash.size_mb))
            }
            Some(_) => {}
            None => push(Severity::Error, format!("unknown layout {:?}", b.host.layout)),
        }
        let mut ids = BTreeSet::new();
        for v in &b.variants {
            if !ids.insert(&v.id) {
                push(Severity::Error, format!("variant {} twice", v.id));
            }
            match self.layouts.get(&v.layout) {
                Some(l) if l.flash_mb > v.flash_mb => push(Severity::Error, format!("variant {}: layout {} does not fit", v.id, l.id)),
                Some(_) => {}
                None => push(Severity::Error, format!("variant {}: unknown layout {:?}", v.id, v.layout)),
            }
        }
        if b.status == Status::Untested {
            push(Severity::Warning, "untested: pins from vendor sources only; no unit has run the hub".into());
        }
    }

    fn check_image(&self, i: &Image, f: &mut Vec<Finding>) {
        let mut push = |severity, message: String| f.push(Finding { severity, subject: format!("image {}", i.id), message });
        let Some(b) = self.boards.get(&i.board) else {
            return push(Severity::Error, format!("unknown board {:?}", i.board));
        };
        let Some(e) = self.editions.get(&i.edition) else {
            return push(Severity::Error, format!("unknown edition {:?}", i.edition));
        };
        let Some(r) = self.resources.get(&i.resources) else {
            return push(Severity::Error, format!("unknown resource profile {:?}", i.resources));
        };
        let layout = match &i.variant {
            None => b.host.layout.clone(),
            Some(v) => match b.variants.iter().find(|x| &x.id == v) {
                Some(x) => x.layout.clone(),
                None => {
                    return push(Severity::Error, format!("board {} has no variant {v:?}", b.id));
                }
            },
        };
        if layout != i.layout {
            push(Severity::Error, format!("layout {} is not the board's ({layout})", i.layout));
        }
        let psram = b.host.psram.as_ref().is_some_and(|p| p.usable);
        match e.requires.psram {
            Need::Required if !psram => push(Severity::Error, format!("edition {} needs PSRAM", e.id)),
            Need::Forbidden if psram => push(Severity::Error, format!("edition {} is for boards without PSRAM", e.id)),
            _ => {}
        }
        if r.no_psram_build && psram {
            push(Severity::Warning, format!("resource profile {} builds without PSRAM on a board with usable PSRAM", r.id));
        }
        if !psram && !r.no_psram_build {
            push(Severity::Error, format!("resource profile {} needs PSRAM; the board has none usable", r.id));
        }
        let flash_mb = match &i.variant {
            None => b.host.flash.size_mb,
            Some(v) => b.variants.iter().find(|x| &x.id == v).map_or(0, |x| x.flash_mb),
        };
        if flash_mb < e.requires.min_flash_mb {
            push(Severity::Error, format!("edition {} needs {} MB of flash, the board has {flash_mb}", e.id, e.requires.min_flash_mb));
        }
        if !e.requires.host_chips.is_empty() && !e.requires.host_chips.contains(&b.host.chip) {
            push(Severity::Error, format!("edition {} does not run on {}", e.id, b.host.chip));
        }
        for feat in &e.features {
            if !i.features.contains(feat) {
                push(Severity::Error, format!("edition {} needs feature {feat}", e.id));
            }
        }
        for s in &e.sdkconfig {
            if !i.sdkconfig.contains(s) {
                push(Severity::Error, format!("edition {} needs sdkconfig {s}", e.id));
            }
        }
        if !i.id.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-') {
            push(Severity::Error, "release board id: lower case, digits and '-' only".into());
        }
    }

    /// The build plan of an image: what `tools/build-hub-firmware.sh` and
    /// hub-release.yml run for it today, from its definition.
    pub fn plan(&self, id: &str) -> Result<Plan, String> {
        let i = self.images.get(id).ok_or_else(|| format!("unknown image {id:?}"))?;
        let b = &self.boards[&i.board];
        let chip = &self.chips[&b.host.chip];
        Ok(Plan {
            image: i.id.clone(),
            firmware: i.firmware.clone(),
            krate: i.krate.clone(),
            rust_target: chip.rust_target.clone().unwrap_or_default(),
            mcu: chip.idf_target.clone().unwrap_or_default(),
            sdkconfig_defaults: i.sdkconfig.join(";"),
            features: i.cargo_features.clone(),
            no_default_features: i.no_default_features,
            target_dir: i.target_dir.clone(),
            layout: i.layout.clone(),
            flash_size: format!("{}MB", b.host.flash.size_mb),
            resources: self.resources[&i.resources].rust.clone(),
        })
    }
}

/// One image's build, as data.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    pub image: String,
    pub firmware: String,
    pub krate: String,
    pub rust_target: String,
    pub mcu: String,
    pub sdkconfig_defaults: String,
    pub features: Vec<String>,
    pub no_default_features: bool,
    pub target_dir: String,
    pub layout: String,
    pub flash_size: String,
    pub resources: String,
}

impl Plan {
    /// The cargo command line (as a shell line, for review).
    pub fn command(&self) -> String {
        let nd = if self.no_default_features { " --no-default-features" } else { "" };
        let feats = if self.features.is_empty() { String::new() } else { format!(" --features {}", self.features.join(",")) };
        format!(
            "(cd {} && ESP_IDF_SDKCONFIG_DEFAULTS=\"{}\" MCU={} CARGO_TARGET_DIR=\"$root/{}\" cargo build --release --target {}{nd}{feats})",
            self.krate, self.sdkconfig_defaults, self.mcu, self.target_dir, self.rust_target
        )
    }
}

const MIB: u32 = 1024 * 1024;

fn leak(s: &str) -> &'static str {
    Box::leak(s.to_owned().into_boxed_str())
}

fn out(o: &Out) -> hp::Output {
    hp::Output { gpio: o.gpio, active_high: o.active == Level::High, open_drain: o.drive == Drive::OpenDrain }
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
        hp::Ethernet::Rmii { mdc, mdio, clock, power, reset, .. } => {
            s.extend([mdc, mdio, clock.pin().0]);
            s.extend(power.map(|o| o.gpio));
            s.extend(reset.map(|o| o.gpio));
            s.extend(hp::RMII_DATA_PINS);
        }
        hp::Ethernet::W5500 { pins } => s.extend(pins),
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
}

fn check_layout(l: &Layout, f: &mut Vec<Finding>) {
    let mut push = |message: String| f.push(Finding { severity: Severity::Error, subject: format!("layout {}", l.id), message });
    let mut end = 0x9000u32; // the partition table at 0x8000 takes 4 KiB
    for p in &l.partitions {
        let align = if p.kind == "app" { 0x1_0000 } else { 0x1000 };
        if p.offset % align != 0 || p.size % 0x1000 != 0 {
            push(format!("{}: offset {:#x} / size {:#x} not aligned ({align:#x})", p.name, p.offset, p.size));
        }
        if p.offset < end {
            push(format!("{}: at {:#x}, overlaps what ends at {end:#x}", p.name, p.offset));
        }
        end = p.offset + p.size;
    }
    if end > l.flash_mb * MIB {
        push(format!("ends at {end:#x}, past {} MB", l.flash_mb));
    }
}

/// Parses `"0-21,33-48"`.
pub fn ranges(s: &str) -> Result<BTreeSet<u8>, String> {
    let mut out = BTreeSet::new();
    for part in s.split(',').map(str::trim).filter(|p| !p.is_empty()) {
        let (a, b) = part.split_once('-').unwrap_or((part, part));
        let (a, b): (u8, u8) =
            (a.parse().map_err(|_| format!("bad range {part:?}"))?, b.parse().map_err(|_| format!("bad range {part:?}"))?);
        out.extend(a..=b);
    }
    Ok(out)
}

/// A partition CSV's rows (comments and blank lines left out).
pub fn parse_csv(text: &str) -> Result<Vec<Partition>, String> {
    let num = |s: &str| -> Result<u32, String> {
        let s = s.trim();
        if let Some(h) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
            u32::from_str_radix(h, 16).map_err(|e| format!("{s}: {e}"))
        } else if let Some(k) = s.strip_suffix('K') {
            Ok(k.parse::<u32>().map_err(|e| e.to_string())? * 1024)
        } else if let Some(m) = s.strip_suffix('M') {
            Ok(m.parse::<u32>().map_err(|e| e.to_string())? * MIB)
        } else {
            s.parse().map_err(|e| format!("{s}: {e}"))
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
        out.push(Partition { name: c[0].into(), kind: c[1].into(), subtype: c[2].into(), offset: num(c[3])?, size: num(c[4])? });
    }
    Ok(out)
}

/// A partition table as CSV (deterministic: the generator of phase 8).
pub fn gen_csv(l: &Layout) -> String {
    let mut s = format!("# Generated from research/boardc/defs/layouts ({}): {}\n", l.id, l.title);
    s.push_str("# Name,   Type, SubType,  Offset,   Size\n");
    for p in &l.partitions {
        let _ = writeln!(
            s,
            "{},{}{},{}{},{}{:#X},{}{:#X}",
            p.name,
            pad(&p.name, 9),
            p.kind,
            pad(&p.kind, 5),
            p.subtype,
            pad(&p.subtype, 9),
            p.offset,
            pad(&format!("{:#X}", p.offset), 9),
            p.size
        );
    }
    s.replace("0X", "0x")
}

fn pad(s: &str, w: usize) -> String {
    " ".repeat(w.saturating_sub(s.len()) + 1)
}

/// The const's name for a board id (`sonoff-zbbridge-pr2` →
/// `GEN_SONOFF_ZBBRIDGE_PR2`).
pub fn const_name(id: &str) -> String {
    format!("GEN_{}", id.to_ascii_uppercase().replace('-', "_"))
}

fn o(x: &hp::Output) -> String {
    format!("Output {{ gpio: {}, active_high: {}, open_drain: {} }}", x.gpio, x.active_high, x.open_drain)
}

fn opt<T>(x: &Option<T>, f: impl Fn(&T) -> String) -> String {
    x.as_ref().map_or("None".into(), |v| format!("Some({})", f(v)))
}

fn ls(l: &hp::LineSpec) -> String {
    format!("LineSpec {{ baud: {}, flow: {} }}", l.baud, l.flow)
}

/// The profiles as Rust source: one `pub const` per board, sorted by id,
/// for `use hub_core::profile::*` (deterministic: same input, same bytes).
pub fn gen_rust(defs: &Defs) -> Result<String, String> {
    let mut s = String::from(
        "// @generated by research/boardc (`cargo run -- gen-rust`) from research/boardc/defs/boards.\n\
         // Do not edit: change the board definition and regenerate.\n\n",
    );
    for b in defs.boards.values() {
        let p = defs.lower(b)?;
        let u = &p.uart;
        let loader = match p.control.loader {
            hp::NcpLoader::EspRom { boot, hold_ms } => format!("NcpLoader::EspRom {{ boot: {}, hold_ms: {hold_ms} }}", o(&boot)),
            hp::NcpLoader::GeckoUart { boot, baud, setup_ms, release_ms } => {
                format!("NcpLoader::GeckoUart {{ boot: {}, baud: {baud}, setup_ms: {setup_ms}, release_ms: {release_ms} }}", o(&boot))
            }
            hp::NcpLoader::TiRom { boot, dio, hold_ms } => {
                format!("NcpLoader::TiRom {{ boot: {}, dio: {dio}, hold_ms: {hold_ms} }}", o(&boot))
            }
        };
        let eth = match p.ethernet {
            hp::Ethernet::None => "Ethernet::None".into(),
            hp::Ethernet::Rmii { phy, mdc, mdio, clock, power, reset, phy_addr } => format!(
                "Ethernet::Rmii {{ phy: Phy::{phy:?}, mdc: {mdc}, mdio: {mdio}, clock: RmiiClock::{clock:?}, power: {}, reset: {}, phy_addr: {phy_addr} }}",
                opt(&power, o),
                opt(&reset, o)
            ),
            hp::Ethernet::W5500 { pins } => format!("Ethernet::W5500 {{ pins: {pins:?} }}"),
        };
        let led = match p.led {
            hp::Led::None => "Led::None".into(),
            hp::Led::Single { led } => format!("Led::Single {{ led: {} }}", o(&led)),
            hp::Led::Pair { network, zigbee } => format!("Led::Pair {{ network: {}, zigbee: {} }}", o(&network), o(&zigbee)),
            hp::Led::Rgb { rgb } => format!("Led::Rgb {{ rgb: [{}, {}, {}] }}", o(&rgb[0]), o(&rgb[1]), o(&rgb[2])),
        };
        let m = &p.memory;
        let _ = write!(
            s,
            "/// {name} (`{file}`).\n\
             pub const {cname}: BoardProfile = BoardProfile {{\n    \
             id: {id:?},\n    name: {name:?},\n    host: HostChip::{host:?},\n    ncp: NcpChip::{ncp:?},\n    \
             uart: NcpUart {{ port: {port}, tx: {tx}, rx: {rx}, rts: {rts:?}, cts: {cts:?}, line: {line}, fallback: {fb}, boost: {boost} }},\n    \
             control: NcpControl {{ reset: {reset}, reset_ms: {reset_ms}, loader: {loader} }},\n    \
             ethernet: {eth},\n    led: {led},\n    button: {button},\n    console: Console::{console:?},\n    \
             memory: Memory {{ flash: {flash}, psram: {psram}, psram_pins: {pp:?}, layout: FlashLayout::{layout:?} }},\n    \
             pta: {pta},\n    uart_mux: {mux},\n    buzzer: {buzzer},\n    untested: {untested},\n}};\n\n",
            name = p.name,
            file = defs.board_files[&b.id].iter().skip_while(|c| *c != "defs").collect::<PathBuf>().display(),
            cname = const_name(&b.id),
            id = p.id,
            host = p.host,
            ncp = p.ncp,
            port = u.port,
            tx = u.tx,
            rx = u.rx,
            rts = u.rts,
            cts = u.cts,
            line = ls(&u.line),
            fb = opt(&u.fallback, ls),
            boost = opt(&u.boost, ls),
            reset = opt(&p.control.reset, o),
            reset_ms = p.control.reset_ms,
            button = opt(&p.button, |b| format!("Input {{ gpio: {}, active_low: {}, pull_up: {} }}", b.gpio, b.active_low, b.pull_up)),
            console = p.console,
            flash = m.flash,
            psram = m.psram,
            pp = m.psram_pins,
            layout = m.layout,
            pta = p.pta,
            mux = opt(&p.uart_mux, o),
            buzzer = opt(&p.buzzer, o),
            untested = p.untested,
        );
    }
    let names: Vec<String> = defs.boards.keys().map(|id| format!("&{}", const_name(id))).collect();
    let _ = writeln!(
        s,
        "/// Every generated profile, sorted by id.\npub const GEN_ALL: [&BoardProfile; {}] = [{}];",
        names.len(),
        names.join(", ")
    );
    Ok(s)
}

/// The JSON Schemas of the definition files, by file name.
pub fn schemas() -> Vec<(&'static str, String)> {
    let one = |s: schemars::schema::RootSchema| serde_json::to_string_pretty(&s).unwrap() + "\n";
    vec![
        ("board.schema.json", one(schemars::schema_for!(Board))),
        ("chip.schema.json", one(schemars::schema_for!(Chip))),
        ("layout.schema.json", one(schemars::schema_for!(Layout))),
        ("resource-profile.schema.json", one(schemars::schema_for!(ResourceProfile))),
        ("edition.schema.json", one(schemars::schema_for!(Edition))),
        ("image.schema.json", one(schemars::schema_for!(Image))),
    ]
}
