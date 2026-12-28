//! Install codes (`docs/install-codes.md`): a device's code of 6, 8, 12
//! or 16 bytes followed by its CRC-16/X-25 (little-endian), and the link
//! key the trust center derives from it with the Matyas-Meyer-Oseas hash
//! over AES-128 (Zigbee R22 §B.6, test vectors §C.5; BDB §10.1). Codes
//! are read from hex text, from `<ieee>,<code>` pairs and from the label
//! and QR formats devices ship with ([`parse`]); [`PendingCodes`] is the
//! backends' table of codes waiting for their device.

use std::fmt;

use crate::{BackendKind, Code, CoordError, Kind};

/// Code lengths without the CRC.
pub const CODE_LENGTHS: [usize; 4] = [6, 8, 12, 16];

/// Codes a backend keeps waiting for their devices at once.
pub const MAX_PENDING: usize = 8;

/// Longest time a code waits for its device: 24 h.
pub const MAX_TTL_S: u32 = 86_400;

/// CRC-16/X-25 (reflected 0x1021, init and final XOR 0xFFFF), the install
/// code's checksum.
pub fn crc16_x25(data: &[u8]) -> u16 {
    let mut crc = 0xFFFFu16;
    for &b in data {
        crc ^= u16::from(b);
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0x8408
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

/// Multiplication in GF(2⁸) modulo the AES polynomial x⁸ + x⁴ + x³ + x + 1.
const fn gmul(mut a: u8, mut b: u8) -> u8 {
    let mut p = 0;
    while b != 0 {
        if b & 1 != 0 {
            p ^= a;
        }
        let carry = a & 0x80 != 0;
        a <<= 1;
        if carry {
            a ^= 0x1B;
        }
        b >>= 1;
    }
    p
}

/// The AES S-box (FIPS-197 §5.1.1), computed: the multiplicative inverse
/// (x²⁵⁴), then the affine transformation.
const SBOX: [u8; 256] = {
    let mut s = [0u8; 256];
    let mut i = 0;
    while i < 256 {
        let mut inv = 0u8;
        if i != 0 {
            let (mut r, mut base, mut e) = (1u8, i as u8, 254u32);
            while e > 0 {
                if e & 1 != 0 {
                    r = gmul(r, base);
                }
                base = gmul(base, base);
                e >>= 1;
            }
            inv = r;
        }
        s[i] = inv
            ^ inv.rotate_left(1)
            ^ inv.rotate_left(2)
            ^ inv.rotate_left(3)
            ^ inv.rotate_left(4)
            ^ 0x63;
        i += 1;
    }
    s
};

/// AES-128 encryption of one block (FIPS-197), byte by byte with the round
/// keys made on the way: a few hundred bytes of code where speed does not
/// matter (two blocks per install code), instead of a table or bitsliced
/// implementation of tens of kilobytes in the firmware.
fn aes128_encrypt(key: &[u8; 16], block: &[u8; 16]) -> [u8; 16] {
    let mut rk = *key;
    let mut s = *block;
    for (b, k) in s.iter_mut().zip(&rk) {
        *b ^= k;
    }
    let mut rcon = 1u8;
    for round in 1..=10 {
        // SubBytes and ShiftRows (row r of column c from column c + r).
        let mut t = [0u8; 16];
        for c in 0..4 {
            for r in 0..4 {
                t[4 * c + r] = SBOX[usize::from(s[4 * ((c + r) % 4) + r])];
            }
        }
        if round < 10 {
            for col in t.chunks_mut(4) {
                let [a0, a1, a2, a3] = [col[0], col[1], col[2], col[3]];
                col[0] = gmul(a0, 2) ^ gmul(a1, 3) ^ a2 ^ a3;
                col[1] = a0 ^ gmul(a1, 2) ^ gmul(a2, 3) ^ a3;
                col[2] = a0 ^ a1 ^ gmul(a2, 2) ^ gmul(a3, 3);
                col[3] = gmul(a0, 3) ^ a1 ^ a2 ^ gmul(a3, 2);
            }
        }
        // The next round key.
        let w = [
            SBOX[usize::from(rk[13])] ^ rcon,
            SBOX[usize::from(rk[14])],
            SBOX[usize::from(rk[15])],
            SBOX[usize::from(rk[12])],
        ];
        for i in 0..16 {
            rk[i] ^= if i < 4 { w[i] } else { rk[i - 4] };
        }
        rcon = gmul(rcon, 2);
        for (b, (x, k)) in s.iter_mut().zip(t.iter().zip(&rk)) {
            *b = x ^ k;
        }
    }
    s
}

/// The Matyas-Meyer-Oseas hash over AES-128 of a message shorter than
/// 8 KiB (2¹⁶ bits, the padding with a 16-bit length): `H₀` zero, `Hᵢ =
/// E(Hᵢ₋₁, Mᵢ) ⊕ Mᵢ` over the message, a 1 bit, zeros and its length in
/// bits (big-endian) as the last two bytes of the last block.
pub fn aes_mmo_hash(msg: &[u8]) -> [u8; 16] {
    assert!(
        msg.len() < 8192,
        "AES-MMO: message too long for the short padding"
    );
    let mut hash = [0u8; 16];
    let mut step = |block: &[u8; 16]| {
        let out = aes128_encrypt(&hash, block);
        for (h, (o, m)) in hash.iter_mut().zip(out.iter().zip(block)) {
            *h = o ^ m;
        }
    };
    let (blocks, rest) = msg.as_chunks::<16>();
    for b in blocks {
        step(b);
    }
    let mut last = [0u8; 16];
    last[..rest.len()].copy_from_slice(rest);
    last[rest.len()] = 0x80;
    // The length needs the last two bytes of a block.
    if rest.len() >= 14 {
        step(&last);
        last = [0; 16];
    }
    last[14..].copy_from_slice(&((msg.len() * 8) as u16).to_be_bytes());
    step(&last);
    hash
}

/// The link key an EmberZNet trust center with hashed link keys makes for
/// the device `ieee` (wire order) from its root key: the Zigbee keyed hash
/// (HMAC over [`aes_mmo_hash`]) of the address.
pub fn ember_hashed_key(root: &[u8; 16], ieee: &[u8; 8]) -> [u8; 16] {
    let (mut inner, mut outer) = ([0; 24], [0; 32]);
    for (i, k) in root.iter().enumerate() {
        (inner[i], outer[i]) = (k ^ 0x36, k ^ 0x5C);
    }
    inner[16..].copy_from_slice(ieee);
    outer[16..].copy_from_slice(&aes_mmo_hash(&inner));
    aes_mmo_hash(&outer)
}

/// Why a code, key or address was not accepted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IcError {
    /// Not hex (the offending character).
    Hex(char),
    /// An odd number of hex digits.
    OddDigits,
    /// Not 8, 10, 14 or 18 bytes with the CRC (the number of bytes).
    Length(usize),
    /// The CRC is not the code's: `found` as written, `expected` computed.
    Crc {
        /// The CRC in the code (little-endian, as written).
        found: u16,
        /// The CRC of the code's bytes.
        expected: u16,
    },
    /// Not an IEEE address (16 hex digits).
    Ieee,
    /// A link key is not 16 bytes (the number of bytes).
    KeyLength(usize),
    /// Nothing that reads as a code.
    Empty,
}

impl fmt::Display for IcError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Hex(c) => write!(f, "{c:?} is not a hex digit"),
            Self::OddDigits => f.write_str("an odd number of hex digits"),
            Self::Length(n) => write!(
                f,
                "{n} bytes: an install code is 6, 8, 12 or 16 bytes and its 2-byte CRC (8, 10, 14 or 18 bytes, 16 to 36 hex digits)"
            ),
            Self::Crc { found, expected } => write!(
                f,
                "the CRC does not match (written {:02X}{:02X}, the code's is {:02X}{:02X}): a mistyped digit?",
                found & 0xFF,
                found >> 8,
                expected & 0xFF,
                expected >> 8
            ),
            Self::Ieee => f.write_str("not an IEEE address (16 hex digits)"),
            Self::KeyLength(n) => write!(f, "a link key is 16 bytes (32 hex digits), not {n}"),
            Self::Empty => f.write_str("no install code given"),
        }
    }
}

