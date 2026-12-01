//! A remote radio over TCP instead of the MG24 (`docs/remote-radio.md`):
//! the setting in NVS `zrh/radio` (`hub/radio/set`, applied at the next
//! boot) and the link to the bridge. While it runs the MG24 is held in
//! reset and not probed; `ncp/update/*` (the MG24's firmware) is refused.
//! There is no reset line to a remote radio: the backends reset it in
//! software (`SYS_RESET`, ASH `RST`), and its firmware is not updated by
//! the hub. The backend on it starts in [`hub`](crate::hub).

#[cfg(feature = "remote-radio")]
pub use on::*;

#[cfg(not(feature = "remote-radio"))]
pub use off::*;

#[cfg(feature = "remote-radio")]
mod on {
    use std::sync::OnceLock;

    use hub_app::radio::RadioConfig;
    use hub_coord::BackendKind;
    use hub_link::TcpLink;

    use crate::settings;

    /// NVS `zrh/radio`: the setting's JSON.
    const KEY: &str = "radio";
    /// Longest setting read back.
    const MAX: usize = 512;

    static CONFIG: OnceLock<RadioConfig> = OnceLock::new();
    pub(crate) static LINK: OnceLock<(TcpLink, BackendKind)> = OnceLock::new();

    /// The stored setting.
    pub fn stored() -> Option<String> {
        settings::get_long(KEY, MAX)
    }

    /// Stores the setting for the next boot.
    pub fn store(json: &str) -> Result<(), String> {
        if json.len() >= MAX {
            return Err(format!("the radio setting is too long ({} B)", json.len()));
        }
        settings::set(KEY, Some(json))
    }

    /// The remote radio of this boot (`None`: the MG24).
    pub fn boot_config() -> Option<&'static RadioConfig> {
        let c = CONFIG.get_or_init(|| RadioConfig::load(stored().as_deref()));
        c.remote().is_some().then_some(c)
    }

    /// The remote radio's link and backend, when this boot runs on one.
    pub fn link() -> Option<&'static TcpLink> {
        LINK.get().map(|(l, _)| l)
    }

    /// The backend on the remote radio.
    pub fn backend() -> Option<BackendKind> {
        LINK.get().map(|(_, k)| *k)
    }

    /// The refusal of the MG24's requests while a remote radio runs.
    pub fn busy() -> Option<String> {
        link().map(|l| {
            format!(
                "the hub runs on the remote radio {} (Settings › Zigbee radio): the MG24 is held in reset and its firmware \
                 is not updated meanwhile; a remote radio's firmware is not updated by the hub",
                l.url()
            )
        })
    }

    /// `hub` on the console.
    pub fn status_text() -> String {
        LINK.get().map_or(String::new(), |(l, k)| format!("radio: {} ({k} backend)\r\n", l.status().summary()))
    }
}

/// An image without the feature `remote-radio` (the SLZB-06's): the board's
/// radio only.
#[cfg(not(feature = "remote-radio"))]
mod off {
    use hub_coord::BackendKind;

    /// No remote radio (uninhabited).
    pub enum Off {}

    impl Off {
        pub fn url(&self) -> &str {
            match *self {}
        }

        pub fn kick(&self) {
            match *self {}
        }
    }

    pub fn boot_config() -> Option<&'static Off> {
        None
    }

    pub fn link() -> Option<&'static Off> {
        None
    }

    pub fn backend() -> Option<BackendKind> {
        None
    }

    pub fn busy() -> Option<String> {
        None
    }

    pub fn status_text() -> String {
        String::new()
    }
}
