//! Item P: what it costs to scan a model request body for decoy strings,
//! beside what the proxy already does to every request body.
//!
//!     p-scan-bench <corpus dir>
//!
//! The corpus is any folder of text (the repository's own sources were
//! used); it fills the bodies with realistic tool output. Prints one line of
//! tab-separated figures per measurement, after the correctness checks.

use aho_corasick::AhoCorasick;
use base64::Engine;
use serde_json::{json, Value};
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::hint::black_box;
use std::io::{Read, Write};
use std::path::Path;
use std::time::{Duration, Instant};

/// Printable ASCII without space and without `" \ / < > &`, which encoders
/// escape: the restriction the reference implementation uses.
const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_.:=+";
const TOKEN_LEN: usize = 24;
const KIB: usize = 1024;
const MIB: usize = 1024 * 1024;

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn token(&mut self) -> String {
        (0..TOKEN_LEN)
            .map(|_| ALPHABET[(self.next() % ALPHABET.len() as u64) as usize] as char)
            .collect()
    }
    fn bytes(&mut self, n: usize) -> Vec<u8> {
        (0..n).map(|_| self.next() as u8).collect()
    }
}

fn read_corpus(dir: &Path, out: &mut String) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    let mut entries: Vec<_> = entries.flatten().collect();
    entries.sort_by_key(|e| e.path());
    for entry in entries {
        let path = entry.path();
        if path.is_dir() {
            if path.file_name().is_some_and(|n| n == "target" || n == ".git") {
                continue;
            }
            read_corpus(&path, out);
        } else if path
            .extension()
            .is_some_and(|e| e == "rs" || e == "md" || e == "sh" || e == "toml")
        {
            if let Ok(text) = std::fs::read_to_string(&path) {
                out.push_str(&text);
            }
        }
    }
}

#[derive(Clone, Copy)]
enum Kind {
    /// Tool output: text from the corpus, in many tool_result blocks.
    Text,
    /// Mostly one base64 image block, the rest text.
    Image,
    /// Text made of the tokens' prefixes, so that nearly every position
    /// starts a near-match: the slow case for a matcher's prefilter.
    Adversarial,
}

fn kind_name(kind: Kind) -> &'static str {
    match kind {
        Kind::Text => "text",
        Kind::Image => "image",
        Kind::Adversarial => "adversarial",
    }
}

/// A Messages API request body of about `size` bytes.
fn body(corpus: &str, size: usize, kind: Kind, tokens: &[String], rng: &mut Rng) -> Vec<u8> {
    let filler: String = match kind {
        Kind::Adversarial => {
            let prefixes: Vec<&str> = tokens.iter().map(|t| &t[..t.len() - 1]).collect();
            prefixes.join(" ")
        }
        _ => corpus.to_string(),
    };
    let mut messages = Vec::new();
    let mut used = 0usize;
    let mut at = 0usize;
    let text_target = match kind {
        Kind::Image => size / 20,
        _ => size,
    };
    let mut turn = 0;
    while used < text_target {
        let want = (8 * KIB).min(text_target - used).max(1);
        let mut chunk = String::new();
        while chunk.len() < want {
            let mut end = filler.len().min(at + (want - chunk.len()));
            // Never cut a character: move forward to the next boundary, so
            // each pass takes at least one character.
            while !filler.is_char_boundary(end) {
                end += 1;
            }
            chunk.push_str(&filler[at..end]);
            at = if end >= filler.len() { 0 } else { end };
        }
        used += chunk.len();
        turn += 1;
        messages.push(json!({"role": "assistant", "content": [
            {"type": "tool_use", "id": format!("toolu_{turn}"), "name": "Read", "input": {"file_path": format!("/work/src/file{turn}.rs")}}
        ]}));
        messages.push(json!({"role": "user", "content": [
            {"type": "tool_result", "tool_use_id": format!("toolu_{turn}"), "content": chunk}
        ]}));
    }
    if let Kind::Image = kind {
        let raw = rng.bytes((size - used) * 3 / 4);
        let data = base64::engine::general_purpose::STANDARD.encode(raw);
        messages.push(json!({"role": "user", "content": [
            {"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": data}}
        ]}));
    }
    let request = json!({
        "model": "claude-test-1",
        "max_tokens": 8192,
        "stream": true,
        "system": "You are a coding agent.",
        "messages": messages,
    });
    serde_json::to_vec(&request).unwrap()
}

/// The base64 forms of `token` at each of the three alignments, standard
/// and URL-safe alphabets: only the characters that the token alone decides.
fn base64_forms(token: &str) -> Vec<String> {
    let mut forms = Vec::new();
    for engine in [
        &base64::engine::general_purpose::STANDARD_NO_PAD,
        &base64::engine::general_purpose::URL_SAFE_NO_PAD,
    ] {
        for k in 0..3usize {
            let mut bytes = vec![0u8; k];
            bytes.extend_from_slice(token.as_bytes());
            let encoded = engine.encode(&bytes);
            let first = (8 * k).div_ceil(6);
            let last = (8 * (k + token.len())) / 6;
            let form = encoded[first..last].to_string();
            if !forms.contains(&form) {
                forms.push(form);
            }
        }
    }
    forms
}

