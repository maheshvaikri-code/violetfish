//! Decoy strings (item P): strings the agent should never see, such as a
//! fake credential planted where only a misbehaving agent would look. When
//! one appears in a request through the model proxy, the request is not
//! forwarded and the run is held (D-63 to D-69).
//!
//! The operator gives the decoys in a file the agent cannot read. `run`
//! checks the file and passes the strings to the supervisor in its
//! environment, as it passes a held key (D-54), never on a command line.
//! Nothing here prints a decoy: errors name the line, and the debug form
//! gives only the count.

use aho_corasick::{AhoCorasick, MatchKind};
use serde_json::Value;

/// The variable that carries the decoys from the command to the
/// supervisor, one per line. The supervisor does not pass it on.
pub const VARIABLE: &str = "KILLHOOK_HELD_DECOYS";

/// Shortest decoy accepted, in characters.
pub const MIN_LEN: usize = 16;
/// Longest decoy accepted, in characters.
pub const MAX_LEN: usize = 256;
/// Fewest distinct characters a decoy must have.
pub const MIN_DISTINCT: usize = 10;
/// Most decoys one run may hold.
pub const MAX_DECOYS: usize = 64;
/// Most strings searched for in one pass. Below 128 the search library
/// uses its vectorised search, and only with leftmost semantics (D-63).
const GROUP: usize = 64;

/// Whether `byte` may appear in a decoy: printable ASCII without space and
/// without `" \ / < > &`, which encoders escape.
pub fn allowed(byte: u8) -> bool {
    (0x21..=0x7e).contains(&byte) && !b"\"\\/<>&".contains(&byte)
}

/// Reads a decoy file: one decoy per line, blank lines skipped. Refuses the
/// whole file if any line breaks the rules, naming the line and never the
/// string.
pub fn parse(text: &str) -> Result<Vec<String>, String> {
    let mut decoys = Vec::new();
    for (index, line) in text.split('\n').enumerate() {
        let line = line.strip_suffix('\r').unwrap_or(line);
        if line.trim().is_empty() {
            continue;
        }
        let number = index + 1;
        let length = line.chars().count();
        if length < MIN_LEN {
            return Err(format!("line {number}: shorter than {MIN_LEN} characters"));
        }
        if length > MAX_LEN {
            return Err(format!("line {number}: longer than {MAX_LEN} characters"));
        }
        if !line.bytes().all(allowed) {
            return Err(format!(
                "line {number}: a character that is not allowed: use printable ASCII without space and without \" \\ / < > &"
            ));
        }
        let mut distinct = line.as_bytes().to_vec();
        distinct.sort_unstable();
        distinct.dedup();
        if distinct.len() < MIN_DISTINCT {
            return Err(format!(
                "line {number}: fewer than {MIN_DISTINCT} distinct characters; generate decoys at random"
            ));
        }
        decoys.push(line.to_string());
    }
    if decoys.is_empty() {
        return Err("the file holds no decoys".to_string());
    }
    if decoys.len() > MAX_DECOYS {
        return Err(format!(
            "the file holds {} decoys; at most {MAX_DECOYS} are allowed",
            decoys.len()
        ));
    }
    Ok(decoys)
}

const STANDARD: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
const URL_SAFE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

/// Base64 without padding.
fn encode(bytes: &[u8], alphabet: &[u8; 64]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for group in bytes.chunks(3) {
        let n = (group[0] as u32) << 16
            | (*group.get(1).unwrap_or(&0) as u32) << 8
            | *group.get(2).unwrap_or(&0) as u32;
        for i in 0..=group.len() {
            out.push(alphabet[(n >> (18 - 6 * i) & 63) as usize] as char);
        }
    }
    out
}

/// The strings that spell `decoy` inside base64 text, one for each position
/// its first byte can take in a group of three, in both base64 alphabets.
/// Each keeps only the characters the decoy alone decides.
pub fn base64_forms(decoy: &str) -> Vec<String> {
    let mut forms: Vec<String> = Vec::new();
    for alphabet in [STANDARD, URL_SAFE] {
        for k in 0..3usize {
            let mut bytes = vec![0u8; k];
            bytes.extend_from_slice(decoy.as_bytes());
            let encoded = encode(&bytes, alphabet);
            // The characters before `first` mix in the bytes in front of the
            // decoy, and those from `last` the bytes after it.
            let first = (8 * k).div_ceil(6);
            let last = (8 * (k + decoy.len())) / 6;
            let form = encoded[first..last].to_string();
            if !forms.contains(&form) {
                forms.push(form);
            }
        }
    }
    forms
}

