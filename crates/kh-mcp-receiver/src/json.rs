//! A JSON reader that keeps byte offsets and refuses a member name given
//! twice in one object (`docs/MCP-CALL-TOKEN.md`, D-192, D-194).

use std::ops::Range;

/// A member of an object: the byte ranges of its name, quotes included,
/// and of its value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Member {
    pub name: Range<usize>,
    pub value: Range<usize>,
}

/// The deepest nesting of arrays and objects taken, so that a body cannot
/// exhaust the stack.
pub const MAX_DEPTH: usize = 64;

/// Checks that `bytes` is one JSON text (RFC 8259) in UTF-8 in which no
/// object gives a member name twice, names compared after their escapes
/// are decoded: `"a\/b"` and `"a/b"` are the same name.
pub fn check(bytes: &[u8]) -> Result<(), String> {
    std::str::from_utf8(bytes).map_err(|_| "the body is not UTF-8".to_string())?;
    let mut reader = Reader { bytes, at: 0 };
    reader.space();
    reader.value(0)?;
    reader.space();
    if reader.at != bytes.len() {
        return Err(format!("more after the JSON text, at byte {}", reader.at));
    }
    Ok(())
}

/// The member at `path` from the top-level object of `bytes`, which must
/// have passed `check`: `["params", "_meta", "k"]` is `params._meta.k`.
/// None if a step is missing or not an object.
pub fn member(bytes: &[u8], path: &[&str]) -> Option<Member> {
    let mut reader = Reader { bytes, at: 0 };
    let mut found = None;
    for name in path {
        reader.space();
        let members = reader.object_members().ok()?;
        let member = members.into_iter().find(|(n, _)| n == name)?.1;
        reader.at = member.value.start;
        found = Some(member);
    }
    found
}

struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl Reader<'_> {
    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.at).copied()
    }

    fn space(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.at += 1;
        }
    }

    fn expect(&mut self, byte: u8) -> Result<(), String> {
        if self.peek() == Some(byte) {
            self.at += 1;
            Ok(())
        } else {
            Err(format!("expected {:?} at byte {}", byte as char, self.at))
        }
    }

    /// Reads one value at `depth`, refusing a repeated member name in any
    /// object within it.
    fn value(&mut self, depth: usize) -> Result<(), String> {
        if depth > MAX_DEPTH {
            return Err("the JSON is nested too deeply".into());
        }
        match self.peek() {
            Some(b'{') => {
                let mut names: Vec<String> = Vec::new();
                self.at += 1;
                self.space();
                if self.peek() == Some(b'}') {
                    self.at += 1;
                    return Ok(());
                }
                loop {
                    self.space();
                    let name = self.string()?;
                    if names.contains(&name) {
                        return Err(format!("the member name {name:?} is given twice"));
                    }
                    names.push(name);
                    self.space();
                    self.expect(b':')?;
                    self.space();
                    self.value(depth + 1)?;
                    self.space();
                    match self.peek() {
                        Some(b',') => self.at += 1,
                        Some(b'}') => {
                            self.at += 1;
                            return Ok(());
                        }
                        _ => return Err(format!("expected , or }} at byte {}", self.at)),
                    }
                }
            }
            Some(b'[') => {
                self.at += 1;
                self.space();
                if self.peek() == Some(b']') {
                    self.at += 1;
                    return Ok(());
                }
                loop {
                    self.space();
                    self.value(depth + 1)?;
                    self.space();
                    match self.peek() {
                        Some(b',') => self.at += 1,
                        Some(b']') => {
                            self.at += 1;
                            return Ok(());
                        }
                        _ => return Err(format!("expected , or ] at byte {}", self.at)),
                    }
                }
            }
            Some(b'"') => self.string().map(|_| ()),
            Some(b't') => self.word(b"true"),
            Some(b'f') => self.word(b"false"),
            Some(b'n') => self.word(b"null"),
            Some(b'-' | b'0'..=b'9') => self.number(),
            _ => Err(format!("not a JSON value at byte {}", self.at)),
        }
    }

    fn word(&mut self, word: &[u8]) -> Result<(), String> {
        if self.bytes[self.at..].starts_with(word) {
            self.at += word.len();
            Ok(())
        } else {
            Err(format!("not a JSON value at byte {}", self.at))
        }
    }

    fn digits(&mut self) -> usize {
        let start = self.at;
        while matches!(self.peek(), Some(b'0'..=b'9')) {
            self.at += 1;
        }
        self.at - start
    }

    fn number(&mut self) -> Result<(), String> {
        let bad = |at| format!("a malformed number at byte {at}");
        let start = self.at;
        if self.peek() == Some(b'-') {
            self.at += 1;
        }
        match self.peek() {
            Some(b'0') => self.at += 1,
            Some(b'1'..=b'9') => {
                self.digits();
            }
            _ => return Err(bad(start)),
        }
        if self.peek() == Some(b'.') {
            self.at += 1;
            if self.digits() == 0 {
                return Err(bad(start));
            }
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.at += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.at += 1;
            }
            if self.digits() == 0 {
                return Err(bad(start));
            }
        }
        Ok(())
    }

    fn hex4(&mut self) -> Result<u32, String> {
        let text = self
            .bytes
            .get(self.at..self.at + 4)
            .and_then(|b| std::str::from_utf8(b).ok())
            .filter(|t| t.bytes().all(|c| c.is_ascii_hexdigit()))
            .ok_or_else(|| format!("a malformed \\u escape at byte {}", self.at))?;
        self.at += 4;
        u32::from_str_radix(text, 16).map_err(|e| e.to_string())
    }

    /// Reads a string and returns it decoded.
    fn string(&mut self) -> Result<String, String> {
        self.expect(b'"')?;
        let mut out = Vec::new();
        loop {
            let Some(byte) = self.peek() else {
                return Err("an unterminated string".into());
            };
            self.at += 1;
            match byte {
                b'"' => break,
                0..=0x1f => return Err("a control character in a string".into()),
                b'\\' => {
                    let escape = self.peek().ok_or("an unterminated string")?;
                    self.at += 1;
                    let c = match escape {
                        b'"' => '"',
                        b'\\' => '\\',
                        b'/' => '/',
                        b'b' => '\u{8}',
                        b'f' => '\u{c}',
                        b'n' => '\n',
                        b'r' => '\r',
                        b't' => '\t',
                        b'u' => {
                            let first = self.hex4()?;
                            let code = match first {
                                0xd800..=0xdbff => {
                                    if !self.bytes[self.at..].starts_with(b"\\u") {
                                        return Err("a lone surrogate in a string".into());
                                    }
                                    self.at += 2;
                                    let second = self.hex4()?;
                                    if !(0xdc00..=0xdfff).contains(&second) {
                                        return Err("a lone surrogate in a string".into());
                                    }
                                    0x10000 + ((first - 0xd800) << 10) + (second - 0xdc00)
                                }
                                0xdc00..=0xdfff => {
                                    return Err("a lone surrogate in a string".into())
                                }
                                code => code,
                            };
                            char::from_u32(code).ok_or("an invalid \\u escape")?
                        }
                        _ => return Err(format!("a bad escape at byte {}", self.at - 1)),
                    };
                    let mut buf = [0u8; 4];
                    out.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
                }
                other => out.push(other),
            }
        }
        String::from_utf8(out).map_err(|_| "a string that is not UTF-8".to_string())
    }

    /// Reads the object at the current position and returns its members,
    /// names decoded, values skipped.
    fn object_members(&mut self) -> Result<Vec<(String, Member)>, String> {
        self.expect(b'{')?;
        let mut members = Vec::new();
        self.space();
        if self.peek() == Some(b'}') {
            return Ok(members);
        }
        loop {
            self.space();
            let name_start = self.at;
            let name = self.string()?;
            let name_end = self.at;
            self.space();
            self.expect(b':')?;
            self.space();
            let value_start = self.at;
            self.value(0)?;
            members.push((
                name,
                Member {
                    name: name_start..name_end,
                    value: value_start..self.at,
                },
            ));
            self.space();
            match self.peek() {
                Some(b',') => self.at += 1,
                Some(b'}') => return Ok(members),
                _ => return Err("expected , or }".into()),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn valid_json_is_taken() {
        for text in [
            r#"{}"#,
            r#"{"a":[1,-2.5e3,true,false,null,"x\"\\\/\b\f\n\r\t\u00e9\ud83d\ude00"],"b":{"c":{}}}"#,
            " [ ] ",
            "0",
            r#""é""#,
        ] {
            assert!(check(text.as_bytes()).is_ok(), "{text}");
        }
    }

    #[test]
    fn invalid_json_is_refused() {
        for text in [
            "",
            "{",
            r#"{"a":1,}"#,
            r#"{"a" 1}"#,
            "[1,]",
            "01",
            "1.",
            "-",
            "+1",
            r#""\x""#,
            "\"\u{1}\"",
            r#""\ud800""#,
            r#""\udc00x""#,
            "nul",
            "{} {}",
            "'a'",
        ] {
            assert!(check(text.as_bytes()).is_err(), "{text:?}");
        }
        assert!(check(b"\"\xff\"").is_err(), "not UTF-8");
        let deep = "[".repeat(10_000) + &"]".repeat(10_000);
        assert!(check(deep.as_bytes()).is_err(), "too deep");
    }

    #[test]
    fn a_member_name_given_twice_is_refused_at_any_level() {
        for text in [
            r#"{"a":1,"a":2}"#,
            r#"{"p":{"m":{"k":1,"k":1}}}"#,
            r#"[{"x":1,"y":2,"x":3}]"#,
            r#"{"dev.killhook/call-token":"t","dev.killhook\/call-token":"t"}"#,
            r#"{"a":1,"\u0061":1}"#,
        ] {
            let error = check(text.as_bytes()).unwrap_err();
            assert!(error.contains("twice"), "{text}: {error}");
        }
        assert!(check(br#"{"a":{"a":1},"b":{"a":1}}"#).is_ok());
    }

    #[test]
    fn a_member_is_found_by_its_path_with_its_byte_ranges() {
        let text = br#"{ "id" : 1.50 , "params":{"_meta":{"k":"v","n":{"x":[1]}}}}"#;
        let id = member(text, &["id"]).unwrap();
        assert_eq!(&text[id.name.clone()], br#""id""#);
        assert_eq!(&text[id.value.clone()], b"1.50");
        let k = member(text, &["params", "_meta", "k"]).unwrap();
        assert_eq!(&text[k.value.clone()], br#""v""#);
        let n = member(text, &["params", "_meta", "n"]).unwrap();
        assert_eq!(&text[n.value.clone()], br#"{"x":[1]}"#);
        assert!(member(text, &["params", "missing"]).is_none());
        assert!(member(text, &["id", "x"]).is_none(), "not an object");
        // A name found by its value, escapes decoded.
        let escaped = br#"{"a\/b":2}"#;
        assert_eq!(&escaped[member(escaped, &["a/b"]).unwrap().value], b"2");
    }
}