impl std::error::Error for IcError {}

/// Hex digits to bytes; spaces, `-`, `:`, `_` and `.` between them and a
/// leading `0x` are ignored.
pub fn hex_bytes(text: &str) -> Result<Vec<u8>, IcError> {
    let t = text.trim();
    let t = t
        .strip_prefix("0x")
        .or_else(|| t.strip_prefix("0X"))
        .unwrap_or(t);
    let mut digits = Vec::with_capacity(t.len());
    for c in t.chars() {
        match c {
            ' ' | '\t' | '-' | ':' | '_' | '.' => {}
            c => digits.push(c.to_digit(16).ok_or(IcError::Hex(c))? as u8),
        }
    }
    if digits.len() % 2 != 0 {
        return Err(IcError::OddDigits);
    }
    Ok(digits
        .as_chunks::<2>()
        .0
        .iter()
        .map(|[h, l]| h << 4 | l)
        .collect())
}

/// An IEEE address as written (most significant byte first): 16 hex
/// digits, with `:` or `-` between bytes, `0x` or the hub's `zb:`.
pub fn parse_ieee(text: &str) -> Result<u64, IcError> {
    let t = text.trim();
    let t = t.strip_prefix("zb:").unwrap_or(t);
    match hex_bytes(t) {
        Ok(b) if b.len() == 8 => Ok(u64::from_be_bytes(b.try_into().expect("8 bytes"))),
        _ => Err(IcError::Ieee),
    }
}

