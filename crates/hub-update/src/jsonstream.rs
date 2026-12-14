//! A streaming JSON reader for documents that need not fit in RAM (a
//! release manifest on the classic ESP32's updater: 84 KB for hub 0.7.0,
//! more than its largest free block): the bytes go in as they arrive
//! ([`Stream::feed`]) and come out as events, each value with its path
//! from the root ([`Seg`]: object keys, array indexes). Nothing of the
//! document is kept but that path and the value being read: a string
//! value longer than [`Stream::new`]'s cap arrives as [`Scalar::Long`]
//! (its text dropped), so memory stays bounded by the nesting depth, the
//! key lengths and the cap, whatever the document's size.
//!
//! Strict where it matters for a signed document read once: one top-level
//! value, no trailing data, valid escapes; numbers are checked by their
//! JSON grammar and handed over as text.

/// A step of a value's path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Seg {
    /// An object member.
    Key(String),
    /// An array element.
    Index(usize),
}

impl Seg {
    /// The member key, if this is one.
    pub fn key(&self) -> Option<&str> {
        match self {
            Seg::Key(k) => Some(k),
            Seg::Index(_) => None,
        }
    }
}

/// A scalar value.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Scalar<'a> {
    /// A string (unescaped).
    Str(&'a str),
    /// A string longer than the cap: its text is not kept.
    Long,
    /// A number, as written.
    Num(&'a str),
    /// `true` or `false`.
    Bool(bool),
    /// `null`.
    Null,
}

impl Scalar<'_> {
    /// The number as a `u64`, if it is a non-negative integer.
    pub fn u64(&self) -> Option<u64> {
        match self {
            Scalar::Num(n) => n.parse().ok(),
            _ => None,
        }
    }
}

/// What [`Stream::feed`] reports.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Event<'a> {
    /// A scalar value at the path.
    Value(Scalar<'a>),
    /// The object at the path starts.
    Object,
    /// The array at the path starts.
    Array,
    /// The object or array at the path ends.
    End,
}

/// Nesting allowed.
const MAX_DEPTH: usize = 32;
/// Longest object key kept (a longer one reads as [`LONG_KEY`]).
const MAX_KEY: usize = 64;
/// What a key longer than [`MAX_KEY`] reads as (no JSON key matches it).
pub const LONG_KEY: &str = "\u{0}…";
/// Longest number or literal.
const MAX_ATOM: usize = 40;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum St {
    /// A value (after `:`, at the top).
    Value,
    /// A value or `]` (after `[`).
    ValueOrEnd,
    /// A key or `}` (after `{`).
    KeyOrEnd,
    /// A key (after `,` in an object).
    Key,
    /// `:` after a key.
    Colon,
    /// `,` or the container's end after a value.
    After,
    /// In a string (a key's or a value's).
    Str,
    /// After `\` in a string.
    Esc,
    /// `\u` and the hex digits read so far.
    Hex(u8),
    /// A number or literal.
    Atom,
    /// The top-level value read: white space only.
    Done,
}

/// The reader (see the module docs).
#[derive(Debug)]
pub struct Stream {
    st: St,
    /// Open containers: whether each is an object, and the path down to
    /// the value being read (one segment per open container).
    objects: Vec<bool>,
    path: Vec<Seg>,
    /// The string being read is a key.
    key: bool,
    /// The string or atom being read.
    buf: Vec<u8>,
    /// It went over its cap.
    long: bool,
    /// A high surrogate waiting for its low half.
    high: Option<u16>,
    hex: u16,
    cap: usize,
    /// Bytes read (for errors).
    at: u64,
}

type R<T> = Result<T, String>;

impl Stream {
    /// A reader that keeps string values of up to `cap` bytes.
    pub fn new(cap: usize) -> Self {
        Stream {
            st: St::Value,
            objects: Vec::new(),
            path: Vec::new(),
            key: false,
            buf: Vec::new(),
            long: false,
            high: None,
            hex: 0,
            cap,
            at: 0,
        }
    }

    fn err<T>(&self, what: &str) -> R<T> {
        Err(format!("JSON: {what} at byte {}", self.at))
    }

