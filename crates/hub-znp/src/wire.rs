//! Little-endian field encoding of MT frames (every multi-byte MT field,
//! IEEE addresses and extended PAN IDs included, is little endian).

/// A frame's data could not be decoded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DecodeError {
    /// The data ended before byte `at`.
    Truncated { at: usize },
    /// A field value this crate cannot represent.
    Invalid(&'static str),
}

impl std::fmt::Display for DecodeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DecodeError::Truncated { at } => write!(f, "data ends at byte {at}"),
            DecodeError::Invalid(what) => write!(f, "invalid {what}"),
        }
    }
}

impl std::error::Error for DecodeError {}

/// Cursor over received data.
#[derive(Debug)]
pub struct Reader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    pub fn new(buf: &'a [u8]) -> Self {
        Reader { buf, pos: 0 }
    }

    pub fn bytes(&mut self, n: usize) -> Result<&'a [u8], DecodeError> {
        let end = self.pos.checked_add(n).filter(|&e| e <= self.buf.len());
        let end = end.ok_or(DecodeError::Truncated { at: self.pos })?;
        let s = &self.buf[self.pos..end];
        self.pos = end;
        Ok(s)
    }

    pub fn array<const N: usize>(&mut self) -> Result<[u8; N], DecodeError> {
        let mut a = [0u8; N];
        a.copy_from_slice(self.bytes(N)?);
        Ok(a)
    }

    pub fn u8(&mut self) -> Result<u8, DecodeError> {
        Ok(self.bytes(1)?[0])
    }

    pub fn i8(&mut self) -> Result<i8, DecodeError> {
        Ok(self.u8()? as i8)
    }

    pub fn bool(&mut self) -> Result<bool, DecodeError> {
        Ok(self.u8()? != 0)
    }

    pub fn u16(&mut self) -> Result<u16, DecodeError> {
        Ok(u16::from_le_bytes(self.array()?))
    }

    pub fn u32(&mut self) -> Result<u32, DecodeError> {
        Ok(u32::from_le_bytes(self.array()?))
    }

    pub fn u64(&mut self) -> Result<u64, DecodeError> {
        Ok(u64::from_le_bytes(self.array()?))
    }

    /// `uint8_t` length, then that many bytes.
    pub fn short_bytes(&mut self) -> Result<Vec<u8>, DecodeError> {
        let n = self.u8()?;
        Ok(self.bytes(usize::from(n))?.to_vec())
    }

    /// `uint16_t` length, then that many bytes.
    pub fn long_bytes(&mut self) -> Result<Vec<u8>, DecodeError> {
        let n = self.u16()?;
        Ok(self.bytes(usize::from(n))?.to_vec())
    }

    /// `uint8_t` count, then that many `uint16_t`.
    pub fn u16_list(&mut self) -> Result<Vec<u16>, DecodeError> {
        let n = self.u8()?;
        (0..n).map(|_| self.u16()).collect()
    }

    /// Everything not read yet.
    pub fn rest(&mut self) -> Vec<u8> {
        let s = self.buf[self.pos..].to_vec();
        self.pos = self.buf.len();
        s
    }

    /// Bytes not read yet.
    pub fn remaining(&self) -> usize {
        self.buf.len() - self.pos
    }
}

/// Data builder.
#[derive(Debug, Default)]
pub struct Writer {
    buf: Vec<u8>,
}

impl Writer {
    pub fn new() -> Self {
        Writer::default()
    }

    pub fn into_inner(self) -> Vec<u8> {
        self.buf
    }

    pub fn u8(&mut self, v: u8) {
        self.buf.push(v);
    }

    pub fn i8(&mut self, v: i8) {
        self.buf.push(v as u8);
    }

    pub fn bool(&mut self, v: bool) {
        self.buf.push(u8::from(v));
    }

    pub fn u16(&mut self, v: u16) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    pub fn u32(&mut self, v: u32) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    pub fn u64(&mut self, v: u64) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    pub fn bytes(&mut self, v: &[u8]) {
        self.buf.extend_from_slice(v);
    }

    /// `uint8_t` length + bytes (at most 255, longer input is cut).
    pub fn short_bytes(&mut self, v: &[u8]) {
        let n = v.len().min(255);
        self.u8(n as u8);
        self.bytes(&v[..n]);
    }

    /// `uint16_t` length + bytes.
    pub fn long_bytes(&mut self, v: &[u8]) {
        let n = v.len().min(usize::from(u16::MAX));
        self.u16(n as u16);
        self.bytes(&v[..n]);
    }

    /// `uint8_t` count + `uint16_t` values (at most 255).
    pub fn u16_list(&mut self, v: &[u16]) {
        let n = v.len().min(255);
        self.u8(n as u8);
        for x in &v[..n] {
            self.u16(*x);
        }
    }
}