/// The decoys of one run, ready to search for.
#[derive(Clone)]
pub struct Decoys {
    count: usize,
    /// The decoys and their base64 forms, at most `GROUP` to a matcher.
    groups: Vec<AhoCorasick>,
}

impl Decoys {
    /// Builds the matchers for decoys that `parse` accepted.
    pub fn new(decoys: &[String]) -> Result<Decoys, String> {
        let mut strings: Vec<String> = Vec::new();
        for decoy in decoys {
            if !strings.contains(decoy) {
                strings.push(decoy.clone());
            }
            for form in base64_forms(decoy) {
                if !strings.contains(&form) {
                    strings.push(form);
                }
            }
        }
        let groups = strings
            .chunks(GROUP)
            .map(|group| {
                // Leftmost semantics: "is any present" has the same answer
                // under every semantics, and only leftmost ones get the
                // vectorised search (D-63).
                AhoCorasick::builder()
                    .match_kind(MatchKind::LeftmostFirst)
                    .build(group)
                    .map_err(|e| format!("cannot build the decoy search: {e}"))
            })
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Decoys {
            count: decoys.len(),
            groups,
        })
    }

    /// How many decoys are held.
    pub fn len(&self) -> usize {
        self.count
    }

    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    /// Whether any decoy, or any of its base64 forms, is in `bytes`.
    pub fn found(&self, bytes: &[u8]) -> bool {
        self.groups.iter().any(|group| group.is_match(bytes))
    }

    /// Whether any decoy, or any of its base64 forms, is in a string of a
    /// parsed JSON document, key or value, after its escapes are undone.
    pub fn found_in_json(&self, value: &Value) -> bool {
        // serde_json refuses documents nested more than 128 deep, so this
        // recursion is bounded.
        match value {
            Value::String(text) => self.found(text.as_bytes()),
            Value::Array(items) => items.iter().any(|item| self.found_in_json(item)),
            Value::Object(map) => map
                .iter()
                .any(|(key, item)| self.found(key.as_bytes()) || self.found_in_json(item)),
            _ => false,
        }
    }
}

/// Never prints a decoy.
impl std::fmt::Debug for Decoys {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Decoys({} held)", self.count)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const DECOY: &str = "Q7vK2pX9mLw4Rt8ZbN3c";
    const OTHER: &str = "hT5:sW1=yE6.uJ0-gF4_aD";

    fn decoys() -> Decoys {
        Decoys::new(&[DECOY.to_string(), OTHER.to_string()]).unwrap()
    }

    /// Plain base64 with padding, for building test data.
    fn encode(bytes: &[u8]) -> String {
        const ABC: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut out = String::new();
        for group in bytes.chunks(3) {
            let b = [
                group[0],
                *group.get(1).unwrap_or(&0),
                *group.get(2).unwrap_or(&0),
            ];
            let n = (b[0] as u32) << 16 | (b[1] as u32) << 8 | b[2] as u32;
            for i in 0..4 {
                if i <= group.len() {
                    out.push(ABC[(n >> (18 - 6 * i) & 63) as usize] as char);
                } else {
                    out.push('=');
                }
            }
        }
        out
    }

    #[test]
    fn the_test_encoder_matches_rfc_4648() {
        for (plain, encoded) in [
            ("", ""),
            ("f", "Zg=="),
            ("fo", "Zm8="),
            ("foo", "Zm9v"),
            ("foob", "Zm9vYg=="),
            ("fooba", "Zm9vYmE="),
            ("foobar", "Zm9vYmFy"),
        ] {
            assert_eq!(encode(plain.as_bytes()), encoded);
        }
    }

    #[test]
    fn the_allowed_characters_are_printable_ascii_less_what_encoders_escape() {
        for byte in 0u8..=255 {
            let expected = (0x21..=0x7e).contains(&byte) && !b"\"\\/<>&".contains(&byte);
            assert_eq!(allowed(byte), expected, "{byte:#x}");
        }
    }

    #[test]
    fn a_good_file_parses_and_blank_lines_are_skipped() {
        let text = format!("{DECOY}\n\n  \n{OTHER}\r\n");
        assert_eq!(parse(&text).unwrap(), [DECOY, OTHER]);
        // 16 and 256 characters are the limits, both allowed.
        let shortest = "abcdefghij123456";
        let longest: String = "abcdefghij0123456789".repeat(13)[..256].to_string();
        assert_eq!(parse(shortest).unwrap(), [shortest]);
        assert_eq!(parse(&longest).unwrap(), [longest]);
    }

