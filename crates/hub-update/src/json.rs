//! A small JSON reader for the update files (GitHub's release answers,
//! `release-manifest.json`, its `.sig`), without serde: the updater
//! (safeboot) has no PSRAM and little flash, so it walks a document in
//! place (a cursor over its bytes; strings without escapes are borrowed)
//! and keeps only the fields it asks for. [`quote`] writes a JSON string.
//!
//! The visitors take `&mut dyn FnMut` (one copy of the walking code,
//! whatever the caller).

use std::borrow::Cow;

/// A cursor over a JSON document.
pub struct Json<'a> {
    s: &'a [u8],
    at: usize,
    depth: u32,
}

/// Nesting allowed (GitHub's answers have about 5 levels).
const MAX_DEPTH: u32 = 32;

type R<T> = Result<T, String>;

impl<'a> Json<'a> {
    /// A cursor at the start of `s`.
    pub fn new(s: &'a [u8]) -> Self {
        Json { s, at: 0, depth: 0 }
    }

    fn err<T>(&self, what: &str) -> R<T> {
        Err(format!("JSON: {what} at byte {}", self.at))
    }

    fn ws(&mut self) {
        while self.at < self.s.len() && matches!(self.s[self.at], b' ' | b'\t' | b'\n' | b'\r') {
            self.at += 1;
        }
    }

    /// The next byte after white space (`{`: an object, `"`: a string, …).
    pub fn peek(&mut self) -> Option<u8> {
        self.ws();
        self.s.get(self.at).copied()
    }

    fn eat(&mut self, c: u8) -> R<()> {
        if self.peek() == Some(c) {
            self.at += 1;
            Ok(())
        } else {
            self.err(&format!("'{}' expected", c as char))
        }
    }

    fn nest(&mut self) -> R<()> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            self.err("nested too deep")
        } else {
            Ok(())
        }
    }

    /// The object at the cursor: `f(key, cursor)` for each member, which
    /// must read or [`Json::skip`] the member's value.
    pub fn object(&mut self, f: &mut dyn FnMut(&str, &mut Json<'a>) -> R<()>) -> R<()> {
        self.eat(b'{')?;
        self.nest()?;
        if self.peek() == Some(b'}') {
            self.at += 1;
            self.depth -= 1;
            return Ok(());
        }
        loop {
            let key = self.string()?;
            self.eat(b':')?;
            f(&key, self)?;
            match self.peek() {
                Some(b',') => self.at += 1,
                Some(b'}') => {
                    self.at += 1;
                    self.depth -= 1;
                    return Ok(());
                }
                _ => return self.err("',' or '}' expected"),
            }
        }
    }

    /// The array at the cursor: `f(cursor)` for each element, which must
    /// read or skip it.
    pub fn array(&mut self, f: &mut dyn FnMut(&mut Json<'a>) -> R<()>) -> R<()> {
        self.eat(b'[')?;
        self.nest()?;
        if self.peek() == Some(b']') {
            self.at += 1;
            self.depth -= 1;
            return Ok(());
        }
        loop {
            f(self)?;
            match self.peek() {
                Some(b',') => self.at += 1,
                Some(b']') => {
                    self.at += 1;
                    self.depth -= 1;
                    return Ok(());
                }
                _ => return self.err("',' or ']' expected"),
            }
        }
    }

    /// The string at the cursor.
    pub fn string(&mut self) -> R<Cow<'a, str>> {
        self.eat(b'"')?;
        let start = self.at;
        let mut escaped = false;
        loop {
            match self.s.get(self.at) {
                None => return self.err("unterminated string"),
                Some(b'"') => break,
                Some(b'\\') => {
                    escaped = true;
                    self.at += 2;
                }
                Some(_) => self.at += 1,
            }
        }
        let raw = &self.s[start..self.at.min(self.s.len())];
        self.at += 1;
        let text = core::str::from_utf8(raw)
            .map_err(|_| format!("JSON: string not UTF-8 at byte {start}"))?;
        if !escaped {
            return Ok(Cow::Borrowed(text));
        }
        unescape(text)
            .map(Cow::Owned)
            .ok_or_else(|| format!("JSON: bad escape in the string at byte {start}"))
    }

    fn token(&mut self) -> &'a [u8] {
        self.ws();
        let start = self.at;
        while self.at < self.s.len()
            && !matches!(
                self.s[self.at],
                b',' | b'}' | b']' | b' ' | b'\t' | b'\n' | b'\r'
            )
        {
            self.at += 1;
        }
        &self.s[start..self.at]
    }

    /// The non-negative integer at the cursor.
    pub fn u64(&mut self) -> R<u64> {
        let t = self.token();
        core::str::from_utf8(t)
            .ok()
            .and_then(|t| t.parse().ok())
            .map_or_else(|| self.err("integer expected"), Ok)
    }

    /// The boolean at the cursor (`null` reads as false).
    pub fn bool(&mut self) -> R<bool> {
        match self.token() {
            b"true" => Ok(true),
            b"false" | b"null" => Ok(false),
            _ => self.err("boolean expected"),
        }
    }

    /// The string at the cursor, or `None` for any other value (skipped).
    pub fn opt_string(&mut self) -> R<Option<Cow<'a, str>>> {
        if self.peek() == Some(b'"') {
            self.string().map(Some)
        } else {
            self.skip().map(|()| None)
        }
    }

    /// Skips the value at the cursor.
    pub fn skip(&mut self) -> R<()> {
        match self.peek() {
            Some(b'{') => self.object(&mut |_, j| j.skip()),
            Some(b'[') => self.array(&mut |j| j.skip()),
            Some(b'"') => self.string().map(drop),
            Some(_) => {
                if self.token().is_empty() {
                    self.err("value expected")
                } else {
                    Ok(())
                }
            }
            None => self.err("value expected"),
        }
    }
}