/// Leftmost-first semantics: enough for "is any token present", and it
/// lets the library use its vectorised search for small sets of strings,
/// which it does not with the default (standard) semantics.
fn matcher(patterns: &[String]) -> AhoCorasick {
    AhoCorasick::builder()
        .match_kind(aho_corasick::MatchKind::LeftmostFirst)
        .build(patterns)
        .unwrap()
}

fn matcher_standard(patterns: &[String]) -> AhoCorasick {
    AhoCorasick::new(patterns).unwrap()
}

/// Every string in a parsed body, scanned after JSON unescaping.
fn decoded_match(value: &Value, ac: &AhoCorasick) -> bool {
    match value {
        Value::String(s) => ac.is_match(s.as_bytes()),
        Value::Array(items) => items.iter().any(|v| decoded_match(v, ac)),
        Value::Object(map) => map.iter().any(|(k, v)| ac.is_match(k.as_bytes()) || decoded_match(v, ac)),
        _ => false,
    }
}

/// Median time of `f`, run for about a second (at least 5, at most 60 times).
fn time(mut f: impl FnMut()) -> Duration {
    f();
    let mut samples = Vec::new();
    let start = Instant::now();
    while samples.len() < 5 || (start.elapsed() < Duration::from_millis(1500) && samples.len() < 60) {
        let t = Instant::now();
        f();
        samples.push(t.elapsed());
    }
    samples.sort();
    samples[samples.len() / 2]
}

fn report(kind: Kind, body: &[u8], method: &str, tokens: usize, d: Duration) {
    let ms = d.as_secs_f64() * 1000.0;
    let mbps = body.len() as f64 / MIB as f64 / d.as_secs_f64();
    println!(
        "{}\t{}\t{}\t{}\t{:.3}\t{:.0}",
        kind_name(kind),
        body.len(),
        method,
        tokens,
        ms,
        mbps
    );
    std::io::stdout().flush().unwrap();
}

fn checks(corpus: &str, rng: &mut Rng) {
    let tokens: Vec<String> = (0..16).map(|_| rng.token()).collect();
    let raw = matcher(&tokens);
    let mut with_b64 = tokens.clone();
    for t in &tokens {
        with_b64.extend(base64_forms(t));
    }
    let b64 = matcher(&with_b64);
    let plain = body(corpus, 256 * KIB, Kind::Text, &tokens, rng);
    let t = &tokens[7];

    // 1. Written as is, inside a tool result: found in the raw body.
    let mut v: Value = serde_json::from_slice(&plain).unwrap();
    let s = v["messages"][3]["content"][0]["content"].as_str().unwrap().to_string();
    v["messages"][3]["content"][0]["content"] = Value::String(format!("{s}\nsecret: {t}\n"));
    let as_is = serde_json::to_vec(&v).unwrap();
    println!("check\tverbatim\traw={}\tdecoded={}", raw.is_match(&as_is), decoded_match(&serde_json::from_slice(&as_is).unwrap(), &raw));

    // 2. The same body, with the token's first character written as a JSON
    //    \u escape, which is valid JSON but no common encoder's output.
    let escaped_token = format!("\\u{:04x}{}", t.as_bytes()[0], &t[1..]);
    let text = String::from_utf8(as_is.clone()).unwrap().replacen(t.as_str(), &escaped_token, 1);
    let escaped = text.into_bytes();
    println!("check\tjson-escaped\traw={}\tdecoded={}", raw.is_match(&escaped), decoded_match(&serde_json::from_slice(&escaped).unwrap(), &raw));

    // 3. A file holding the token, sent as base64 (as a document or image
    //    block would be), at each alignment.
    for k in 0..3 {
        let mut file = rng.bytes(100 + k);
        file.extend_from_slice(t.as_bytes());
        file.extend(rng.bytes(57));
        let data = base64::engine::general_purpose::STANDARD.encode(&file);
        let mut v: Value = serde_json::from_slice(&plain).unwrap();
        v["messages"].as_array_mut().unwrap().push(json!({"role": "user", "content": [
            {"type": "document", "source": {"type": "base64", "media_type": "application/octet-stream", "data": data}}]}));
        let b = serde_json::to_vec(&v).unwrap();
        println!("check\tbase64-offset-{k}\traw={}\traw+base64-forms={}", raw.is_match(&b), b64.is_match(&b));
    }

    // 4. The body gzip-compressed, as a client could send it with
    //    content-encoding: gzip.
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    gz.write_all(&as_is).unwrap();
    let gz = gz.finish().unwrap();
    let mut back = Vec::new();
    flate2::read::GzDecoder::new(&gz[..]).read_to_end(&mut back).unwrap();
    println!("check\tgzip-body\traw={}\tafter-decompressing={}", raw.is_match(&gz), raw.is_match(&back));

    // 5. No false match in a body without the tokens.
    println!("check\tabsent\traw={}\traw+base64-forms={}", raw.is_match(&plain), b64.is_match(&plain));
}

