//! Remote GP provisioning: GP Pairing Configuration, the Translation Table
//! and the Sink Table of other devices (the on-device GP bindings), as the
//! zigbee-rs NCP does it for the hub (ZRHP 7.11, `0x0A08`-`0x0A0D`).

use hub_coord::gp::{GpRequest, PairingConfiguration, pairing_config_flags};
use hub_coord::{ApsDst, CoordError, GpEvent};
use zigbee_gp::cluster::{ProxyTableRequest, client_cmd, server_cmd};
use zigbee_gp::config::{
    ApplicationInformation, PairingConfiguration as Configuration, PairingSecurity, SinkTableResponse,
    TranslationTableRequest, TranslationTableResponse, TranslationTableUpdate,
};
use zigbee_gp::sink::SinkTableRequest;
use zigbee_gp::types::{CommunicationMode, KeyType, SecurityLevel};

use crate::{
    HostSink, OWN, ZCL_CLUSTER_SPECIFIC, ZCL_DEFAULT_RESPONSE, ZCL_NO_DEFAULT_RESPONSE, ZCL_TO_CLIENT, convert,
};

/// Remote requests whose answers are awaited at once.
const MAX_REMOTE: usize = 8;
/// GP command payload of one unfragmented APS frame.
const MAX_PAYLOAD: usize = 79;

fn invalid(why: &'static str) -> CoordError {
    CoordError::Other(why.into())
}

/// Whether a frame answers a remote request (else it is one for the sink).
pub fn is_answer(specific: bool, to_client: bool, command_id: u8) -> bool {
    match (specific, to_client) {
        (false, _) => command_id == ZCL_DEFAULT_RESPONSE,
        (true, true) => {
            matches!(command_id, client_cmd::SINK_TABLE_RESPONSE | client_cmd::TRANSLATION_TABLE_RESPONSE)
        }
        (true, false) => command_id == server_cmd::PROXY_TABLE_RESPONSE,
    }
}

/// The event of an answer ([`is_answer`]).
pub fn answer(src_nwk: u16, zcl_tsn: u8, specific: bool, command_id: u8, p: &[u8]) -> Option<GpEvent> {
    let status = p.first().copied().unwrap_or(0xFF);
    let byte = |i: usize| p.get(i).copied().unwrap_or(0);
    Some(match command_id {
        _ if !specific => GpEvent::RemoteStatus {
            src_nwk,
            zcl_tsn,
            command_id: status,
            zcl_status: p.get(1).copied().unwrap_or(0xFF),
        },
        client_cmd::SINK_TABLE_RESPONSE => {
            // Without the keys in it; up to the first entry that cannot be
            // read.
            let (mut records, mut incomplete) = (Vec::new(), true);
            if let Ok(r) = SinkTableResponse::decode(p) {
                incomplete = false;
                for e in r.entries() {
                    match e {
                        Ok(e) => records.push(convert::record(&e)),
                        Err(_) => {
                            incomplete = true;
                            break;
                        }
                    }
                }
            }
            GpEvent::RemoteSinkTable { src_nwk, zcl_tsn, status, total: byte(1), start_index: byte(2), incomplete, records }
        }
        client_cmd::TRANSLATION_TABLE_RESPONSE => {
            let r = TranslationTableResponse::decode(p).ok().filter(|r| !r.additional_info);
            GpEvent::RemoteTranslationTable {
                src_nwk,
                zcl_tsn,
                status,
                // An options byte comes after the status.
                total: byte(2),
                start_index: byte(3),
                incomplete: r.is_none(),
                records: r
                    .map(|r| r.entries().map(|(g, t)| (convert::gpd_id(&g), convert::translation(&t))).collect())
                    .unwrap_or_default(),
            }
        }
        // Asked for by nobody in the hub yet.
        _ => return None,
    })
}

