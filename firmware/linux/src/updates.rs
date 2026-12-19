//! What the hub downloads and updates on its own (`docs/linux.md`,
//! "Updates and downloads"): automatic catalog updates (`catalog`), the
//! Zigbee device OTA image store (`ota`), the radio's firmware updates
//! (`ncp`); the hub's own update is [`crate::selfupdate`]'s.
//!
//! Each comes from the configuration (file, `ZRH_…`, `--…`: then it is
//! fixed, the API cannot change it), else from `updates.json` in the data
//! directory (`updates/set`: the web UI's settings), else its default (the
//! behaviour before these settings existed). The preset `small-flash`
//! (`updates_preset`) turns every automatic download off for a router with
//! a few megabytes of flash. A change takes effect at the next start
//! (`restart_required`).

use std::path::PathBuf;

use hub_devices::hub::ApiError;
use serde_json::{Value as J, json};

/// The settings file in the data directory.
pub const FILE: &str = "updates.json";

/// The Zigbee device OTA images (`ota_images`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Ota {
    /// Uploaded images are kept in `ota.bin` (`ota_store_mb`) for every
    /// device that needs them (default).
    #[default]
    Store,
    /// No image file: a client (Home Assistant) serves the image while the
    /// device downloads it; nothing is written to the data directory.
    Stream,
    /// No device OTA through the hub.
    Off,
}

impl Ota {
    pub fn parse(s: &str) -> Option<Ota> {
        match s.to_ascii_lowercase().as_str() {
            "store" | "on" | "true" => Some(Ota::Store),
            "stream" => Some(Ota::Stream),
            "off" | "false" | "none" => Some(Ota::Off),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Ota::Store => "store",
            Ota::Stream => "stream",
            Ota::Off => "off",
        }
    }
}

/// The radio's firmware updates (`ncp_updates`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Ncp {
    /// Uploads, and the hub's own download of a release (default).
    #[default]
    Online,
    /// Uploads only (kept in RAM): the hub downloads nothing.
    Manual,
    /// None: `ncp/update/*` is refused.
    Off,
}

impl Ncp {
    pub fn parse(s: &str) -> Option<Ncp> {
        match s.to_ascii_lowercase().as_str() {
            "online" | "on" | "true" => Some(Ncp::Online),
            "manual" | "upload" => Some(Ncp::Manual),
            "off" | "false" | "none" => Some(Ncp::Off),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Ncp::Online => "online",
            Ncp::Manual => "manual",
            Ncp::Off => "off",
        }
    }
}

/// The settings in effect.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Policy {
    /// Automatic catalog updates (`catalog_updates`; by hand they stay
    /// possible).
    pub catalog: bool,
    pub ota: Ota,
    pub ncp: Ncp,
}

impl Default for Policy {
    fn default() -> Self {
        Self {
            catalog: true,
            ota: Ota::Store,
            ncp: Ncp::Online,
        }
    }
}

impl Policy {
    /// `updates_preset`: `default`, or `small-flash` (nothing downloaded
    /// or kept on its own).
    pub fn preset(name: &str) -> Option<Policy> {
        match name.to_ascii_lowercase().replace('_', "-").as_str() {
            "default" => Some(Policy::default()),
            "small-flash" => Some(Policy {
                catalog: false,
                ota: Ota::Stream,
                ncp: Ncp::Manual,
            }),
            _ => None,
        }
    }

    pub fn json(&self) -> J {
        json!({"catalog": self.catalog, "ota": self.ota.as_str(), "ncp": self.ncp.as_str()})
    }

    /// The fields of `v` present, applied; `fixed` ones refused.
    fn apply(&mut self, v: &J, fixed: &Configured) -> Result<bool, String> {
        let mut changed = false;
        if let Some(p) = v.get("preset").filter(|p| !p.is_null()) {
            let p = p
                .as_str()
                .and_then(Policy::preset)
                .ok_or("preset: default or small-flash")?;
            for (key, set) in [
                ("catalog", fixed.catalog.is_none()),
                ("ota", fixed.ota.is_none()),
                ("ncp", fixed.ncp.is_none()),
            ] {
                if set {
                    changed |= self.take(key, &p);
                }
            }
        }
        if let Some(b) = v.get("catalog").filter(|b| !b.is_null()) {
            let b = b.as_bool().ok_or("catalog: true or false")?;
            refuse_fixed("catalog", "catalog_updates", fixed.catalog.is_some())?;
            changed |= std::mem::replace(&mut self.catalog, b) != b;
        }
        if let Some(o) = v.get("ota").filter(|o| !o.is_null()) {
            let o = o
                .as_str()
                .and_then(Ota::parse)
                .ok_or("ota: store, stream or off")?;
            refuse_fixed("ota", "ota_images", fixed.ota.is_some())?;
            changed |= std::mem::replace(&mut self.ota, o) != o;
        }
        if let Some(n) = v.get("ncp").filter(|n| !n.is_null()) {
            let n = n
                .as_str()
                .and_then(Ncp::parse)
                .ok_or("ncp: online, manual or off")?;
            refuse_fixed("ncp", "ncp_updates", fixed.ncp.is_some())?;
            changed |= std::mem::replace(&mut self.ncp, n) != n;
        }
        Ok(changed)
    }

    fn take(&mut self, key: &str, from: &Policy) -> bool {
        let before = *self;
        match key {
            "catalog" => self.catalog = from.catalog,
            "ota" => self.ota = from.ota,
            _ => self.ncp = from.ncp,
        }
        before != *self
    }
}

fn refuse_fixed(key: &str, config_key: &str, fixed: bool) -> Result<(), String> {
    if fixed {
        Err(format!(
            "{key} is set in the hub's configuration ({config_key}): change it there"
        ))
    } else {
        Ok(())
    }
}

