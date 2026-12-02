//! The platform's app slots as an update writes them (ESP-IDF's
//! `esp_ota_*` on the hubs: `zrh_espupdate::ota`), and the running image's
//! standing with the bootloader's rollback.

/// The running image's standing with the bootloader's rollback.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trial {
    /// No rollback in this firmware (the Dongle Max: SONOFF's bootloader).
    Off,
    /// On trial after an update: it confirms itself once healthy; a reset
    /// before that makes the bootloader leave it (the previous image, or
    /// the updater on the safeboot layout).
    Pending,
    /// Confirmed (or never on trial: installed over USB).
    Confirmed,
    /// Selected by an update, but the bootloader put it on no trial (one
    /// built without rollback, installed before the hub had it): no
    /// automatic rollback until the hub is flashed over USB once.
    NoRollback,
    /// Otadata says its trial already failed (`ABORTED`, `INVALID`): it
    /// runs only because a second entry selected it again. Never confirmed
    /// nor recorded as good.
    Failed,
}

impl Trial {
    /// As in `firmware/status`.
    pub fn as_str(self) -> &'static str {
        match self {
            Trial::Off => "off",
            Trial::Pending => "pending",
            Trial::Confirmed => "confirmed",
            Trial::NoRollback => "no_rollback",
            Trial::Failed => "failed",
        }
    }
}

/// The slot an update writes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    /// Partition label.
    pub label: String,
    /// Size.
    pub size: u32,
    /// Project and version of the application it holds.
    pub holds: Option<(String, String)>,
}

/// The platform's app slots.
pub trait OtaSlot: Send {
    /// Label of the running slot.
    fn running(&self) -> String;
    /// Version of the running image.
    fn version(&self) -> String;
    /// The slot an update writes (`None`: no other app slot).
    fn target(&self) -> Option<Target>;
    /// Starts writing `size` bytes into the target.
    fn begin(&mut self, size: u32) -> Result<(), String>;
    /// The next bytes.
    fn write(&mut self, data: &[u8]) -> Result<(), String>;
    /// Drops the writing begun (the target holds no valid image then).
    fn abort(&mut self);
    /// Ends the writing (success or not) and validates the whole image;
    /// its project and version.
    fn finish(&mut self) -> Result<(String, String), String>;
    /// Selects the target for the next boot.
    fn activate(&mut self) -> Result<(), String>;
    /// The running image's [`Trial`].
    fn trial(&self) -> Trial;
}
