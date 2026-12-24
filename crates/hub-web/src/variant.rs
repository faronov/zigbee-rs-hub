use std::string::String;
use std::vec::Vec;

/// Feature sections of the page and its modules, `<!-- NAME:start -->` …
/// `<!-- NAME:end -->` (or `// NAME:start` in a script): `advanced` (the
/// manual ZCL/Tuya console), `ota` (the Updates tab: Zigbee device OTA),
/// and inside it `store` (uploads into the OTA image store) and `stream`
/// (serving an OTA file from the browser tab, for images without a store);
/// `gateway` (the gateway firmware's storage claim, firmware update and
/// Ethernet); `dev` (the developer edition: its tools always on) and
/// `devmode` (`advanced` without `dev`: the console behind the hub's
/// developer mode, Settings › Hub); `hx` (the network health's extras:
/// the counters, the energy scans and the light scan, a device's hours);
/// `tiup` (the TI radio's streamed update: the loader of its module);
/// `report` (the problem reports' buttons and their module's loader);
/// `hub` (not `gateway`: the S3 hub, ZBBridge-PR2 and Linux images, whose
/// zigbee-rs ESP radio can need the whole image set for its flash);
/// `matter` (Settings › Matter: the Matter bridge's card); `linux` (the
/// Linux hub's update settings and own update: the loaders of their module
/// `upd`);
/// `gstore` (`gateway` without `tiup`: the radio image stored before it is
/// flashed, the Dongle Max's MG24: the zigbee-rs NCP from the release
/// mirror); `iram` (Settings › Hub: the second heap's row).
// Sorted, one entry per line: additions from parallel pull requests merge
// without conflicts (CONTRIBUTING.md, "Registries and lists").
#[rustfmt::skip]
pub const SECTIONS: &[&str] = &[
    "advanced",
    "dev",
    "devmode",
    "gateway",
    "gstore",
    "hub",
    "hx",
    "iram",
    "linux",
    "matter",
    "ota",
    "report",
    "store",
    "stream",
    "tiup",
];

/// The page features of a build (the crate's cargo features).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Features {
    pub advanced: bool,
    pub ota: bool,
    pub ota_store: bool,
    pub gateway: bool,
    pub dev: bool,
    /// The network health's extras (hub-app `health-extras`: every image
    /// but the 4 MB S3's).
    pub health_extras: bool,
    /// The TI radio's streamed update through its ROM bootloader (the
    /// gateway images with `ti-bsl`: the lite edition's), only with
    /// `gateway`.
    pub ti_update: bool,
    /// The problem reports (module `rep`): the images with room for them.
    pub report: bool,
    /// The Matter bridge's card (the builds with `hub-matter`: the Linux
    /// hub, zrh-pr2-matter; both have `report`).
    pub matter: bool,
    /// The Linux hub (firmware/linux): its update settings and own update
    /// (module `upd`).
    pub linux: bool,
    /// Part of the Rust heap is in the classic ESP32's IRAM
    /// (docs/iram-heap.md): the row that shows it.
    pub iram: bool,
}

impl Features {
    /// Every distinct combination: `ota_store` implies `ota`, `dev`
    /// implies `advanced`, `ti_update` implies `gateway`; `matter` only
    /// with `report` (the builds with the bridge have room for both);
    /// `linux` only as the Linux hub builds it, `iram` as the lite edition's
    /// images do.
    #[allow(dead_code)]
    pub fn all() -> Vec<Features> {
        let mut v = Vec::new();
        for (report, health_extras, matter) in
            [(false, false, false), (false, true, false), (true, false, false), (true, true, false), (true, false, true), (true, true, true)]
        {
            for (gateway, ti_update) in [(false, false), (true, false), (true, true)] {
                for (advanced, dev) in [(false, false), (true, false), (true, true)] {
                    for (ota, ota_store) in [(false, false), (true, false), (true, true)] {
                        v.push(Features { advanced, ota, ota_store, gateway, dev, health_extras, ti_update, report, matter, linux: false, iram: false });
                    }
                }
            }
        }
        // The Linux hub's (firmware/linux).
        let linux = Features { advanced: true, ota: true, ota_store: true, health_extras: true, report: true, matter: true, ..Default::default() };
        v.push(Features { linux: true, ..linux });
        // The images with the IRAM heap (zrh-gw03).
        v.push(Features { ota: true, gateway: true, health_extras: true, ti_update: true, iram: true, ..Default::default() });
        v
    }

    /// The sections a build includes.
    pub fn sections(self) -> [(&'static str, bool); SECTIONS.len()] {
        let ota = self.ota || self.ota_store;
        let advanced = self.advanced || self.dev;
        [
            ("advanced", advanced),
            ("dev", self.dev),
            ("devmode", advanced && !self.dev),
            ("gateway", self.gateway),
            ("gstore", self.gateway && !self.ti_update),
            ("hub", !self.gateway),
            ("hx", self.health_extras),
            ("iram", self.iram),
            ("linux", self.linux),
            ("matter", self.matter),
            ("ota", ota),
            ("report", self.report),
            ("store", self.ota_store),
            ("stream", ota && !self.ota_store),
            ("tiup", self.ti_update),
        ]
    }
}

/// The page with the sections of `on` kept and the others left out.
pub fn select(src: &str, on: &[(&str, bool)]) -> Result<String, &'static str> {
    let mut out = String::with_capacity(src.len());
    // Open sections, outermost first; a line is kept when all are.
    let mut open: Vec<(&str, bool)> = Vec::new();
    for line in src.lines() {
        let t = line.trim();
        let marker = t
            .strip_prefix("<!-- ")
            .and_then(|m| m.strip_suffix(" -->"))
            .or_else(|| t.strip_prefix("// "))
            .and_then(|m| m.rsplit_once(':'))
            .filter(|(name, _)| SECTIONS.contains(name));
        match marker {
            Some((name, "start")) => {
                if open.iter().any(|(n, _)| *n == name) {
                    return Err("feature section inside itself");
                }
                let keep = on.iter().find(|(n, _)| *n == name).ok_or("feature section not selected")?.1;
                open.push((name, keep));
            }
            Some((name, "end")) => {
                if open.last().is_none_or(|(n, _)| *n != name) {
                    return Err("unexpected feature section end");
                }
                open.pop();
            }
            _ if open.iter().all(|(_, keep)| *keep) => {
                out.push_str(line);
                out.push('\n');
            }
            _ => {}
        }
    }
    if !open.is_empty() {
        return Err("unterminated feature section");
    }
    Ok(out)
}