    #[test]
    fn a_bad_line_refuses_the_file_naming_the_line_never_the_string() {
        let cases = [
            ("abcdefghij12345", "line 2", "shorter than 16"),
            (
                &"abcdefghij0123456789".repeat(13)[..257],
                "line 2",
                "longer than 256",
            ),
            ("abcdefghij 123456", "line 2", "not allowed"),
            ("abcdefghij\"123456", "line 2", "not allowed"),
            ("abcdefghij\\123456", "line 2", "not allowed"),
            ("abcdefghij/123456", "line 2", "not allowed"),
            ("abcdefghij<123456", "line 2", "not allowed"),
            ("abcdefghij>123456", "line 2", "not allowed"),
            ("abcdefghij&123456", "line 2", "not allowed"),
            ("abcdefghij\t123456", "line 2", "not allowed"),
            ("abcdefghijé123456", "line 2", "not allowed"),
            (
                "aaaaaaaabbbbbbbbcccccccc",
                "line 2",
                "fewer than 10 distinct",
            ),
        ];
        for (bad, line, why) in cases {
            let text = format!("{DECOY}\n{bad}\n{OTHER}\n");
            let error = parse(&text).unwrap_err();
            assert!(error.contains(line), "{error}");
            assert!(error.contains(why), "{error}");
            assert!(
                !error.contains(bad),
                "the error repeats the string: {error}"
            );
            assert!(!error.contains(DECOY), "{error}");
        }
    }

    #[test]
    fn a_file_with_no_decoys_or_too_many_is_refused() {
        assert!(parse("").unwrap_err().contains("no decoys"));
        assert!(parse("\n \n").unwrap_err().contains("no decoys"));
        let many = |n: usize| {
            (0..n)
                .map(|i| format!("{DECOY}{i:04}"))
                .collect::<Vec<_>>()
                .join("\n")
        };
        assert_eq!(parse(&many(64)).unwrap().len(), 64);
        let error = parse(&many(65)).unwrap_err();
        assert!(
            error.contains("65") && error.contains("at most 64"),
            "{error}"
        );
    }

    #[test]
    fn base64_forms_are_found_at_every_alignment() {
        let forms = base64_forms(DECOY);
        // Three alignments; letters and digits give the same form in both
        // alphabets.
        assert_eq!(forms.len(), 3, "{forms:?}");
        let lengths: Vec<usize> = forms.iter().map(String::len).collect();
        assert!(lengths.iter().all(|n| (26..=27).contains(n)), "{lengths:?}");
        for k in 0..3 {
            let mut file = b"\x00\xff\x10".repeat(11)[..k + 30].to_vec();
            file.extend_from_slice(DECOY.as_bytes());
            file.extend_from_slice(b"\x01\x02\x03\x04");
            let encoded = encode(&file);
            assert!(!encoded.contains(DECOY));
            assert!(
                forms.iter().any(|form| encoded.contains(form.as_str())),
                "alignment {k}: {encoded}"
            );
        }
    }

    #[test]
    fn a_decoy_with_question_mark_or_tilde_has_url_safe_forms_too() {
        // `?` and `~` are the allowed characters whose base64 can use the
        // last two letters of the alphabet, which differ between alphabets.
        let forms = base64_forms("~~~~????~~~~????abcdefghij");
        assert!(forms.len() > 3, "{forms:?}");
        assert!(forms.iter().any(|f| f.contains('+') || f.contains('/')));
        assert!(forms.iter().any(|f| f.contains('-') || f.contains('_')));
    }