/// An install code with its CRC, checked.
#[derive(Clone, PartialEq, Eq)]
pub struct InstallCode {
    buf: [u8; 18],
    len: u8,
}

impl InstallCode {
    /// The code and its CRC (as written: the CRC's low byte first).
    pub fn from_bytes(b: &[u8]) -> Result<Self, IcError> {
        if !CODE_LENGTHS.contains(&b.len().wrapping_sub(2)) {
            return Err(IcError::Length(b.len()));
        }
        let (code, crc) = b.split_at(b.len() - 2);
        let found = u16::from_le_bytes([crc[0], crc[1]]);
        let expected = crc16_x25(code);
        if found != expected {
            return Err(IcError::Crc { found, expected });
        }
        let mut buf = [0; 18];
        buf[..b.len()].copy_from_slice(b);
        Ok(Self {
            buf,
            len: b.len() as u8,
        })
    }

    /// From hex text ([`hex_bytes`]).
    pub fn parse(text: &str) -> Result<Self, IcError> {
        let b = hex_bytes(text)?;
        if b.is_empty() {
            return Err(IcError::Empty);
        }
        Self::from_bytes(&b)
    }

    /// The code and its CRC.
    pub fn as_bytes(&self) -> &[u8] {
        &self.buf[..usize::from(self.len)]
    }

    /// The code's length without the CRC (6, 8, 12 or 16).
    pub fn code_len(&self) -> usize {
        usize::from(self.len) - 2
    }

    /// The link key: the AES-MMO hash of the code and its CRC.
    pub fn link_key(&self) -> [u8; 16] {
        aes_mmo_hash(self.as_bytes())
    }
}

impl fmt::Debug for InstallCode {
    // A secret: its length only.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "InstallCode({} bytes)", self.code_len())
    }
}

/// What a text gave: an install code, or (some labels) the link key
/// derived from it already.
#[derive(Clone, PartialEq, Eq)]
pub enum Secret {
    /// An install code.
    Code(InstallCode),
    /// A derived link key.
    Key([u8; 16]),
}

impl Secret {
    /// The link key the trust center needs.
    pub fn link_key(&self) -> [u8; 16] {
        match self {
            Self::Code(c) => c.link_key(),
            Self::Key(k) => *k,
        }
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Code(c) => c.fmt(f),
            Self::Key(_) => f.write_str("Key(..)"),
        }
    }
}