fn unescape(s: &str) -> Option<String> {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars();
    while let Some(c) = it.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        let hex4 = |it: &mut core::str::Chars<'_>| -> Option<u32> {
            let h: String = it.by_ref().take(4).collect();
            (h.len() == 4)
                .then(|| u32::from_str_radix(&h, 16).ok())
                .flatten()
        };
        out.push(match it.next()? {
            '"' => '"',
            '\\' => '\\',
            '/' => '/',
            'b' => '\u{8}',
            'f' => '\u{c}',
            'n' => '\n',
            'r' => '\r',
            't' => '\t',
            'u' => {
                let hi = hex4(&mut it)?;
                let code = if (0xD800..0xDC00).contains(&hi) {
                    if it.next()? != '\\' || it.next()? != 'u' {
                        return None;
                    }
                    let lo = hex4(&mut it)?;
                    0x10000 + ((hi - 0xD800) << 10) + (lo.checked_sub(0xDC00)? & 0x3FF)
                } else {
                    hi
                };
                char::from_u32(code)?
            }
            _ => return None,
        });
    }
    Some(out)
}

/// `s` as a JSON string, quotes included.
pub fn quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn walks_a_document_and_reads_what_is_asked() {
        let doc = br#" {"tag": "hub-v0.5.1", "n": 42, "ok": true, "skip": {"a": [1, 2.5e3, null, {"b": "c"}], "d": "e\"f"},
            "boards": [{"id": "x", "files": {"app": {"name": "a.bin", "size": 7}}}, {"id": "y\u00e9\ud83d\ude00"}], "empty": [], "o": {}} "#;
        let (mut tag, mut n, mut ok, mut ids, mut app) =
            (String::new(), 0, false, Vec::new(), None);
        Json::new(doc)
            .object(&mut |k, j| match k {
                "tag" => j.string().map(|s| tag = s.into_owned()),
                "n" => j.u64().map(|v| n = v),
                "ok" => j.bool().map(|v| ok = v),
                "boards" => j.array(&mut |j| {
                    j.object(&mut |k, j| match k {
                        "id" => j.string().map(|s| ids.push(s.into_owned())),
                        "files" => j.object(&mut |k, j| match k {
                            "app" => j.object(&mut |k, j| match k {
                                "name" => j.string().map(|s| app = Some(s.into_owned())),
                                _ => j.skip(),
                            }),
                            _ => j.skip(),
                        }),
                        _ => j.skip(),
                    })
                }),
                _ => j.skip(),
            })
            .unwrap();
        assert_eq!((tag.as_str(), n, ok), ("hub-v0.5.1", 42, true));
        assert_eq!(ids, ["x", "yé😀"]);
        assert_eq!(app.as_deref(), Some("a.bin"));
    }

    #[test]
    fn broken_documents_are_errors() {
        for bad in [
            &b"{\"a\": }"[..],
            b"{\"a\" 1}",
            b"[1, 2",
            b"{\"a\": \"x",
            b"\"\\q\"",
            b"",
        ] {
            assert!(
                Json::new(bad).skip().is_err(),
                "{:?}",
                String::from_utf8_lossy(bad)
            );
        }
        let deep = "[".repeat(40) + &"]".repeat(40);
        assert!(Json::new(deep.as_bytes()).skip().is_err());
        assert!(Json::new(b"\"x\"").u64().is_err());
    }

    #[test]
    fn quoting() {
        assert_eq!(quote("a\"b\\c\nd\u{1}"), r#""a\"b\\c\nd\u0001""#);
        let q = quote("tab\there é");
        assert_eq!(Json::new(q.as_bytes()).string().unwrap(), "tab\there é");
    }
}
