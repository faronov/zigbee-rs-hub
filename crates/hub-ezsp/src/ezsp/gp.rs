//! Green Power frames of the NCP's GP stub (`dGpSend`, 0x00C6, and
//! `gpepIncomingMessageHandler`, 0x00C5): the layouts in the
//! `command-functions.h` and `ezsp-frame-utilities.c` of Gecko SDK 4.0.2,
//! 4.1.0, 4.2.1, 4.2.4, 4.3.1 and 4.4.2 (EZSP 8–13) and Simplicity SDK
//! 2024.6.0, 2024.12.3, 2025.6.0, 2025.6.3, 2025.12.4, 2026.6.0 and
//! 2026.12.0 (14, 16, 17, 18, 18, 19, 20): the same in all of them.

use super::command::EncodeError;
use super::wire::{DecodeError, Reader, Writer};

/// `bidirectionalInfo`: the GPD listens after this frame.
const RX_AFTER_TX: u8 = 0x01;
/// `EMBER_SUCCESS` / `SL_ZIGBEE_GP_STATUS_OK`: the NCP has the GPD in a
/// table of its own and verified (and decrypted) the frame.
const STATUS_OK: u8 = 0;

/// `EmberGpAddress`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GpAddress {
    /// ApplicationID 0b000.
    SrcId(u32),
    /// ApplicationID 0b010 (little-endian).
    Ieee { ieee: [u8; 8], endpoint: u8 },
}

impl GpAddress {
    fn write(&self, w: &mut Writer) {
        match self {
            // The source ID twice: the union's second half is filler.
            GpAddress::SrcId(s) => {
                w.u8(0);
                w.u32(*s);
                w.u32(*s);
                w.u8(0);
            }
            GpAddress::Ieee { ieee, endpoint } => {
                w.u8(2);
                w.bytes(ieee);
                w.u8(*endpoint);
            }
        }
    }

    fn read(r: &mut Reader<'_>) -> Result<GpAddress, DecodeError> {
        let app = r.u8()?;
        let id: [u8; 8] = r.array()?;
        let endpoint = r.u8()?;
        match app {
            0 => Ok(GpAddress::SrcId(u32::from_le_bytes([
                id[4], id[5], id[6], id[7],
            ]))),
            2 => Ok(GpAddress::Ieee { ieee: id, endpoint }),
            _ => Err(DecodeError::Invalid("GP application ID")),
        }
    }
}

/// `dGpSend`: a GPDF for the GPD's next receive window. The NCP queues
/// one for all GPDs and ignores the lifetime (bellows' notes on EmberZNet).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GpSend {
    /// Queue it (else: drop the queued one).
    pub add: bool,
    /// GPD.
    pub address: GpAddress,
    /// GPD command.
    pub command_id: u8,
    /// Its payload.
    pub payload: Vec<u8>,
    /// Handle of the `dGpSentHandler` callback.
    pub handle: u8,
    /// Time to live, ms.
    pub lifetime_ms: u16,
}

impl GpSend {
    pub(super) fn write(&self, w: &mut Writer) -> Result<(), EncodeError> {
        if self.payload.len() > 255 {
            return Err(EncodeError::TooLong(self.payload.len()));
        }
        w.bool(self.add);
        w.bool(false); // useCca
        self.address.write(w);
        w.u8(self.command_id);
        w.len_prefixed(&self.payload);
        w.u8(self.handle);
        w.u16(self.lifetime_ms);
        Ok(())
    }

    pub(super) fn read(r: &mut Reader<'_>) -> Result<GpSend, DecodeError> {
        let add = r.bool()?;
        r.bool()?;
        Ok(GpSend {
            add,
            address: GpAddress::read(r)?,
            command_id: r.u8()?,
            payload: r.len_prefixed()?,
            handle: r.u8()?,
            lifetime_ms: r.u16()?,
        })
    }
}

/// `gpepIncomingMessageHandler`: a GPDF the NCP's radio heard.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GpepIncoming {
    /// Raw status ([`GpepIncoming::opened`]).
    pub status: u8,
    /// GPP-GPD link.
    pub link: u8,
    /// MAC sequence number.
    pub sequence: u8,
    /// GPD.
    pub address: GpAddress,
    /// Security level of the frame.
    pub security_level: u8,
    /// Its key: 0 a shared one, else an individual one.
    pub key_type: u8,
    /// Auto-Commissioning bit.
    pub auto_commissioning: bool,
    /// The GPD listens after this frame.
    pub rx_after_tx: bool,
    /// Security frame counter.
    pub frame_counter: u32,
    /// GPD command.
    pub command_id: u8,
    /// MIC.
    pub mic: u32,
    /// The NCP's Proxy Table entry, 0xFF none.
    pub proxy_index: u8,
    /// GPD command payload.
    pub payload: Vec<u8>,
}

