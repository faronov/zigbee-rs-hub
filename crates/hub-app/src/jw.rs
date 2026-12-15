//! A compact JSON text writer for API results.
//!
//! A `serde_json::Value` object costs a B-tree node (about 700 bytes on the
//! S3) plus an allocation per key: a result of a few dozen objects needs
//! tens of kilobytes of heap, more than a hub without PSRAM has (the
//! diagnostics result ran it out of memory). Results are written as text
//! instead, straight into the result frame, with fallible allocation: a
//! result that does not fit reports `no_space` instead of aborting the
//! firmware.

use std::fmt::{Display, Write as _};

use hub_devices::hub::ApiError;

/// Where a [`Jw`] was ([`Jw::mark`]), to go back to.
#[derive(Debug, Clone, Copy)]
pub struct Mark {
    len: usize,
    comma: bool,
    after_key: bool,
    oom: bool,
}

/// The writer. Values after [`key`](Self::key) or inside arrays get their
/// commas automatically.
pub struct Jw {
    s: String,
    comma: bool,
    after_key: bool,
    oom: bool,
    /// Only counts the bytes ([`counter`](Self::counter)): `s` stays empty.
    counting: Option<usize>,
}

impl Jw {
    /// A result frame for request `id`, `capacity` bytes reserved up front;
    /// the result value follows.
    pub fn result(id: u64, capacity: usize) -> Result<Self, ApiError> {
        let mut s = String::new();
        s.try_reserve_exact(capacity.max(64)).map_err(|_| oom())?;
        let _ = write!(s, "{{\"id\":{id},\"type\":\"result\",\"success\":true,\"result\":");
        Ok(Self { s, comma: false, after_key: true, oom: false, counting: None })
    }

    /// A bare JSON value (no frame around it), `capacity` bytes reserved.
    pub fn value(capacity: usize) -> Result<Self, ApiError> {
        let mut s = String::new();
        s.try_reserve_exact(capacity.max(64)).map_err(|_| oom())?;
        Ok(Self { s, comma: false, after_key: true, oom: false, counting: None })
    }

    /// A writer that keeps no text, only its length ([`len`](Self::len)):
    /// a value written to it first, then to [`value`](Self::value) of
    /// exactly that size, takes one block of its size and no growth.
    pub fn counter() -> Self {
        Self { s: String::new(), comma: false, after_key: true, oom: false, counting: Some(0) }
    }

    /// The value's text (see [`value`](Self::value)).
    pub fn finish_value(self) -> Result<String, ApiError> {
        if self.oom { Err(oom()) } else { Ok(self.s) }
    }

    fn push(&mut self, t: &str) {
        if let Some(n) = &mut self.counting {
            *n += t.len();
            return;
        }
        if self.s.capacity() - self.s.len() < t.len() && self.s.try_reserve(t.len().max(self.s.len() / 2)).is_err() {
            self.oom = true;
            return;
        }
        self.s.push_str(t);
    }

    fn sep(&mut self) {
        if !self.after_key && self.comma {
            self.push(",");
        }
        self.after_key = false;
    }

    /// `"k":` (the value follows).
    pub fn key(&mut self, k: &str) -> &mut Self {
        if self.comma {
            self.push(",");
        }
        self.string(k);
        self.push(":");
        self.after_key = true;
        self
    }

    /// `{`.
    pub fn obj(&mut self) -> &mut Self {
        self.sep();
        self.push("{");
        self.comma = false;
        self
    }

    /// `}`.
    pub fn end_obj(&mut self) -> &mut Self {
        self.push("}");
        self.comma = true;
        self
    }

    /// `[`.
    pub fn arr(&mut self) -> &mut Self {
        self.sep();
        self.push("[");
        self.comma = false;
        self
    }

    /// `]`.
    pub fn end_arr(&mut self) -> &mut Self {
        self.push("]");
        self.comma = true;
        self
    }

    fn string(&mut self, v: &str) {
        self.push("\"");
        let mut start = 0;
        for (i, c) in v.char_indices() {
            let esc = match c {
                '"' => "\\\"",
                '\\' => "\\\\",
                '\n' => "\\n",
                c if (c as u32) < 0x20 => "",
                _ => continue,
            };
            self.push(&v[start..i]);
            if esc.is_empty() {
                let _ = write!(Text(self), "\\u{:04x}", c as u32);
            } else {
                self.push(esc);
            }
            start = i + c.len_utf8();
        }
        self.push(&v[start..]);
        self.push("\"");
    }

    /// A string value.
    pub fn str(&mut self, v: &str) -> &mut Self {
        self.sep();
        self.string(v);
        self.comma = true;
        self
    }

    /// A number (or anything whose `Display` is valid JSON: `bool`).
    pub fn num(&mut self, v: impl Display) -> &mut Self {
        self.sep();
        // Straight into the text: no string of its own.
        let _ = write!(Text(self), "{v}");
        self.comma = true;
        self
    }