/// A link key from hex text (32 digits).
pub fn parse_key(text: &str) -> Result<[u8; 16], IcError> {
    let b = hex_bytes(text)?;
    b.as_slice()
        .try_into()
        .map_err(|_| IcError::KeyLength(b.len()))
}

/// Where a parsed code came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    /// The code alone, as hex.
    Hex,
    /// An IEEE address and the code: `<ieee>,<code>` (Zigbee2MQTT's
    /// `install_code`), `<ieee>|<code>` (Müller-Licht, Innr, Consciot),
    /// `|<ieee>|<code>|` (frient), separated by `,`, `;`, `|` or spaces.
    Pair,
    /// The CSA (Zigbee Alliance) QR payload, `Z:<ieee>$I:<code>` among
    /// other `$`/`%` fields (Ubisys, Danfoss, Inovelli, Ledvance,
    /// Enbrighten, IKEA, …).
    Csa,
    /// Aqara: `G$M:…$A:<ieee>$I:<code>`.
    Aqara,
    /// Philips Hue: `HUE:Z:<code> M:<ieee> …`.
    Hue,
    /// Bosch: `RB01SG<34 digits><ieee>DLK<code>` (95 characters), or the
    /// link key instead of the code (91).
    Bosch,
}

impl Format {
    /// Its name in the API.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Hex => "hex",
            Self::Pair => "pair",
            Self::Csa => "csa_qr",
            Self::Aqara => "aqara_qr",
            Self::Hue => "hue_qr",
            Self::Bosch => "bosch_qr",
        }
    }
}

/// A code read from text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Parsed {
    /// The device's IEEE address, when the text has it.
    pub ieee: Option<u64>,
    /// The code or key.
    pub secret: Secret,
    /// The text's format.
    pub format: Format,
}

/// The leading hex digits of `s`.
fn hex_run(s: &str) -> &str {
    let n = s.find(|c: char| !c.is_ascii_hexdigit()).unwrap_or(s.len());
    &s[..n]
}

/// Exactly 16 hex digits at the start of `s`, as an IEEE address.
fn ieee16(s: &str) -> Option<u64> {
    let h = s.get(..16)?;
    h.bytes()
        .all(|b| b.is_ascii_hexdigit())
        .then(|| u64::from_str_radix(h, 16).ok())?
}

fn found(ieee: u64, code: &str, format: Format) -> Result<Parsed, IcError> {
    let secret = Secret::Code(InstallCode::parse(code)?);
    Ok(Parsed {
        ieee: Some(ieee),
        secret,
        format,
    })
}

/// Reads an install code from what a user pastes or a camera scans: the
/// QR and label formats of [`Format`], an `<ieee>,<code>` pair or the code
/// alone as hex. A recognised format with a bad code is its error (a
/// mistyped digit, a missing CRC), not "unknown format".
pub fn parse(text: &str) -> Result<Parsed, IcError> {
    let t = text.trim();
    if t.is_empty() {
        return Err(IcError::Empty);
    }
    // Hue: the code comes first.
    if let Some(r) = t.strip_prefix("HUE:Z:") {
        let code = hex_run(r);
        if let Some(ieee) = r[code.len()..].strip_prefix(" M:").and_then(ieee16) {
            return found(ieee, code, Format::Hue);
        }
    }
    // Bosch.
    if let Some(r) = t.strip_prefix("RB01SG")
        && (t.len() == 95 || t.len() == 91)
        && r.get(50..53) == Some("DLK")
        && let Some(ieee) = r.get(34..50).and_then(ieee16)
    {
        let rest = &r[53..];
        if hex_run(rest).len() == rest.len() {
            if rest.len() == 32 {
                let key = parse_key(rest)?;
                return Ok(Parsed {
                    ieee: Some(ieee),
                    secret: Secret::Key(key),
                    format: Format::Bosch,
                });
            }
            return found(ieee, rest, Format::Bosch);
        }
    }
    // Aqara, then the CSA payload anywhere in the text.
    if let Some(i) = t.find("$A:")
        && let Some(ieee) = ieee16(&t[i + 3..])
        && let Some(r) = t[i + 19..].strip_prefix("$I:")
    {
        return found(ieee, hex_run(r), Format::Aqara);
    }
    let mut from = 0;
    while let Some(i) = t[from..].find("Z:").map(|i| from + i) {
        from = i + 2;
        if let Some(ieee) = ieee16(&t[i + 2..])
            && let Some(r) = t[i + 18..].strip_prefix("$I:")
        {
            return found(ieee, hex_run(r), Format::Csa);
        }
    }
    // A pair: the IEEE address, then the code.
    let fields: Vec<&str> = t
        .split(|c: char| matches!(c, ',' | ';' | '|') || c.is_whitespace())
        .filter(|f| !f.is_empty())
        .collect();
    if let [ieee, code @ ..] = fields.as_slice()
        && !code.is_empty()
        && let Ok(ieee) = parse_ieee(ieee)
    {
        // A code written in groups may start with 16 digits: as a whole.
        return found(ieee, &code.concat(), Format::Pair).or_else(|e| {
            InstallCode::parse(t)
                .map(|c| Parsed {
                    ieee: None,
                    secret: Secret::Code(c),
                    format: Format::Hex,
                })
                .map_err(|_| e)
        });
    }
    let code = InstallCode::parse(t)?;
    Ok(Parsed {
        ieee: None,
        secret: Secret::Code(code),
        format: Format::Hex,
    })
}

