//! Catalog modes (device-support 9.6): the whole catalog as a bank in
//! `hubdata` (`full`), or only the definitions of the devices present,
//! fetched shard by shard (`on_demand`). The default follows what the hub
//! has room for: boards with bank slots and PSRAM (8 MB and 16 MB flash,
//! the Linux hub) hold the full catalog; the 4 MB S3 and the lite edition
//! have no bank slots (on demand only), and boards without PSRAM keep to
//! on demand by default (a bank lookup's block buffer and decoding come out
//! of their heap), with `full` offered where the slots exist.

use zdef::sign::Manifest;

use super::store::bank_asset;

/// The mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// The whole catalog: a bank in the inactive slot, updated as a whole.
    Full,
    /// The definitions of the devices present, from their shards.
    OnDemand,
}

impl Mode {
    /// The API name.
    pub fn as_str(self) -> &'static str {
        match self {
            Mode::Full => "full",
            Mode::OnDemand => "on_demand",
        }
    }

    /// From the API name.
    pub fn parse(s: &str) -> Option<Mode> {
        match s {
            "full" => Some(Mode::Full),
            "on_demand" => Some(Mode::OnDemand),
            _ => None,
        }
    }
}

/// What a hub can hold and do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Profile {
    /// Size of a bank slot (0: none, on demand only).
    pub slot_size: u32,
    /// The full catalog by default where it fits (the platform: boards
    /// with PSRAM, the Linux hub).
    pub full_default: bool,
    /// The hub downloads the catalog itself (an image with TLS).
    pub self_fetch: bool,
}

impl Profile {
    /// Whether `full` is offered: bank slots, and the bank of `manifest`
    /// (when one is installed) fits them.
    pub fn full_available(&self, manifest: Option<&Manifest>) -> bool {
        cfg!(feature = "catalog-full")
            && self.slot_size > 0
            && manifest.is_none_or(|m| bank_asset(m, self.slot_size).is_some())
    }

    /// The mode a hub starts in.
    pub fn default_mode(&self) -> Mode {
        if self.slot_size > 0 && self.full_default { Mode::Full } else { Mode::OnDemand }
    }

    /// The mode in effect for the setting `chosen` (`full` without bank
    /// slots is on demand).
    pub fn effective(&self, chosen: Option<Mode>) -> Mode {
        match chosen {
            Some(Mode::Full) if self.slot_size == 0 => Mode::OnDemand,
            Some(m) => m,
            None => self.default_mode(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_per_profile() {
        let p = |slot_size, full_default| Profile { slot_size, full_default, self_fetch: false };
        // 8 MB / 16 MB with PSRAM, the Linux hub: full.
        assert_eq!(p(576 * 1024, true).default_mode(), Mode::Full);
        assert_eq!(p(256 * 1024, true).default_mode(), Mode::Full);
        // Without PSRAM: on demand, full offered (by an image with the
        // bank code).
        assert_eq!(p(576 * 1024, false).default_mode(), Mode::OnDemand);
        assert_eq!(p(576 * 1024, false).full_available(None), cfg!(feature = "catalog-full"));
        // The 4 MB S3 and the lite edition: no slots, on demand only.
        let small = p(0, true);
        assert_eq!(small.default_mode(), Mode::OnDemand);
        assert!(!small.full_available(None));
        assert_eq!(small.effective(Some(Mode::Full)), Mode::OnDemand);
        assert_eq!(p(576 * 1024, false).effective(Some(Mode::Full)), Mode::Full);
        assert_eq!(Mode::parse("on_demand"), Some(Mode::OnDemand));
        assert_eq!(Mode::parse("x"), None);
    }
}