    /// `null`.
    pub fn null(&mut self) -> &mut Self {
        self.raw("null")
    }

    /// A value already in JSON form.
    pub fn raw(&mut self, json: &str) -> &mut Self {
        self.sep();
        self.push(json);
        self.comma = true;
        self
    }

    /// `"k": v` for an optional string (null when absent).
    pub fn opt_str(&mut self, k: &str, v: Option<&str>) -> &mut Self {
        self.key(k);
        match v {
            Some(v) => self.str(v),
            None => self.null(),
        }
    }

    /// The frame text; `no_space` if memory ran out on the way.
    pub fn finish(mut self) -> Result<String, ApiError> {
        self.push("}");
        if self.oom { Err(oom()) } else { Ok(self.s) }
    }

    /// Where it is now.
    pub fn mark(&self) -> Mark {
        Mark { len: self.len(), comma: self.comma, after_key: self.after_key, oom: self.oom }
    }

    /// What was written since `m` goes (a value that did not fit).
    pub fn rollback(&mut self, m: Mark) {
        match &mut self.counting {
            Some(n) => *n = m.len,
            None => self.s.truncate(m.len),
        }
        (self.comma, self.after_key, self.oom) = (m.comma, m.after_key, m.oom);
    }

    /// Memory ran out on the way (the text is incomplete).
    pub fn is_oom(&self) -> bool {
        self.oom
    }

    /// Bytes written so far.
    pub fn len(&self) -> usize {
        self.counting.unwrap_or(self.s.len())
    }

    /// Nothing written yet besides the frame head.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// A [`Jw`]'s text as a `fmt::Write` target (numbers).
struct Text<'a>(&'a mut Jw);

impl std::fmt::Write for Text<'_> {
    fn write_str(&mut self, t: &str) -> std::fmt::Result {
        self.0.push(t);
        Ok(())
    }
}

/// The error for results too large for the hub's free memory.
pub fn oom() -> ApiError {
    ApiError::new("no_space", "not enough free memory on the hub for this result")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value as J, json};

    #[test]
    fn a_result_too_large_is_an_error_not_an_abort() {
        assert_eq!(Jw::result(1, usize::MAX / 2).err().map(|e| e.code), Some("no_space".to_string()));
    }

    #[test]
    fn writes_valid_compact_json() {
        let mut w = Jw::result(7, 8).unwrap();
        w.obj().key("a").num(1).key("s").str("q\"\\\n\u{1}é").key("l").arr();
        for i in 0..3 {
            w.obj().key("i").num(i).key("t").num(i % 2 == 0).end_obj();
        }
        w.end_arr().opt_str("n", None).key("e").arr().end_arr().key("r").raw("{\"x\":[1]}").end_obj();
        let text = w.finish().unwrap();
        let v: J = serde_json::from_str(&text).unwrap();
        assert_eq!(v["id"], 7);
        assert_eq!(v["success"], true);
        assert_eq!(
            v["result"],
            json!({"a": 1, "s": "q\"\\\n\u{1}é", "l": [{"i": 0, "t": true}, {"i": 1, "t": false}, {"i": 2, "t": true}], "n": null, "e": [], "r": {"x": [1]}})
        );
    }

    /// A counter measures the text exactly (rollbacks too): written again
    /// into a block of that size, it takes no other.
    #[test]
    fn a_counter_sizes_the_text_exactly() {
        let write = |w: &mut Jw| {
            w.obj().key("n").num(-12.5).key("s").str("é\u{1}\"").key("l").arr();
            let m = w.mark();
            w.str("gone");
            w.rollback(m);
            w.num(u64::MAX).null().end_arr().end_obj();
        };
        let mut n = Jw::counter();
        write(&mut n);
        let mut w = Jw::value(n.len()).unwrap();
        let block = w.s.capacity();
        write(&mut w);
        let text = w.finish_value().unwrap();
        assert_eq!((text.len(), text.capacity()), (n.len(), block));
        assert_eq!(text, r#"{"n":-12.5,"s":"é\u0001\"","l":[18446744073709551615,null]}"#);
    }

    /// A value taken back leaves the text as it was, its commas too.
    #[test]
    fn a_rollback_takes_a_value_back() {
        let mut w = Jw::value(8).unwrap();
        w.arr().num(1);
        let m = w.mark();
        w.obj().key("x").arr().num(2).end_arr().end_obj();
        w.rollback(m);
        w.num(3).end_arr();
        assert_eq!(w.finish_value().unwrap(), "[1,3]");
        let mut w = Jw::value(8).unwrap();
        w.obj().key("l").arr();
        let m = w.mark();
        w.str("gone");
        w.rollback(m);
        w.str("kept").end_arr().end_obj();
        assert_eq!(w.finish_value().unwrap(), "{\"l\":[\"kept\"]}");
    }
}