    /// The next bytes of the document: `f(path, event)` for each event
    /// they complete (an error from it ends the reading).
    pub fn feed(&mut self, bytes: &[u8], f: &mut dyn FnMut(&[Seg], Event<'_>) -> R<()>) -> R<()> {
        for &c in bytes {
            self.byte(c, f)?;
            self.at += 1;
        }
        Ok(())
    }

    /// The document ended: an error unless it was one complete value.
    pub fn finish(&mut self, f: &mut dyn FnMut(&[Seg], Event<'_>) -> R<()>) -> R<()> {
        if self.st == St::Atom && self.objects.is_empty() {
            self.atom(f)?;
            self.st = St::Done;
        }
        if self.st == St::Done {
            Ok(())
        } else {
            self.err("unexpected end")
        }
    }

    /// One byte of the string being read (UTF-8 passes through byte by
    /// byte, checked when the string ends).
    fn push(&mut self, c: u8) {
        let cap = if self.key { MAX_KEY } else { self.cap };
        if self.buf.len() >= cap {
            self.long = true;
        } else if !self.long {
            self.buf.push(c);
        }
    }

    fn push_char(&mut self, ch: char) {
        let mut b = [0u8; 4];
        let b = ch.encode_utf8(&mut b).as_bytes();
        let cap = if self.key { MAX_KEY } else { self.cap };
        if self.buf.len() + b.len() > cap {
            self.long = true;
        } else if !self.long {
            self.buf.extend_from_slice(b);
        }
    }

    fn open(&mut self, object: bool, f: &mut dyn FnMut(&[Seg], Event<'_>) -> R<()>) -> R<()> {
        if self.objects.len() >= MAX_DEPTH {
            return self.err("nested too deep");
        }
        f(
            &self.path,
            if object { Event::Object } else { Event::Array },
        )?;
        self.objects.push(object);
        self.path.push(if object {
            Seg::Key(String::new())
        } else {
            Seg::Index(0)
        });
        self.st = if object { St::KeyOrEnd } else { St::ValueOrEnd };
        Ok(())
    }

    fn close(&mut self, object: bool, f: &mut dyn FnMut(&[Seg], Event<'_>) -> R<()>) -> R<()> {
        if self.objects.last() != Some(&object) {
            return self.err(if object {
                "'}' without an object"
            } else {
                "']' without an array"
            });
        }
        self.objects.pop();
        self.path.pop();
        f(&self.path, Event::End)?;
        self.after();
        Ok(())
    }

    /// A value ended.
    fn after(&mut self) {
        self.st = if self.objects.is_empty() {
            St::Done
        } else {
            St::After
        };
    }

    fn start_string(&mut self, key: bool) {
        self.key = key;
        self.buf.clear();
        self.long = false;
        self.high = None;
        self.st = St::Str;
    }

    fn end_string(&mut self, f: &mut dyn FnMut(&[Seg], Event<'_>) -> R<()>) -> R<()> {
        if self.high.is_some() {
            return self.err("a lone surrogate");
        }
        // A cut at the cap may split a character: only a whole string is checked.
        let text = if self.long {
            None
        } else {
            match core::str::from_utf8(&self.buf) {
                Ok(t) => Some(t),
                Err(_) => return self.err("invalid UTF-8"),
            }
        };
        if self.key {
            let k = text.unwrap_or(LONG_KEY).to_string();
            if let Some(Seg::Key(slot)) = self.path.last_mut() {
                *slot = k;
            }
            self.st = St::Colon;
            return Ok(());
        }
        f(
            &self.path,
            Event::Value(text.map_or(Scalar::Long, Scalar::Str)),
        )?;
        self.after();
        Ok(())
    }

    fn atom(&mut self, f: &mut dyn FnMut(&[Seg], Event<'_>) -> R<()>) -> R<()> {
        let v = match core::str::from_utf8(&self.buf).unwrap_or("") {
            "true" => Scalar::Bool(true),
            "false" => Scalar::Bool(false),
            "null" => Scalar::Null,
            n if is_number(n) => Scalar::Num(n),
            _ => return self.err("bad value"),
        };
        f(&self.path, Event::Value(v))
    }

    fn value_start(&mut self, c: u8, f: &mut dyn FnMut(&[Seg], Event<'_>) -> R<()>) -> R<()> {
        match c {
            b'{' => self.open(true, f),
            b'[' => self.open(false, f),
            b'"' => {
                self.start_string(false);
                Ok(())
            }
            b'-' | b'0'..=b'9' | b't' | b'f' | b'n' => {
                self.buf.clear();
                self.buf.push(c);
                self.st = St::Atom;
                Ok(())
            }
            _ => self.err("value expected"),
        }
    }

    fn byte(&mut self, c: u8, f: &mut dyn FnMut(&[Seg], Event<'_>) -> R<()>) -> R<()> {
        let ws = matches!(c, b' ' | b'\t' | b'\n' | b'\r');
        match self.st {
            St::Value | St::ValueOrEnd if ws => Ok(()),
            St::ValueOrEnd if c == b']' => self.close(false, f),
            St::Value | St::ValueOrEnd => self.value_start(c, f),
            St::KeyOrEnd | St::Key | St::Colon | St::After | St::Done if ws => Ok(()),
            St::KeyOrEnd if c == b'}' => self.close(true, f),
            St::KeyOrEnd | St::Key if c == b'"' => {
                self.start_string(true);
                Ok(())
            }
            St::KeyOrEnd | St::Key => self.err("key expected"),
            St::Colon if c == b':' => {
                self.st = St::Value;
                Ok(())
            }
            St::Colon => self.err("':' expected"),
            St::After => match (c, self.objects.last()) {
                (b',', Some(true)) => {
                    self.st = St::Key;
                    Ok(())
                }
                (b',', Some(false)) => {
                    if let Some(Seg::Index(i)) = self.path.last_mut() {
                        *i += 1;
                    }
                    self.st = St::Value;
                    Ok(())
                }
                (b'}', _) => self.close(true, f),
                (b']', _) => self.close(false, f),
                _ => self.err("',' or the end of a container expected"),
            },
            St::Done => self.err("data after the document"),
            St::Str => match c {
                b'"' => self.end_string(f),
                b'\\' => {
                    self.st = St::Esc;
                    Ok(())
                }
                0..=0x1F => self.err("control character in a string"),
                _ => {
                    if self.high.is_some() {
                        return self.err("a lone surrogate");
                    }
                    self.push(c);
                    Ok(())
                }
            },
            St::Esc => {
                let ch = match c {
                    b'"' => '"',
                    b'\\' => '\\',
                    b'/' => '/',
                    b'b' => '\u{8}',
                    b'f' => '\u{c}',
                    b'n' => '\n',
                    b'r' => '\r',
                    b't' => '\t',
                    b'u' => {
                        self.hex = 0;
                        self.st = St::Hex(0);
                        return Ok(());
                    }
                    _ => return self.err("bad escape"),
                };
                if self.high.is_some() {
                    return self.err("a lone surrogate");
                }
                self.push_char(ch);
                self.st = St::Str;
                Ok(())
            }
            St::Hex(n) => {
                let d = match (c as char).to_digit(16) {
                    Some(d) => d as u16,
                    None => return self.err("bad \\u escape"),
                };
                self.hex = (self.hex << 4) | d;
                if n < 3 {
                    self.st = St::Hex(n + 1);
                    return Ok(());
                }
                self.st = St::Str;
                let u = self.hex;
                match (self.high.take(), u) {
                    (None, 0xD800..=0xDBFF) => {
                        self.high = Some(u);
                        Ok(())
                    }
                    (Some(h), 0xDC00..=0xDFFF) => {
                        let cp =
                            0x10000 + ((u32::from(h) - 0xD800) << 10) + (u32::from(u) - 0xDC00);
                        self.push_char(char::from_u32(cp).unwrap_or('\u{FFFD}'));
                        Ok(())
                    }
                    (None, 0xDC00..=0xDFFF) | (Some(_), _) => self.err("a lone surrogate"),
                    (None, u) => {
                        self.push_char(char::from_u32(u32::from(u)).unwrap_or('\u{FFFD}'));
                        Ok(())
                    }
                }
            }
            St::Atom => {
                if matches!(c, b'0'..=b'9' | b'a'..=b'z' | b'A'..=b'Z' | b'.' | b'+' | b'-') {
                    if self.buf.len() >= MAX_ATOM {
                        return self.err("number too long");
                    }
                    self.buf.push(c);
                    return Ok(());
                }
                self.atom(f)?;
                self.after();
                // The byte that ended it.
                self.byte(c, f)
            }
        }
    }
}

/// `s` is a JSON number.
fn is_number(s: &str) -> bool {
    let b = s.as_bytes();
    let mut i = 0;
    let digits = |i: &mut usize| {
        let start = *i;
        while *i < b.len() && b[*i].is_ascii_digit() {
            *i += 1;
        }
        *i - start
    };
    if b.get(i) == Some(&b'-') {
        i += 1;
    }
    match b.get(i) {
        Some(b'0') => i += 1,
        Some(b'1'..=b'9') => {
            digits(&mut i);
        }
        _ => return false,
    }
    if b.get(i) == Some(&b'.') {
        i += 1;
        if digits(&mut i) == 0 {
            return false;
        }
    }
    if matches!(b.get(i), Some(b'e' | b'E')) {
        i += 1;
        if matches!(b.get(i), Some(b'+' | b'-')) {
            i += 1;
        }
        if digits(&mut i) == 0 {
            return false;
        }
    }
    i == b.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every event as `path=value` text, the document fed in pieces of `step` bytes.
    fn events(doc: &[u8], step: usize, cap: usize) -> R<Vec<String>> {
        let mut out = Vec::new();
        let mut s = Stream::new(cap);
        let mut f = |p: &[Seg], e: Event<'_>| {
            let path: Vec<String> = p
                .iter()
                .map(|s| match s {
                    Seg::Key(k) => k.clone(),
                    Seg::Index(i) => i.to_string(),
                })
                .collect();
            out.push(format!("{}={e:?}", path.join("/")));
            Ok(())
        };
        for c in doc.chunks(step.max(1)) {
            s.feed(c, &mut f)?;
        }
        s.finish(&mut f)?;
        Ok(out)
    }

    #[test]
    fn paths_and_values_whatever_the_pieces() {
        let doc = br#" {"a": [1, -2.5e3, "x\"y\u00e9\ud83d\ude00", true, null, {"b": false}], "c": {}, "d": [], "e": "long string"} "#;
        let want = [
            "=Object",
            "a=Array",
            "a/0=Value(Num(\"1\"))",
            "a/1=Value(Num(\"-2.5e3\"))",
            "a/2=Value(Str(\"x\\\"yé😀\"))",
            "a/3=Value(Bool(true))",
            "a/4=Value(Null)",
            "a/5=Object",
            "a/5/b=Value(Bool(false))",
            "a/5=End",
            "a=End",
            "c=Object",
            "c=End",
            "d=Array",
            "d=End",
            "e=Value(Long)",
            "=End",
        ];
        for step in [1, 2, 3, 7, 1000] {
            assert_eq!(events(doc, step, 10).unwrap(), want, "pieces of {step}");
        }
        assert_eq!(events(b"42", 1, 8).unwrap(), ["=Value(Num(\"42\"))"]);
        assert_eq!(events(b"\"\"", 1, 8).unwrap(), ["=Value(Str(\"\"))"]);
    }

    #[test]
    fn what_is_not_json_is_refused() {
        for bad in [
            &b"{"[..],
            b"{\"a\" 1}",
            b"{\"a\": 1,}",
            b"[1,]",
            b"[1 2]",
            b"{\"a\": 1}}",
            b"{} []",
            b"[01]",
            b"[1.]",
            b"[-]",
            b"[tru]",
            b"[\"\\x\"]",
            b"[\"\\ud800\"]",
            b"[\"\\udc00\"]",
            b"[\"a\nb\"]",
            b"[\"\xff\"]",
            b"]",
            b"",
        ] {
            assert!(
                events(bad, 1, 64).is_err(),
                "{:?}",
                String::from_utf8_lossy(bad)
            );
        }
        let deep = "[".repeat(MAX_DEPTH + 1) + &"]".repeat(MAX_DEPTH + 1);
        assert!(events(deep.as_bytes(), 1, 8).is_err());
        let ok = "[".repeat(MAX_DEPTH) + &"]".repeat(MAX_DEPTH);
        assert!(events(ok.as_bytes(), 1, 8).is_ok());
    }

    #[test]
    fn long_keys_and_strings_are_bounded() {
        let key = "k".repeat(MAX_KEY + 1);
        let doc = format!("{{\"{key}\": \"{}\", \"id\": \"é\"}}", "v".repeat(10_000));
        let ev = events(doc.as_bytes(), 5, 1).unwrap();
        assert_eq!(ev[1], format!("{LONG_KEY}=Value(Long)"));
        // A cap of 1 byte: a 2-byte character is too long.
        assert_eq!(ev[2], "id=Value(Long)");
    }
}