impl GpepIncoming {
    /// The NCP verified and decrypted the frame itself. In any other case
    /// the frame is as it was on air.
    pub fn opened(&self) -> bool {
        self.status == STATUS_OK && self.security_level >= 2
    }

    /// Fields after these are left (`sl_zigbee_rx_packet_info_t` of the
    /// newer versions, which the firmware does not append).
    pub fn decode(params: &[u8]) -> Result<GpepIncoming, DecodeError> {
        let r = &mut Reader::new(params);
        Ok(GpepIncoming {
            status: r.u8()?,
            link: r.u8()?,
            sequence: r.u8()?,
            address: GpAddress::read(r)?,
            security_level: r.u8()?,
            key_type: r.u8()?,
            auto_commissioning: r.bool()?,
            rx_after_tx: r.u8()? & RX_AFTER_TX != 0,
            frame_counter: r.u32()?,
            command_id: r.u8()?,
            mic: r.u32()?,
            proxy_index: r.u8()?,
            payload: r.len_prefixed()?,
        })
    }

    /// NCP side.
    pub fn encode(&self) -> Vec<u8> {
        let mut w = Writer::new();
        w.u8(self.status);
        w.u8(self.link);
        w.u8(self.sequence);
        self.address.write(&mut w);
        w.u8(self.security_level);
        w.u8(self.key_type);
        w.bool(self.auto_commissioning);
        w.u8(u8::from(self.rx_after_tx) * RX_AFTER_TX);
        w.u32(self.frame_counter);
        w.u8(self.command_id);
        w.u32(self.mic);
        w.u8(self.proxy_index);
        w.len_prefixed(&self.payload);
        w.into_inner()
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Command, EzspVersion, Response, Status, StatusFamily, StatusKind};
    use super::*;

    /// A PTM 215Z press on an EFR32 with EZSP 13 (zigpy/bellows #746).
    #[test]
    fn a_captured_frame_decodes() {
        let hex = "7fdbc1009eea43009eea43000002010000c116000010153064adff00";
        let raw: Vec<u8> = (0..hex.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
            .collect();
        let f = GpepIncoming::decode(&raw).unwrap();
        assert_eq!(f.address, GpAddress::SrcId(0x0043_EA9E));
        assert_eq!((f.security_level, f.key_type), (2, 1));
        assert_eq!(
            (f.frame_counter, f.command_id, f.sequence),
            (0x16C1, 0x10, 0xC1)
        );
        assert_eq!(f.mic.to_le_bytes(), [0x15, 0x30, 0x64, 0xAD]);
        assert!(!f.opened() && !f.rx_after_tx && f.payload.is_empty());
        assert_eq!(f.encode(), raw);
        // Bytes after the known fields are left; a short frame is refused.
        let longer = [&raw[..], &[0; 16]].concat();
        assert_eq!(GpepIncoming::decode(&longer), Ok(f));
        assert!(GpepIncoming::decode(&raw[..27]).is_err());
    }

    #[test]
    fn a_send_has_the_sdk_layout() {
        let send = Command::DGpSend(GpSend {
            add: true,
            address: GpAddress::SrcId(0x0061_7C5E),
            command_id: 0xF0,
            payload: vec![0x12, 0x34],
            handle: 7,
            lifetime_ms: 0x7530,
        });
        for v in [8, 13, 14, 16, 17, 18, 19, 20].map(EzspVersion::new) {
            let p = send.encode_params(v).unwrap();
            assert_eq!(
                p,
                [
                    1, 0, 0, 0x5E, 0x7C, 0x61, 0, 0x5E, 0x7C, 0x61, 0, 0, 0xF0, 2, 0x12, 0x34, 7,
                    0x30, 0x75
                ]
            );
            assert_eq!(Command::decode(0x00C6, v, &p), Ok(Some(send.clone())));
            let status = Status::for_version(v, StatusFamily::Ember, StatusKind::Success).unwrap();
            let r = Response::DGpSend { status };
            let p = r.encode_params(v).unwrap();
            assert_eq!(p.len(), if v.uses_sl_status() { 4 } else { 1 });
            assert_eq!(Response::decode(0x00C6, v, &p), Ok(r));
        }
    }
}