fn main() {
    let dir = std::env::args().nth(1).expect("usage: p-scan-bench <corpus dir>");
    let mut corpus = String::new();
    read_corpus(Path::new(&dir), &mut corpus);
    assert!(corpus.len() > 100 * KIB, "corpus too small: {} bytes", corpus.len());
    eprintln!("corpus: {} bytes", corpus.len());
    let mut rng = Rng(0x9e37_79b9_7f4a_7c15);

    checks(&corpus, &mut rng);

    let all_tokens: Vec<String> = (0..256).map(|_| rng.token()).collect();
    println!("kind\tbytes\tmethod\ttokens\tmedian_ms\tMiB_per_s");
    let url = "https://api.anthropic.com/v1/messages";
    let cases: Vec<(Kind, usize)> = vec![
        (Kind::Text, 128 * KIB),
        (Kind::Text, MIB),
        (Kind::Text, 4 * MIB),
        (Kind::Text, 16 * MIB),
        (Kind::Text, 63 * MIB),
        (Kind::Image, 4 * MIB),
        (Kind::Adversarial, 4 * MIB),
    ];
    for (kind, size) in cases {
        let b = body(&corpus, size, kind, &all_tokens[..16], &mut rng);

        // What the proxy already does with every request body.
        report(kind, &b, "already:parse-json", 0, time(|| {
            black_box(serde_json::from_slice::<Value>(black_box(&b)).ok());
        }));
        report(kind, &b, "already:hash", 0, time(|| {
            let mut h = DefaultHasher::new();
            ("POST", url, black_box(&b)).hash(&mut h);
            black_box(h.finish());
        }));

        // Scanning the raw body for N tokens.
        for n in [1usize, 16, 256] {
            let ac = matcher(&all_tokens[..n]);
            report(kind, &b, "scan:raw", n, time(|| {
                black_box(ac.is_match(black_box(&b)));
            }));
        }
        // Many tokens: a full DFA, and the tokens in groups of 64, each group
        // small enough for the vectorised search.
        let dfa = AhoCorasick::builder()
            .match_kind(aho_corasick::MatchKind::LeftmostFirst)
            .kind(Some(aho_corasick::AhoCorasickKind::DFA))
            .build(&all_tokens)
            .unwrap();
        report(kind, &b, "scan:raw-dfa", 256, time(|| {
            black_box(dfa.is_match(black_box(&b)));
        }));
        let groups: Vec<AhoCorasick> = all_tokens.chunks(64).map(matcher).collect();
        report(kind, &b, "scan:raw-groups-of-64", 256, time(|| {
            black_box(groups.iter().any(|g| g.is_match(black_box(&b))));
        }));
        // The default (standard) semantics, for comparison.
        for n in [16usize, 256] {
            let ac = matcher_standard(&all_tokens[..n]);
            report(kind, &b, "scan:raw-standard", n, time(|| {
                black_box(ac.is_match(black_box(&b)));
            }));
        }
        // N separate single-string searches, for comparison.
        let finders: Vec<_> = all_tokens[..16].iter().map(|t| memchr::memmem::Finder::new(t.as_bytes()).into_owned()).collect();
        report(kind, &b, "scan:memmem-each", 16, time(|| {
            black_box(finders.iter().any(|f| f.find(black_box(&b)).is_some()));
        }));
        // The raw body, also for the tokens' base64 forms.
        let mut with_b64: Vec<String> = all_tokens[..16].to_vec();
        for t in &all_tokens[..16] {
            with_b64.extend(base64_forms(t));
        }
        let ac = matcher(&with_b64);
        report(kind, &b, &format!("scan:raw+base64-forms({})", with_b64.len()), 16, time(|| {
            black_box(ac.is_match(black_box(&b)));
        }));
        // Every decoded string, on the body the proxy has already parsed.
        let parsed: Value = serde_json::from_slice(&b).unwrap();
        let ac = matcher(&all_tokens[..16]);
        report(kind, &b, "scan:decoded-strings", 16, time(|| {
            black_box(decoded_match(black_box(&parsed), &ac));
        }));
        // Decompressing, if the body came gzip-compressed.
        if let Kind::Text = kind {
            let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
            gz.write_all(&b).unwrap();
            let gz = gz.finish().unwrap();
            report(kind, &b, &format!("gunzip(from {} bytes)", gz.len()), 0, time(|| {
                let mut out = Vec::with_capacity(b.len());
                flate2::read::GzDecoder::new(black_box(&gz[..])).read_to_end(&mut out).unwrap();
                black_box(out);
            }));
        }
    }
    let ac = matcher(&all_tokens);
    eprintln!("automaton for 256 tokens: {} bytes", ac.memory_usage());
    let start = Instant::now();
    let ac = black_box(matcher(&all_tokens));
    eprintln!("built in {:?} ({} bytes)", start.elapsed(), ac.memory_usage());
}
