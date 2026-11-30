//! MT frames over the UART (TI "Z-Stack Monitor and Test API", UNPI
//! transport): `SOF 0xFE, LEN, CMD0, CMD1, DATA[LEN], FCS`, where `FCS`
//! is the XOR of `LEN`, `CMD0`, `CMD1` and the data, `CMD0` is the frame
//! type (bits 7..5) and subsystem (bits 4..0), and `CMD1` the command ID.
//! `LEN` is at most 250 (TI MT; zigpy-znp and zigbee-herdsman enforce
//! the same).

/// Start of frame.
pub const SOF: u8 = 0xFE;
/// Largest data field.
pub const MAX_DATA: usize = 250;
/// Header and trailer around the data (SOF, LEN, CMD0, CMD1, FCS).
pub const OVERHEAD: usize = 5;

/// Frame type (`CMD0` bits 7..5).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FrameType {
    /// Poll (unused over UART).
    Poll,
    /// Synchronous request: exactly one [`FrameType::Srsp`] answers it.
    Sreq,
    /// Asynchronous request or indication.
    Areq,
    /// Synchronous response.
    Srsp,
}

impl FrameType {
    fn bits(self) -> u8 {
        match self {
            FrameType::Poll => 0,
            FrameType::Sreq => 1,
            FrameType::Areq => 2,
            FrameType::Srsp => 3,
        }
    }

    fn of(cmd0: u8) -> Option<FrameType> {
        Some(match cmd0 >> 5 {
            0 => FrameType::Poll,
            1 => FrameType::Sreq,
            2 => FrameType::Areq,
            3 => FrameType::Srsp,
            _ => return None,
        })
    }
}

/// MT subsystems (`CMD0` bits 4..0).
pub mod subsystem {
    /// RPC error (an SRSP for a frame the NCP did not recognize).
    pub const RPC_ERROR: u8 = 0x00;
    pub const SYS: u8 = 0x01;
    pub const MAC: u8 = 0x02;
    pub const AF: u8 = 0x04;
    pub const ZDO: u8 = 0x05;
    pub const SAPI: u8 = 0x06;
    pub const UTIL: u8 = 0x07;
    pub const APP: u8 = 0x09;
    pub const APP_CNF: u8 = 0x0F;
    pub const ZGP: u8 = 0x15;
}

/// One MT frame.
#[derive(Clone, PartialEq, Eq)]
pub struct Frame {
    pub ty: FrameType,
    pub subsystem: u8,
    pub id: u8,
    pub data: Vec<u8>,
}

impl std::fmt::Debug for Frame {
    // The data may hold keys (NV reads): only its length is shown.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "Frame({:?} {:02X}:{:02X}, {} bytes)",
            self.ty,
            self.subsystem,
            self.id,
            self.data.len()
        )
    }
}

/// The FCS of a frame body (`LEN` through the data).
pub fn fcs(body: &[u8]) -> u8 {
    body.iter().fold(0, |a, b| a ^ b)
}

impl Frame {
    pub fn new(ty: FrameType, subsystem: u8, id: u8, data: Vec<u8>) -> Frame {
        Frame {
            ty,
            subsystem,
            id,
            data,
        }
    }

    /// `CMD0`.
    pub fn cmd0(&self) -> u8 {
        self.ty.bits() << 5 | (self.subsystem & 0x1F)
    }

    /// The bytes on the line. `None` when the data exceeds [`MAX_DATA`].
    pub fn encode(&self) -> Option<Vec<u8>> {
        if self.data.len() > MAX_DATA {
            return None;
        }
        let mut out = Vec::with_capacity(self.data.len() + OVERHEAD);
        out.push(SOF);
        out.push(self.data.len() as u8);
        out.push(self.cmd0());
        out.push(self.id);
        out.extend_from_slice(&self.data);
        out.push(fcs(&out[1..]));
        Some(out)
    }
}

/// Deframer counters.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DeframeStats {
    /// Frames decoded.
    pub frames: u32,
    /// Frames with a wrong FCS (discarded).
    pub bad_fcs: u32,
    /// Bytes skipped looking for a start of frame.
    pub skipped: u32,
    /// Frames with a length above [`MAX_DATA`] or a reserved type.
    pub bad_header: u32,
}