/// The error of an install code added to a full table ([`MAX_PENDING`]).
pub fn table_full(backend: BackendKind) -> CoordError {
    let code = Code {
        backend,
        value: 0,
        text: Some("install code table full"),
    };
    CoordError::described(
        CoordError::Backend {
            code,
            kind: Kind::TableFull,
        },
        format!("{MAX_PENDING} install codes wait for their devices already: remove one first"),
    )
}

/// A code waiting for its device, without its key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PendingCode {
    /// The device.
    pub ieee: u64,
    /// Seconds until it is dropped.
    pub expires_in_s: u32,
    /// The trust center admitted the device; it has not announced itself
    /// yet (its join may still fail and be tried again with the code).
    pub admitted: bool,
}

/// One entry of [`PendingCodes`].
#[derive(Clone, PartialEq, Eq)]
pub struct PendingEntry {
    /// The device.
    pub ieee: u64,
    /// The link key it joins with.
    pub key: [u8; 16],
    /// When it is dropped (the backend's clock, ms).
    pub expires_at: u64,
    /// The trust center admitted the device ([`PendingCodes::admitted`]):
    /// the key may be its link key now, so a backend that holds it in the
    /// trust center's own table leaves it there.
    pub admitted: bool,
}

impl fmt::Debug for PendingEntry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "PendingEntry({:016X}, expires at {}, admitted {})",
            self.ieee, self.expires_at, self.admitted
        )
    }
}

/// The install-code keys a backend holds for devices that have not joined
/// yet, each until it expires, is removed or its device announces itself
/// (its Device_annce: the join with the code is done, [`Self::used`]). The
/// trust center's admission alone does not use it up: the key transport or
/// the link key exchange may still fail, and the device tries again with
/// the same key ([`Self::admitted`]).
#[derive(Debug, Default, Clone)]
pub struct PendingCodes {
    entries: Vec<PendingEntry>,
}

impl PendingCodes {
    /// Adds or replaces `ieee`'s key until `expires_at`; `false` when the
    /// table is full ([`MAX_PENDING`]) and `ieee` is not in it.
    pub fn add(&mut self, ieee: u64, key: [u8; 16], expires_at: u64) -> bool {
        if let Some(e) = self.entries.iter_mut().find(|e| e.ieee == ieee) {
            e.key = key;
            e.expires_at = expires_at;
            e.admitted = false;
            return true;
        }
        if self.entries.len() >= MAX_PENDING {
            return false;
        }
        self.entries.push(PendingEntry {
            ieee,
            key,
            expires_at,
            admitted: false,
        });
        true
    }