impl HostSink {
    /// Sends a remote request; its ZCL TSN.
    #[inline(never)]
    pub(crate) fn remote_request(&mut self, r: &GpRequest) -> Result<u8, CoordError> {
        let mut p = [0u8; MAX_PAYLOAD];
        let (dst, command_id, n, fc) = match r {
            GpRequest::PairingConfiguration(c) => {
                let n = self.pairing_configuration(c, &mut p)?;
                (c.dst, server_cmd::PAIRING_CONFIGURATION, Ok(n), 0)
            }
            GpRequest::TranslationUpdate { dst, action, gpd_id, translations } => {
                let records: Vec<_> = translations.iter().map(convert::translation_record).collect();
                let n = TranslationTableUpdate::encode(&convert::sink_gpd_id(gpd_id), *action, &records, &mut p);
                (*dst, server_cmd::TRANSLATION_TABLE_UPDATE, n, 0)
            }
            GpRequest::TranslationRequest { dst, start_index } => {
                let n = TranslationTableRequest { start_index: *start_index }.encode(&mut p);
                (*dst, server_cmd::TRANSLATION_TABLE_REQUEST, n, ZCL_NO_DEFAULT_RESPONSE)
            }
            GpRequest::RemoteSinkTableRequest { dst, index, gpd_id } => {
                let r = match index {
                    0xFF => SinkTableRequest::ByGpdId(convert::sink_gpd_id(gpd_id)),
                    i => SinkTableRequest::ByIndex(*i),
                };
                (*dst, server_cmd::SINK_TABLE_REQUEST, r.encode(&mut p), ZCL_NO_DEFAULT_RESPONSE)
            }
            GpRequest::RemoteProxyTableRequest { dst, index, gpd_id } => {
                let r = match index {
                    0xFF => ProxyTableRequest::ByGpdId(convert::sink_gpd_id(gpd_id)),
                    i => ProxyTableRequest::ByIndex(*i),
                };
                let fc = ZCL_NO_DEFAULT_RESPONSE | ZCL_TO_CLIENT;
                (*dst, client_cmd::PROXY_TABLE_REQUEST, r.encode(&mut p), fc)
            }
            GpRequest::SinkConfig { .. } | GpRequest::SinkCommissioning { .. } | GpRequest::SinkRemove { .. } => {
                return Err(CoordError::Unsupported);
            }
        };
        let n = n.map_err(|e| match e {
            zigbee_gp::Error::BufferFull => invalid("the Green Power command does not fit one frame"),
            _ => invalid("invalid Green Power command"),
        })?;
        if dst == OWN || dst >= 0xFFF8 {
            return Err(invalid("a Green Power target must be one device"));
        }
        let tsn = self.next_tsn();
        let mut zcl = Vec::with_capacity(3 + n);
        zcl.extend([ZCL_CLUSTER_SPECIFIC | fc, tsn, command_id]);
        zcl.extend(&p[..n]);
        self.aps(ApsDst::Nwk(dst), zcl);
        if self.remote.len() >= MAX_REMOTE {
            self.remote.pop_front();
        }
        self.remote.push_back((dst, tsn));
        Ok(tsn)
    }

    /// The engine never has a GPD's key: the sink puts it in.
    fn pairing_configuration(&self, c: &PairingConfiguration, out: &mut [u8]) -> Result<usize, CoordError> {
        use pairing_config_flags::*;
        let gpd_id = convert::sink_gpd_id(&c.gpd_id);
        let entry = self.entry(&gpd_id);
        let mut counter = c.frame_counter;
        let security = if c.flags & SECURITY != 0 {
            // Removing a pairing needs no key; the target ignores it.
            let removes = c.actions & 0x07 > hub_coord::gp::pairing_actions::REPLACE;
            let e = entry.filter(|e| e.key.is_some());
            let (level, key_type, key) = match e {
                Some(e) => (e.security_level, e.key_type, e.key.unwrap_or_default()),
                None if removes => (
                    SecurityLevel::from_bits(c.security_level),
                    KeyType::from_bits(c.key_type).map_err(|_| invalid("invalid key type"))?,
                    [0; 16],
                ),
                None => return Err(invalid("the device's Green Power key is not known: commission it again")),
            };
            counter = counter.max(e.map_or(0, |e| e.frame_counter));
            Some(PairingSecurity { level, key_type, key })
        } else {
            None
        };
        let mac_seq_cap = c.flags & MAC_SEQ_CAPABLE != 0;
        let groups: Vec<u8> = c.groups.iter().flat_map(|(g, a)| [g.to_le_bytes(), a.to_le_bytes()]).flatten().collect();
        let list = |v: &[u16]| -> Vec<u8> { v.iter().flat_map(|c| c.to_le_bytes()).collect() };
        let (server, client) = (list(&c.server_clusters), list(&c.client_clusters));
        Configuration {
            actions: c.actions,
            gpd_id,
            communication_mode: CommunicationMode::from_bits(c.communication_mode),
            mac_seq_cap,
            rx_on_cap: c.flags & RX_ON_CAPABLE != 0,
            fixed_location: c.flags & FIXED_LOCATION != 0,
            device_id: c.device_id,
            groups: &groups,
            assigned_alias: (c.flags & ASSIGNED_ALIAS != 0).then_some(c.assigned_alias),
            groupcast_radius: c.groupcast_radius,
            security,
            frame_counter: (security.is_some() || mac_seq_cap).then_some(counter),
            number_of_paired_endpoints: match c.paired {
                0x01 => c.endpoints.len() as u8,
                n => n,
            },
            paired_endpoints: &c.endpoints,
            application_information: (c.app_info != 0).then_some(ApplicationInformation {
                bits: c.app_info,
                manufacturer_id: (c.app_info & 0x01 != 0).then_some(c.manufacturer_id),
                model_id: (c.app_info & 0x02 != 0).then_some(c.model_id),
                gpd_commands: &c.gpd_commands,
                server_clusters: &server,
                client_clusters: &client,
                switch_information: &[],
                application_description: None,
            }),
        }
        .encode(out)
        .map_err(|_| invalid("invalid Green Power pairing configuration"))
    }
}