/// Splits the byte stream into frames. Bytes before an SOF are skipped; a
/// frame whose FCS is wrong is dropped and the search restarts after its
/// SOF, so that an SOF inside a broken frame's data is found (zigpy-znp
/// and zigbee-herdsman resynchronize the same way).
#[derive(Debug, Default)]
pub struct Deframer {
    buf: Vec<u8>,
    stats: DeframeStats,
}

impl Deframer {
    pub fn new() -> Self {
        Deframer::default()
    }

    pub fn stats(&self) -> DeframeStats {
        self.stats
    }

    /// Drops partial input.
    pub fn clear(&mut self) {
        self.buf.clear();
    }

    /// Adds received bytes; complete frames go to `out`.
    pub fn push(&mut self, bytes: &[u8], out: &mut Vec<Frame>) {
        self.buf.extend_from_slice(bytes);
        let mut at = 0;
        loop {
            match self.buf[at..].iter().position(|b| *b == SOF) {
                Some(p) => {
                    self.stats.skipped += p as u32;
                    at += p;
                }
                None => {
                    self.stats.skipped += (self.buf.len() - at) as u32;
                    at = self.buf.len();
                    break;
                }
            }
            let rest = &self.buf[at..];
            if rest.len() < 2 {
                break;
            }
            let len = usize::from(rest[1]);
            if len > MAX_DATA {
                self.stats.bad_header += 1;
                at += 1;
                continue;
            }
            if rest.len() < len + OVERHEAD {
                break;
            }
            let body = &rest[1..4 + len];
            if fcs(body) != rest[4 + len] {
                self.stats.bad_fcs += 1;
                at += 1;
                continue;
            }
            let Some(ty) = FrameType::of(rest[2]) else {
                self.stats.bad_header += 1;
                at += 1;
                continue;
            };
            out.push(Frame {
                ty,
                subsystem: rest[2] & 0x1F,
                id: rest[3],
                data: rest[4..4 + len].to_vec(),
            });
            self.stats.frames += 1;
            at += len + OVERHEAD;
        }
        self.buf.drain(..at);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sys_ping_encodes_as_in_the_mt_specification() {
        // SYS_PING SREQ: FE 00 21 01 20 (TI MT spec example, zigpy-znp).
        let f = Frame::new(FrameType::Sreq, subsystem::SYS, 0x01, vec![]);
        assert_eq!(f.encode().unwrap(), [0xFE, 0x00, 0x21, 0x01, 0x20]);
        // SYS_PING SRSP with capabilities 0x0659.
        let r = Frame::new(FrameType::Srsp, subsystem::SYS, 0x01, vec![0x59, 0x06]);
        assert_eq!(
            r.encode().unwrap(),
            [0xFE, 0x02, 0x61, 0x01, 0x59, 0x06, 0x3D]
        );
        assert!(
            Frame::new(FrameType::Areq, 1, 0, vec![0; 251])
                .encode()
                .is_none()
        );
    }

    #[test]
    fn deframer_resynchronizes_after_noise_and_bad_frames() {
        let a = Frame::new(FrameType::Srsp, subsystem::SYS, 0x01, vec![0x59, 0x06]);
        let b = Frame::new(FrameType::Areq, subsystem::AF, 0x80, vec![0, 1, 7]);
        let mut wire = vec![0x00, 0xEF, 0x12];
        wire.extend(a.encode().unwrap());
        let mut bad = b.encode().unwrap();
        bad[5] ^= 0x40;
        wire.extend(&bad);
        wire.extend(b.encode().unwrap());
        let mut d = Deframer::new();
        let mut out = Vec::new();
        // Byte by byte: frames are cut anywhere.
        for byte in &wire {
            d.push(std::slice::from_ref(byte), &mut out);
        }
        assert_eq!(out, [a, b]);
        assert_eq!(d.stats().bad_fcs, 1);
        assert!(d.stats().skipped >= 3);
    }

    #[test]
    fn an_sof_inside_a_broken_frame_is_found_again() {
        let good = Frame::new(FrameType::Areq, subsystem::ZDO, 0xC0, vec![9]);
        // A header that announces 200 bytes, cut off by a real frame.
        let mut wire = vec![SOF, 200, 0x45, 0xC0];
        wire.extend(good.encode().unwrap());
        wire.extend(std::iter::repeat_n(0u8, 200));
        let mut d = Deframer::new();
        let mut out = Vec::new();
        d.push(&wire, &mut out);
        assert_eq!(out, [good]);
    }
}