    /// The trust center admitted `ieee` (a join, not a secured rejoin):
    /// its entry stays until the device announces itself; `true` when it
    /// has one.
    pub fn admitted(&mut self, ieee: u64) -> bool {
        match self.entries.iter_mut().find(|e| e.ieee == ieee) {
            Some(e) => {
                e.admitted = true;
                true
            }
            None => false,
        }
    }

    /// `ieee` announced itself (Device_annce): its code did its work and
    /// goes, without touching the NCP.
    pub fn used(&mut self, ieee: u64) -> Option<PendingEntry> {
        self.remove(ieee)
    }

    /// Removes `ieee`'s entry.
    pub fn remove(&mut self, ieee: u64) -> Option<PendingEntry> {
        let i = self.entries.iter().position(|e| e.ieee == ieee)?;
        Some(self.entries.remove(i))
    }

    /// The entries expired at `now`, removed.
    pub fn expire(&mut self, now: u64) -> Vec<PendingEntry> {
        // Called in the backends' loops: no allocation while none expired.
        if !self.entries.iter().any(|e| e.expires_at <= now) {
            return Vec::new();
        }
        let (gone, kept) = std::mem::take(&mut self.entries)
            .into_iter()
            .partition(|e| e.expires_at <= now);
        self.entries = kept;
        gone
    }

    /// The entries.
    pub fn entries(&self) -> &[PendingEntry] {
        &self.entries
    }

    /// Whether there are none.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Whether `ieee` has one.
    pub fn contains(&self, ieee: u64) -> bool {
        self.entries.iter().any(|e| e.ieee == ieee)
    }

    /// The entries without their keys, at `now`.
    pub fn list(&self, now: u64) -> Vec<PendingCode> {
        self.entries
            .iter()
            .map(|e| PendingCode {
                ieee: e.ieee,
                expires_in_s: (e.expires_at.saturating_sub(now)).div_ceil(1000) as u32,
                admitted: e.admitted,
            })
            .collect()
    }

