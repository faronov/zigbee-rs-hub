//! ZiGate serial frames: `0x01`, then type, length, checksum and payload
//! with every byte below `0x10` escaped as `0x02, b ^ 0x10`, then `0x03`.
//!
//! - Type and length are big-endian 16-bit fields.
//! - The checksum is the XOR of the type, length and payload bytes.
//! - Every frame the firmware sends carries one trailing LQI byte after the
//!   payload, counted in its length field and its checksum
//!   (`vSL_WriteMessage`); frames to the firmware have none.
//!
//! The [`Deframer`] resynchronises on every start byte: bytes outside a
//! frame are skipped, a frame that is too long, has a dangling escape, a
//! length that does not match its bytes (the hub image's strict length) or a
//! wrong checksum is dropped and counted.

/// Start of a frame.
pub const START: u8 = 0x01;
/// Escape: the next byte is XORed with `0x10`.
pub const ESC: u8 = 0x02;
/// End of a frame.
pub const END: u8 = 0x03;
/// The firmware's receive buffer (`MAX_PACKET_SIZE`): payloads above it are
/// dropped by the firmware.
pub const MAX_PAYLOAD: usize = 270;
/// Unescaped header: type, length, checksum.
const HEADER: usize = 5;

/// One frame, unescaped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    /// Message type.
    pub ty: u16,
    /// Payload (without the trailing LQI byte of a firmware frame).
    pub data: Vec<u8>,
    /// The LQI byte of a firmware frame (0 for frames to the firmware).
    pub lqi: u8,
}

/// The XOR checksum of a frame with `len` in its length field.
pub fn checksum(ty: u16, len: u16, data: &[u8]) -> u8 {
    let mut c = (ty >> 8) as u8 ^ ty as u8 ^ (len >> 8) as u8 ^ len as u8;
    for b in data {
        c ^= b;
    }
    c
}

fn escape_into(out: &mut Vec<u8>, b: u8) {
    if b < 0x10 {
        out.push(ESC);
        out.push(b ^ 0x10);
    } else {
        out.push(b);
    }
}

fn encode_raw(ty: u16, data: &[u8], lqi: Option<u8>) -> Option<Vec<u8>> {
    let n = data.len() + usize::from(lqi.is_some());
    if n > MAX_PAYLOAD {
        return None;
    }
    let len = n as u16;
    let mut c = checksum(ty, len, data);
    if let Some(l) = lqi {
        c ^= l;
    }
    let mut out = Vec::with_capacity(2 + 2 * (HEADER + n));
    out.push(START);
    for b in ty
        .to_be_bytes()
        .into_iter()
        .chain(len.to_be_bytes())
        .chain([c])
        .chain(data.iter().copied())
        .chain(lqi)
    {
        escape_into(&mut out, b);
    }
    out.push(END);
    Some(out)
}

/// A frame to the firmware; `None` when the payload is too large.
pub fn encode(ty: u16, data: &[u8]) -> Option<Vec<u8>> {
    encode_raw(ty, data, None)
}

/// A frame from the firmware, with its trailing LQI byte (the simulator).
pub fn encode_with_lqi(ty: u16, data: &[u8], lqi: u8) -> Option<Vec<u8>> {
    encode_raw(ty, data, Some(lqi))
}

/// What the deframer dropped, since it was made.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DeframerStats {
    /// Bytes outside a frame.
    pub skipped: u32,
    /// Frames with a wrong checksum.
    pub bad_checksum: u32,
    /// Frames whose length field does not match their bytes, or shorter
    /// than a header.
    pub bad_length: u32,
    /// Frames longer than [`MAX_PAYLOAD`] or with a dangling escape.
    pub malformed: u32,
}

/// Splits a byte stream into frames.
#[derive(Debug)]
pub struct Deframer {
    buf: Vec<u8>,
    in_frame: bool,
    esc: bool,
    /// Frames carry a trailing LQI byte (from the firmware).
    lqi: bool,
    stats: DeframerStats,
}

impl Deframer {
    /// A deframer for frames from the firmware (`lqi`: with their trailing
    /// LQI byte) or to it.
    pub fn new(lqi: bool) -> Self {
        Self {
            buf: Vec::with_capacity(64),
            in_frame: false,
            esc: false,
            lqi,
            stats: DeframerStats::default(),
        }
    }

    /// Drops a partial frame.
    pub fn clear(&mut self) {
        self.buf.clear();
        self.in_frame = false;
        self.esc = false;
    }

    /// What was dropped so far.
    pub fn stats(&self) -> DeframerStats {
        self.stats
    }

    /// Takes `bytes`; complete frames go to `out`.
    pub fn push(&mut self, bytes: &[u8], out: &mut Vec<Frame>) {
        for &b in bytes {
            match b {
                START => {
                    if self.in_frame && !self.buf.is_empty() {
                        self.stats.malformed += 1;
                    }
                    self.buf.clear();
                    self.esc = false;
                    self.in_frame = true;
                }
                END if self.in_frame => {
                    self.in_frame = false;
                    if self.esc {
                        self.esc = false;
                        self.stats.malformed += 1;
                        continue;
                    }
                    if let Some(f) = self.finish() {
                        out.push(f);
                    }
                }
                ESC if self.in_frame => self.esc = true,
                _ if !self.in_frame => self.stats.skipped += 1,
                _ => {
                    let b = if std::mem::take(&mut self.esc) {
                        b ^ 0x10
                    } else {
                        b
                    };
                    if self.buf.len() >= HEADER + MAX_PAYLOAD {
                        self.stats.malformed += 1;
                        self.clear();
                        continue;
                    }
                    self.buf.push(b);
                }
            }
        }
    }