/// The configuration's settings (`None`: not set there).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Configured {
    pub catalog: Option<bool>,
    pub ota: Option<Ota>,
    pub ncp: Option<Ncp>,
}

impl Configured {
    /// The keys set in the configuration (`updates/get` `fixed`).
    fn keys(&self) -> Vec<&'static str> {
        let mut v = Vec::new();
        if self.catalog.is_some() {
            v.push("catalog");
        }
        if self.ota.is_some() {
            v.push("ota");
        }
        if self.ncp.is_some() {
            v.push("ncp");
        }
        v
    }
}

/// The settings in effect: the configuration's, then the stored ones
/// (`stored`: `updates.json`), then the defaults.
pub fn effective(cfg: &Configured, stored: Option<&str>) -> Policy {
    let mut p = Policy::default();
    if let Some(text) = stored {
        match serde_json::from_str::<J>(text)
            .map_err(|e| e.to_string())
            .and_then(|v| p.apply(&v, &Configured::default()))
        {
            Ok(_) => {}
            Err(e) => {
                log::warn!("{FILE}: {e} (the defaults are used)");
                p = Policy::default();
            }
        }
    }
    if let Some(c) = cfg.catalog {
        p.catalog = c;
    }
    if let Some(o) = cfg.ota {
        p.ota = o;
    }
    if let Some(n) = cfg.ncp {
        p.ncp = n;
    }
    p
}

/// `updates/get`, `updates/set` (maintenance feature `updates`).
pub struct Hook {
    pub file: PathBuf,
    pub configured: Configured,
    /// In effect since the start.
    pub running: Policy,
    /// The hub's own update ([`crate::selfupdate::Settings::json`]).
    pub self_update: J,
    /// The data directory's file system (`hub/system` `disk`).
    pub disk: Box<dyn Fn() -> J + Send>,
}

impl Hook {
    fn stored(&self) -> Policy {
        effective(
            &self.configured,
            std::fs::read_to_string(&self.file).ok().as_deref(),
        )
    }

    fn get(&self) -> J {
        let next = self.stored();
        json!({
            "running": self.running.json(),
            "next": next.json(),
            "restart_required": next != self.running,
            "fixed": self.configured.keys(),
            "self_update": self.self_update,
            "disk": (self.disk)(),
        })
    }

    fn set(&mut self, req: &J) -> Result<J, ApiError> {
        let mut next = self.stored();
        next.apply(req, &self.configured)
            .map_err(|e| ApiError::new("invalid_value", e))?;
        let mut stored = next.json();
        for k in self.configured.keys() {
            if let Some(o) = stored.as_object_mut() {
                o.remove(k);
            }
        }
        crate::data::write_atomic(&self.file, stored.to_string().as_bytes(), 0o600)
            .map_err(|e| ApiError::new("failed", format!("{}: {e}", self.file.display())))?;
        log::info!(
            "update settings for the next start: {} ({FILE})",
            next.json()
        );
        Ok(self.get())
    }
}

impl hub_app::RequestHook for Hook {
    fn prefix(&self) -> &'static str {
        "updates/"
    }
    fn feature(&self) -> Option<&'static str> {
        Some("updates")
    }
    fn request(&mut self, ty: &str, req: &J) -> Result<J, ApiError> {
        match ty {
            "updates/get" => Ok(self.get()),
            "updates/set" => self.set(req),
            _ => Err(ApiError::new(
                "invalid_format",
                format!("unknown request {ty}"),
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hub_app::RequestHook;

    fn hook(name: &str, configured: Configured) -> Hook {
        let dir = crate::data::tests::scratch(name);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join(FILE);
        Hook {
            running: effective(&configured, None),
            file,
            configured,
            self_update: json!({"enabled": false}),
            disk: Box::new(|| json!({})),
        }
    }

    #[test]
    fn stored_settings_for_the_next_start_and_fixed_ones_refused() {
        let mut h = hook(
            "updates",
            Configured {
                ota: Some(Ota::Store),
                ..Default::default()
            },
        );
        let g = h.request("updates/get", &json!({})).unwrap();
        assert_eq!(
            g["running"],
            json!({"catalog": true, "ota": "store", "ncp": "online"})
        );
        assert_eq!(
            (g["restart_required"].clone(), g["fixed"].clone()),
            (json!(false), json!(["ota"]))
        );

        let e = h
            .request("updates/set", &json!({"ota": "stream"}))
            .unwrap_err();
        assert!(e.message.contains("ota_images"), "{}", e.message);
        assert!(!h.file.exists(), "nothing stored after a refusal");
        let e = h
            .request("updates/set", &json!({"ncp": "sometimes"}))
            .unwrap_err();
        assert_eq!(e.code, "invalid_value");

        // The preset sets what the configuration does not fix.
        let s = h
            .request("updates/set", &json!({"preset": "small-flash"}))
            .unwrap();
        assert_eq!(
            s["next"],
            json!({"catalog": false, "ota": "store", "ncp": "manual"})
        );
        assert_eq!(s["restart_required"], true);
        let stored: J = serde_json::from_str(&std::fs::read_to_string(&h.file).unwrap()).unwrap();
        assert_eq!(stored, json!({"catalog": false, "ncp": "manual"}));

        // The next start takes them; the configuration still wins.
        let next = effective(
            &Configured {
                ncp: Some(Ncp::Off),
                ..Default::default()
            },
            Some(&std::fs::read_to_string(&h.file).unwrap()),
        );
        assert_eq!(
            next,
            Policy {
                catalog: false,
                ota: Ota::Store,
                ncp: Ncp::Off
            }
        );
        // A damaged file: the defaults.
        assert_eq!(
            effective(&Configured::default(), Some("{\"ota\": 7}")),
            Policy::default()
        );
    }
}