    /// Drops every entry (the network was left or replaced).
    pub fn clear(&mut self) {
        self.entries.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(s: &str) -> Vec<u8> {
        hex_bytes(s).unwrap()
    }

    #[test]
    fn crc_x25() {
        // The CRC catalogue's check value, and the AN1089 code's CRC.
        assert_eq!(crc16_x25(b"123456789"), 0x906E);
        assert_eq!(crc16_x25(&hex("83FED3407A939723A5C639B26916D505")), 0xB5C3);
    }

    #[test]
    fn aes128_fips_197() {
        // FIPS-197 Appendix C.1, and the S-box's ends (§5.1.1).
        let key: [u8; 16] = std::array::from_fn(|i| i as u8);
        let pt: [u8; 16] = std::array::from_fn(|i| (i as u8) * 0x11);
        assert_eq!(
            aes128_encrypt(&key, &pt).to_vec(),
            hex("69C4E0D86A7B0430D8CDB78070B4C55A")
        );
        assert_eq!((SBOX[0x00], SBOX[0x53], SBOX[0xFF]), (0x63, 0xED, 0x16));
    }

    /// zigbee-rs `host-protocol-vectors/ezsp_hashed_tclk.json`, the address
    /// in wire order.
    #[test]
    fn ember_hashed_key_vectors() {
        let root: [u8; 16] = hex("0F1E2D3C4B5A69788796A5B4C3D2E1F0").try_into().unwrap();
        for (ieee, key) in [
            (
                0x0017_8801_02A1_B2C3_u64,
                "894DB23B28A48C5663391D7DFF11055C",
            ),
            (0x842E_14FF_FE0A_0B0C, "FF5B2360293D501E7C14126481C50CBD"),
        ] {
            assert_eq!(
                ember_hashed_key(&root, &ieee.to_le_bytes()).to_vec(),
                hex(key)
            );
        }
    }

    #[test]
    fn mmo_spec_vectors() {
        // Zigbee R22 §C.5.1 and §C.5.2.
        assert_eq!(
            aes_mmo_hash(&[0xC0]).to_vec(),
            hex("AE3A102A28D43EE0D4A09E22788B206C")
        );
        let m: Vec<u8> = (0xC0..=0xCF).collect();
        assert_eq!(
            aes_mmo_hash(&m).to_vec(),
            hex("A7977E88BC0B61E8210827109A228F2D")
        );
        // The padding's two extra blocks (a 14-byte remainder).
        let m: Vec<u8> = (0..14).collect();
        assert_eq!(
            aes_mmo_hash(&m).to_vec(),
            hex("D2D987AF392A74AA2350BE20253B9E18")
        );
    }

    #[test]
    fn link_keys_of_every_length() {
        for (code, key) in [
            // Silicon Labs AN1089 and the Zigbee test code.
            (
                "83FED3407A939723A5C639B26916D505C3B5",
                "66B6900981E1EE3CA4206B6B861C02BB",
            ),
            // Silicon Labs' install-code example (UG/AN "Using installation codes").
            (
                "88776655443322111122334455667788D490",
                "FA8081CAAA41D5ADE9B5658799268B88",
            ),
            (
                "0102030405060708090A0B0CA528",
                "B0E05979E16C72567B71A79FDEE35C9E",
            ),
            ("0102030405060708D46D", "0A7E11A360AED8C8C173B67367060EF3"),
            ("0102030405060EB8", "A3761FEFADFEBD66D4D8E26EAEC9CD7B"),
        ] {
            let c = InstallCode::parse(code).unwrap();
            assert_eq!(c.code_len() + 2, code.len() / 2);
            assert_eq!(c.link_key().to_vec(), hex(key), "{code}");
        }
    }

    #[test]
    fn hex_forms_and_refusals() {
        let k = hex("66B6900981E1EE3CA4206B6B861C02BB");
        for t in [
            "83FED3407A939723A5C639B26916D505C3B5",
            "83fe d340 7a93 9723 a5c6 39b2 6916 d505 c3b5",
            "83-FE-D3-40-7A-93-97-23-A5-C6-39-B2-69-16-D5-05-C3-B5",
            "0x83FED3407A939723A5C639B26916D505C3B5\n",
        ] {
            assert_eq!(
                InstallCode::parse(t).unwrap().link_key().to_vec(),
                k,
                "{t:?}"
            );
        }
        assert_eq!(
            InstallCode::parse("83FED3407A939723A5C639B26916D505C3B4"),
            Err(IcError::Crc {
                found: 0xB4C3,
                expected: 0xB5C3
            })
        );
        assert_eq!(
            InstallCode::parse("83FED3407A939723A5C639B26916D505"),
            Err(IcError::Length(16))
        );
        assert_eq!(
            InstallCode::parse("83FED3407A939723A5C639B26916D505C3B"),
            Err(IcError::OddDigits)
        );
        assert_eq!(
            InstallCode::parse("83FED3407A9397 23A5C639B26916D505C3BG"),
            Err(IcError::Hex('G'))
        );
        assert_eq!(InstallCode::parse(""), Err(IcError::Empty));
        assert!(
            InstallCode::parse("83FED3407A939723A5C639B26916D505C3B4")
                .unwrap_err()
                .to_string()
                .contains("written C3B4, the code's is C3B5")
        );
    }

    #[test]
    fn ieee_forms() {
        for t in [
            "00124B0001020304",
            "0x00124b0001020304",
            "00:12:4b:00:01:02:03:04",
            "zb:00124b0001020304",
        ] {
            assert_eq!(parse_ieee(t), Ok(0x0012_4B00_0102_0304), "{t}");
        }
        assert_eq!(parse_ieee("00124B00010203"), Err(IcError::Ieee));
    }

    const CODE: &str = "83FED3407A939723A5C639B26916D505C3B5";
    const IEEE: u64 = 0x0017_8801_08A1_B2C3;

    fn ok(t: &str, format: Format) {
        let p = parse(t).unwrap_or_else(|e| panic!("{t:?}: {e}"));
        assert_eq!((p.ieee, p.format), (Some(IEEE), format), "{t:?}");
        assert_eq!(
            p.secret.link_key().to_vec(),
            hex("66B6900981E1EE3CA4206B6B861C02BB"),
            "{t:?}"
        );
    }

    #[test]
    fn qr_and_label_formats() {
        ok(&format!("Z:0017880108A1B2C3$I:{CODE}"), Format::Csa);
        ok(
            &format!("Z:0017880108A1B2C3$I:{CODE}%G$M:4100$S:1234AB$D:0$N:Light"),
            Format::Csa,
        );
        ok(
            &format!("X:ABC$Z:0017880108a1b2c3$I:{}", CODE.to_lowercase()),
            Format::Csa,
        );
        ok(
            &format!("G$M:751$S:357S00001579$D:FF015734$A:0017880108A1B2C3$I:{CODE}"),
            Format::Aqara,
        );
        ok(
            &format!("HUE:Z:{CODE} M:0017880108A1B2C3 D:H3K A:100B"),
            Format::Hue,
        );
        ok(
            &format!("RB01SG{}0017880108A1B2C3DLK{CODE}", "0".repeat(34)),
            Format::Bosch,
        );
        ok(&format!("0017880108A1B2C3,{CODE}"), Format::Pair);
        ok(&format!("0x0017880108a1b2c3, {CODE}"), Format::Pair);
        ok(
            "00:17:88:01:08:A1:B2:C3 83FE D340 7A93 9723 A5C6 39B2 6916 D505 C3B5",
            Format::Pair,
        );
        ok(&format!("0017880108A1B2C3|{CODE}"), Format::Pair);
        ok(&format!("|0017880108A1B2C3|{CODE}|"), Format::Pair);
        // Bosch with the link key itself.
        let p = parse(&format!(
            "RB01SG{}0017880108A1B2C3DLK66B6900981E1EE3CA4206B6B861C02BB",
            "0".repeat(34)
        ))
        .unwrap();
        assert_eq!((p.ieee, p.format), (Some(IEEE), Format::Bosch));
        assert!(
            matches!(p.secret, Secret::Key(k) if k.to_vec() == hex("66B6900981E1EE3CA4206B6B861C02BB"))
        );
        // The code alone.
        let p = parse(CODE).unwrap();
        assert_eq!((p.ieee, p.format), (None, Format::Hex));
        let p = parse("83FED3407A939723 A5C639B26916D505 C3B5").unwrap();
        assert_eq!(
            (p.ieee, p.format),
            (None, Format::Hex),
            "groups, the first of 16 digits"
        );
        // A known format with a bad code says so.
        assert!(matches!(
            parse("Z:0017880108A1B2C3$I:83FED3407A939723A5C639B26916D505C3B4"),
            Err(IcError::Crc { .. })
        ));
        assert!(matches!(
            parse("HUE:Z:83FED3407A9397 M:0017880108A1B2C3"),
            Err(IcError::Length(7))
        ));
        assert_eq!(parse("  "), Err(IcError::Empty));
        assert!(parse("hello world").is_err());
    }

    #[test]
    fn pending_table() {
        let mut t = PendingCodes::default();
        assert!(t.add(1, [1; 16], 10_000));
        assert!(t.add(1, [2; 16], 20_000), "replaces");
        assert_eq!(t.entries().len(), 1);
        for i in 2..=MAX_PENDING as u64 {
            assert!(t.add(i, [0; 16], 5_000));
        }
        assert!(!t.add(99, [0; 16], 5_000), "full");
        assert_eq!(
            t.list(1_500)[0],
            PendingCode {
                ieee: 1,
                expires_in_s: 19,
                admitted: false
            }
        );
        assert!(t.admitted(1) && !t.admitted(99));
        assert!(t.list(1_500)[0].admitted);
        assert!(t.add(1, [2; 16], 20_000));
        assert!(!t.entries()[0].admitted, "a new code starts over");
        let gone = t.expire(5_000);
        assert_eq!(gone.len(), MAX_PENDING - 1);
        assert_eq!(t.entries()[0].key, [2; 16]);
        assert!(t.remove(1).is_some() && t.is_empty());
    }
}