    fn finish(&mut self) -> Option<Frame> {
        let b = &self.buf;
        if b.len() < HEADER {
            self.stats.bad_length += 1;
            return None;
        }
        let ty = u16::from_be_bytes([b[0], b[1]]);
        let len = u16::from_be_bytes([b[2], b[3]]);
        let body = &b[HEADER..];
        if body.len() != usize::from(len) || (self.lqi && body.is_empty()) {
            self.stats.bad_length += 1;
            return None;
        }
        if checksum(ty, len, body) != b[4] {
            self.stats.bad_checksum += 1;
            return None;
        }
        let (data, lqi) = if self.lqi {
            let (d, l) = body.split_at(body.len() - 1);
            (d.to_vec(), l[0])
        } else {
            (body.to_vec(), 0)
        };
        Some(Frame { ty, data, lqi })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frames(lqi: bool, bytes: &[u8]) -> (Vec<Frame>, DeframerStats) {
        let mut d = Deframer::new(lqi);
        let mut out = Vec::new();
        d.push(bytes, &mut out);
        (out, d.stats())
    }

    #[test]
    fn a_frame_is_escaped_and_checksummed() {
        // GET_VERSION: type 0x0010, no payload.
        assert_eq!(
            encode(0x0010, &[]).unwrap(),
            [0x01, 0x02, 0x10, 0x10, 0x02, 0x10, 0x02, 0x10, 0x10, 0x03]
        );
        let bytes = encode(0x0049, &[0xFF, 0xFC, 0x3C, 0x00]).unwrap();
        assert_eq!(
            bytes,
            [
                0x01, 0x02, 0x10, 0x49, 0x02, 0x10, 0x02, 0x14, 0x72, 0xFF, 0xFC, 0x3C, 0x02, 0x10,
                0x03
            ]
        );
        let (f, _) = frames(false, &bytes);
        assert_eq!(
            f,
            [Frame {
                ty: 0x0049,
                data: vec![0xFF, 0xFC, 0x3C, 0x00],
                lqi: 0
            }]
        );
    }

    #[test]
    fn the_lqi_trailer_is_counted_and_taken_off() {
        let bytes = encode_with_lqi(0x8000, &[0, 1, 0x00, 0x10], 0xC8).unwrap();
        let (f, s) = frames(true, &bytes);
        assert_eq!(s, DeframerStats::default());
        assert_eq!(f[0].data, [0, 1, 0x00, 0x10]);
        assert_eq!(f[0].lqi, 0xC8);
        // Read without the trailer: the LQI is part of the payload.
        let (f, _) = frames(false, &bytes);
        assert_eq!(f[0].data, [0, 1, 0x00, 0x10, 0xC8]);
    }

    #[test]
    fn noise_and_broken_frames_resynchronise_on_the_next_start() {
        let good = encode_with_lqi(0x8D3F, &[1, 1, 0, 0xAA, 0xBB, 0xCC, 0xDD, 0x10, 2], 0).unwrap();
        let mut bad_sum = good.clone();
        let i = good.iter().position(|b| *b == 0xAA).unwrap();
        bad_sum[i] ^= 0x01;
        // A frame cut short by another start: dropped, the next one read.
        let cut = &good[..good.len() / 2];
        let mut stream = vec![0x55, 0xAA];
        stream.extend_from_slice(&bad_sum);
        stream.extend_from_slice(cut);
        stream.extend_from_slice(&good);
        let (f, s) = frames(true, &stream);
        assert_eq!(f.len(), 1);
        assert_eq!(f[0].ty, 0x8D3F);
        assert_eq!((s.skipped, s.bad_checksum, s.malformed), (2, 1, 1));
    }

    #[test]
    fn a_length_that_does_not_match_the_bytes_is_dropped() {
        // Length 3, two bytes: the stock firmware would complete it with
        // stale bytes; the host drops it.
        let mut raw = vec![0x80, 0x10, 0x00, 0x03];
        raw.push(checksum(0x8010, 3, &[0x20, 0x21]));
        raw.extend_from_slice(&[0x20, 0x21]);
        let mut bytes = vec![START];
        for b in raw {
            escape_into(&mut bytes, b);
        }
        bytes.push(END);
        let (f, s) = frames(false, &bytes);
        assert!(f.is_empty());
        assert_eq!(s.bad_length, 1);
    }

    #[test]
    fn every_byte_value_survives_a_round_trip() {
        let data: Vec<u8> = (0..=255).collect();
        let bytes = encode_with_lqi(0x8D35, &data[..200], 0x03).unwrap();
        assert!(!bytes[1..bytes.len() - 1].contains(&START));
        assert!(!bytes[1..bytes.len() - 1].contains(&END));
        let (f, _) = frames(true, &bytes);
        assert_eq!(f[0].data, &data[..200]);
        assert_eq!(f[0].lqi, 3);
        assert!(encode(0x0D32, &[0; MAX_PAYLOAD + 1]).is_none());
    }
}