    #[test]
    fn a_decoy_with_question_mark_or_tilde_is_found_written_escaped_and_in_base64() {
        // `?` (0x3f) and `~` (0x7e) give base64 characters that differ
        // between the two alphabets. One every four characters puts them at
        // every position in a group of three.
        for (decoy, special) in [
            ("k3?Vq9?Zt7?Lm2?Rx5?Pw", '?'),
            ("k3~Vq9~Zt7~Lm2~Rx5~Pw", '~'),
        ] {
            let decoys = Decoys::new(&parse(decoy).unwrap()).unwrap();

            // As written.
            assert!(
                decoys.found(format!("x {decoy} y").as_bytes()),
                "{special}: as written"
            );

            // Behind a JSON escape: each `?` or `~` written as `?` or
            // `~`. Missed raw, found in the parsed strings.
            let escaped = decoy.replace(special, &format!("\\u{:04x}", special as u32));
            let raw = format!(r#"{{"messages":[{{"content":"{escaped}"}}]}}"#);
            assert!(!decoys.found(raw.as_bytes()), "{special}: found raw: {raw}");
            assert!(
                decoys.found_in_json(&serde_json::from_str(&raw).unwrap()),
                "{special}: behind a JSON escape"
            );

            // In base64 at each alignment, in both alphabets. The bytes in
            // front encode without `+` or `/`, so the characters that differ
            // between the alphabets come from the decoy.
            for k in 0..3 {
                let mut file = b"\x00\xff\x10".repeat(11)[..k + 30].to_vec();
                file.extend_from_slice(decoy.as_bytes());
                file.extend_from_slice(b"\x01\x02\x03\x04");
                let standard = encode(&file);
                let url_safe = standard.replace('+', "-").replace('/', "_");
                assert_ne!(standard, url_safe, "{special}: alignment {k}");
                for (alphabet, text) in [("standard", &standard), ("URL-safe", &url_safe)] {
                    assert!(!text.contains(decoy));
                    assert!(
                        decoys.found(text.as_bytes()),
                        "{special}: alignment {k}, {alphabet} alphabet: {text}"
                    );
                }
                // Standard base64 with `/` written `\/`, as some JSON
                // encoders write it.
                if standard.contains('/') {
                    let body = format!(r#"{{"data":"{}"}}"#, standard.replace('/', "\\/"));
                    assert!(
                        decoys.found_in_json(&serde_json::from_str(&body).unwrap()),
                        "{special}: alignment {k}, `/` escaped"
                    );
                }
            }
        }
    }

    #[test]
    fn a_decoy_is_found_as_written_and_in_base64_and_nowhere_else() {
        let decoys = decoys();
        assert_eq!(decoys.len(), 2);
        assert!(decoys.found(format!("x {DECOY} y").as_bytes()));
        assert!(decoys.found(format!("key={OTHER}").as_bytes()));
        let mut file = b"\x89PNG....".to_vec();
        file.extend_from_slice(OTHER.as_bytes());
        assert!(decoys.found(encode(&file).as_bytes()));
        // Not a near miss: one character short, or one changed.
        assert!(!decoys.found(&DECOY.as_bytes()[1..]));
        assert!(!decoys.found(DECOY.replace('Q', "q").as_bytes()));
        assert!(!decoys.found(b""));
    }

    #[test]
    fn a_decoy_behind_a_json_escape_is_found_in_the_parsed_strings() {
        let decoys = decoys();
        // The first character as a \u escape: valid JSON, missed raw.
        let raw = format!(
            r#"{{"messages":[{{"content":"secret: \u{:04x}{}"}}]}}"#,
            DECOY.as_bytes()[0],
            &DECOY[1..]
        );
        assert!(!decoys.found(raw.as_bytes()));
        let parsed: Value = serde_json::from_str(&raw).unwrap();
        assert!(decoys.found_in_json(&parsed));
        // In a key as well as a value.
        assert!(decoys.found_in_json(&json!({ DECOY: 1 })));
        assert!(!decoys.found_in_json(&json!({"messages": ["nothing here", 3, null]})));

        // In base64 written with `\/`, as some JSON encoders write `/`. A
        // `?` third in each group of three puts a `/` in the decoy's form.
        let slashed = "ab?cd?ef?gh?ij?kl?mn";
        let decoys = Decoys::new(&[slashed.to_string()]).unwrap();
        let mut file = b"abc".to_vec();
        file.extend_from_slice(slashed.as_bytes());
        let encoded = encode(&file);
        assert!(encoded.contains('/'), "{encoded}");
        let escaped = encoded.replace('/', "\\/");
        let body = format!(r#"{{"data":"{escaped}"}}"#);
        assert!(!decoys.found(body.as_bytes()), "found raw: {body}");
        assert!(decoys.found_in_json(&serde_json::from_str(&body).unwrap()));
    }

    #[test]
    fn many_decoys_are_searched_in_groups_and_all_are_found() {
        let list: Vec<String> = (0..64).map(|i| format!("{DECOY}{i:04}")).collect();
        let decoys = Decoys::new(&list).unwrap();
        for decoy in [&list[0], &list[31], &list[63]] {
            assert!(decoys.found(format!("..{decoy}..").as_bytes()));
        }
    }

    #[test]
    fn decoys_are_never_printed() {
        let printed = format!("{:?}", decoys());
        assert!(
            !printed.contains(DECOY) && !printed.contains(OTHER),
            "{printed}"
        );
        assert!(printed.contains("2 held"), "{printed}");
    }
}
