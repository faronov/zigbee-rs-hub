//! What the current NCP session can do (design §2.4). One value per
//! session: ZRHP renegotiates after every NCP restart or update, so the
//! values can change between sessions.

use crate::BackendKind;

/// Who holds the authoritative network state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OwnershipModel {
    /// The host store (ZRHP): the backend decides ownership.
    HostStore,
    /// The NCP's own non-volatile memory (EZSP, ZNP): the hub compares
    /// the NCP's identity with its ownership tag.
    NcpNv,
}

/// Table capacities of the NCP (`None`: not reported).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Tables {
    /// Child table.
    pub children: Option<u16>,
    /// Address map cache.
    pub address_map: Option<u16>,
    /// Source route cache.
    pub source_routes: Option<u16>,
    /// Group (multicast) table.
    pub multicast: Option<u16>,
    /// Neighbor table.
    pub neighbors: Option<u16>,
    /// Route table.
    pub routes: Option<u16>,
    /// Binding table.
    pub bindings: Option<u16>,
    /// Link key cache.
    pub link_keys: Option<u16>,
}

/// Green Power support.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct GpSupport {
    /// There is a GP sink: the NCP's, or the hub's behind this backend
    /// ([`host_sink`](Self::host_sink)).
    pub sink: bool,
    /// The sink runs on the hub: the backend hands over the frames for the
    /// GP endpoint and refuses [`Request::Gp`](crate::Request::Gp).
    pub host_sink: bool,
    /// GPDs in the coordinator's own radio range are heard. Without it a
    /// router with a GP proxy near them is required.
    pub direct: bool,
    /// The coordinator can answer a GPD it hears: bidirectional
    /// commissioning without another proxy.
    pub bidirectional: bool,
    /// The NCP runs a GP proxy.
    pub proxy: bool,
    /// Sink table capacity.
    pub sink_table: Option<u16>,
}

/// Radio operations.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RadioOps {
    /// Energy scan.
    pub energy_scan: bool,
    /// Active (beacon) scan.
    pub active_scan: bool,
    /// Channel change.
    pub channel: bool,
    /// TX power setting.
    pub tx_power: bool,
    /// The TX power range `(min, max)` in dBm the NCP reports (ZRHP
    /// capacities 20/21); `None` when it reports none.
    pub tx_power_range: Option<(i8, i8)>,
    /// Forming takes a PAN ID and a network key; `false`: the NCP picks
    /// both itself (ZiGate), and `network/reset` refuses a `pan_id` before
    /// it erases anything.
    pub form_ids: bool,
}

/// Backup and restore support.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct BackupSupport {
    /// Network backup export.
    pub export: bool,
    /// The export may include keys.
    pub export_keys: bool,
    /// Restore from a backup.
    pub restore: bool,
}

/// Install-code joining (`docs/install-codes.md`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct InstallCodeSupport {
    /// The trust center takes a device's install-code link key
    /// ([`NetworkAdmin::install_code_add`](crate::NetworkAdmin::install_code_add)).
    pub keys: bool,
    /// Joining can be opened to devices with an install code only
    /// ([`Request::PermitJoin`](crate::Request::PermitJoin)
    /// `install_codes_only`).
    pub only_policy: bool,
}

/// How the NCP firmware is updated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FwUpdateMethod {
    /// ZRHP `FW_*` streaming into the inactive A/B slot.
    ZrhpAb,
    /// Gecko bootloader, XMODEM transfer of a GBL file.
    GeckoXmodem,
    /// TI ROM serial bootloader.
    TiRomBsl,
}

/// Capabilities of one NCP session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Capabilities {
    /// Protocol.
    pub backend: BackendKind,
    /// Where the network state lives.
    pub ownership: OwnershipModel,
    /// APS requests the NCP accepts at once.
    pub max_in_flight: u16,
    /// Largest unfragmented APS payload.
    pub max_asdu: u16,
    /// APS fragmentation.
    pub fragmentation: bool,
    /// Group membership of the hub's endpoints.
    pub group_membership: bool,
    /// Table capacities.
    pub tables: Tables,
    /// Green Power.
    pub gp: GpSupport,
    /// Wi-Fi coexistence (PTA).
    pub coex: bool,
    /// Radio operations.
    pub radio: RadioOps,
    /// Backup and restore.
    pub backup: BackupSupport,
    /// NCP firmware update.
    pub fw_update: Option<FwUpdateMethod>,
    /// NCP diagnostics (counters, tables).
    pub diagnostics: bool,
    /// Install-code joining.
    pub install_codes: InstallCodeSupport,
    /// The NCP reports the Route Records it receives, so the passive map
    /// has the whole path of a device behind routers: EmberZNet and
    /// Z-Stack always, the zigbee-rs NCP with `EVT_ROUTE_RECORD`
    /// negotiated (capability bit 26, `host_caps` bit5).
    pub route_records: bool,
    /// The coordinator's node descriptor manufacturer code can be set at
    /// run time ([`Request::ManufacturerCode`](crate::Request::ManufacturerCode)):
    /// EZSP `setManufacturerCode`, ZRHP `NWK_SET_MANUFACTURER_CODE` (an
    /// older zigbee-rs NCP refuses it as unsupported); not Z-Stack.
    pub manufacturer_code: bool,
}

impl Capabilities {
    /// There is a Green Power sink: the radio's own (a zigbee-rs one always
    /// has it, whether its firmware says so or not) or the hub's.
    pub fn green_power(&self) -> bool {
        self.gp.sink || self.backend == BackendKind::Zrhp
    }

    /// Groups the hub endpoint can be in: the radio's group table, less the
    /// entry kept for the hub's own Green Power sink (whether a device uses
    /// it yet or not).
    pub fn hub_groups(&self) -> Option<u16> {
        Some(
            self.tables
                .multicast?
                .saturating_sub(self.gp.host_sink.into()),
        )
    }
}
