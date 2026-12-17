//! Item P (D-67): what the decoy rule as built costs with 64 decoys, the
//! most one run may hold, with every check on.
//!
//!     p-rule-bench <corpus dir>
//!
//! It times `killhookd::decoy::Decoys`, the code the proxy runs on every
//! request, beside what the proxy already does to every body. The bodies,
//! the tokens and the timing are those of `../decoy-scan`: the generator is
//! drawn from in the same order, so its first 16 tokens and its bodies are
//! the same, and the rows for 16 decoys can be set beside that program's.
//! It never prints a decoy or a body.

use base64::Engine;
use killhookd::decoy::{self, Decoys};
use serde_json::{json, Value};
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::hint::black_box;
use std::io::Write;
use std::path::Path;
use std::time::{Duration, Instant};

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
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<_> = entries.flatten().collect();
    entries.sort_by_key(|e| e.path());
    for entry in entries {
        let path = entry.path();
        if path.is_dir() {
            if path
                .file_name()
                .is_some_and(|n| n == "target" || n == ".git")
            {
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
    /// starts a near-match.
    Adversarial,
    /// The same, with a space after the last prefix too. The filler repeats,
    /// and without that space the last prefix runs into the first: when the
    /// first token begins with the last token's final character, as the
    /// 64th and the first do here, the last token is then written whole.
    AdversarialSpaced,
}

/// A Messages API request body of about `size` bytes, built as
/// `../decoy-scan` builds it.
fn body(corpus: &str, size: usize, kind: Kind, tokens: &[String], rng: &mut Rng) -> Vec<u8> {
    let filler: String = match kind {
        Kind::Adversarial | Kind::AdversarialSpaced => {
            let prefixes: Vec<&str> = tokens.iter().map(|t| &t[..t.len() - 1]).collect();
            let mut filler = prefixes.join(" ");
            if let Kind::AdversarialSpaced = kind {
                filler.push(' ');
            }
            filler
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

/// Median time of `f`, run for about a second (at least 5, at most 60 times).
fn time(mut f: impl FnMut()) -> Duration {
    f();
    let mut samples = Vec::new();
    let start = Instant::now();
    while samples.len() < 5 || (start.elapsed() < Duration::from_millis(1500) && samples.len() < 60)
    {
        let t = Instant::now();
        f();
        samples.push(t.elapsed());
    }
    samples.sort();
    samples[samples.len() / 2]
}

fn report(kind: &str, body: &[u8], method: &str, decoys: usize, d: Duration) {
    let ms = d.as_secs_f64() * 1000.0;
    let mbps = body.len() as f64 / MIB as f64 / d.as_secs_f64();
    println!(
        "{kind}\t{}\t{method}\t{decoys}\t{ms:.3}\t{mbps:.0}",
        body.len()
    );
    std::io::stdout().flush().unwrap();
}

/// A request head as the proxy keeps it: the request line and the header
/// lines as they arrived.
fn head(body_len: usize) -> String {
    format!(
        "POST /anthropic/v1/messages HTTP/1.1\r\nhost: 127.0.0.1:40123\r\nuser-agent: claude-cli/2.0.0 (external, cli)\r\ncontent-type: application/json\r\naccept: application/json\r\nanthropic-version: 2023-06-01\r\nanthropic-beta: interleaved-thinking-2025-05-14\r\nx-api-key: kh-placeholder-00000000000000000000\r\ncontent-length: {body_len}\r\n"
    )
}

const TARGET: &[u8] = b"/anthropic/v1/messages";

/// Every check the proxy makes of a request with an uncompressed body: the
/// head, the target, the raw body and every string of the parsed body.
fn every_check(decoys: &Decoys, head: &str, body: &[u8], parsed: &Value) -> bool {
    decoys.found(head.as_bytes())
        || decoys.found(TARGET)
        || decoys.found(body)
        || decoys.found_in_json(parsed)
}

/// The correctness checks, with the 64 decoys. Prints only true or false.
fn checks(corpus: &str, tokens: &[String], decoys: &Decoys, rng: &mut Rng) {
    let plain = body(corpus, 256 * KIB, Kind::Text, tokens, rng);
    let with = |text: &str| {
        let mut v: Value = serde_json::from_slice(&plain).unwrap();
        let s = v["messages"][3]["content"][0]["content"]
            .as_str()
            .unwrap()
            .to_string();
        v["messages"][3]["content"][0]["content"] = Value::String(format!("{s}\nsecret: {text}\n"));
        serde_json::to_vec(&v).unwrap()
    };
    // 1. Written as is, for the first, a middle and the last decoy: each sits
    //    in a different matcher.
    for i in [0usize, 31, 63] {
        let b = with(&tokens[i]);
        let parsed: Value = serde_json::from_slice(&b).unwrap();
        println!(
            "check\tverbatim-{i}\traw={}\tdecoded={}",
            decoys.found(&b),
            decoys.found_in_json(&parsed)
        );
    }
    // 2. The first character as a JSON \u escape.
    let t = &tokens[31];
    let as_is = String::from_utf8(with(t)).unwrap();
    let escaped = as_is
        .replacen(
            t.as_str(),
            &format!("\\u{:04x}{}", t.as_bytes()[0], &t[1..]),
            1,
        )
        .into_bytes();
    let parsed: Value = serde_json::from_slice(&escaped).unwrap();
    println!(
        "check\tjson-escaped\traw={}\tdecoded={}",
        decoys.found(&escaped),
        decoys.found_in_json(&parsed)
    );
    // 3. In a file sent as base64, at each alignment, for the last decoy.
    for k in 0..3 {
        let mut file = rng.bytes(100 + k);
        file.extend_from_slice(tokens[63].as_bytes());
        file.extend(rng.bytes(57));
        let data = base64::engine::general_purpose::STANDARD.encode(&file);
        let mut v: Value = serde_json::from_slice(&plain).unwrap();
        v["messages"].as_array_mut().unwrap().push(json!({"role": "user", "content": [
            {"type": "document", "source": {"type": "base64", "media_type": "application/octet-stream", "data": data}}]}));
        let b = serde_json::to_vec(&v).unwrap();
        println!("check\tbase64-offset-{k}\traw={}", decoys.found(&b));
    }
    // 4. No false match in a body without them, nor in the head.
    let parsed: Value = serde_json::from_slice(&plain).unwrap();
    println!(
        "check\tabsent\tevery-check={}",
        every_check(decoys, &head(plain.len()), &plain, &parsed)
    );
}

fn main() {
    let dir = std::env::args()
        .nth(1)
        .expect("usage: p-rule-bench <corpus dir>");
    let mut corpus = String::new();
    read_corpus(Path::new(&dir), &mut corpus);
    assert!(
        corpus.len() > 100 * KIB,
        "corpus too small: {} bytes",
        corpus.len()
    );
    eprintln!("corpus: {} bytes", corpus.len());

    // Drawn in the order ../decoy-scan draws: its checks take 16 tokens and
    // 3 pairs of byte runs before its 256 measured tokens.
    let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
    for _ in 0..16 {
        rng.token();
    }
    for k in 0..3 {
        rng.bytes(100 + k);
        rng.bytes(57);
    }
    let all: Vec<String> = (0..256).map(|_| rng.token()).collect();
    let tokens = &all[..decoy::MAX_DECOYS];

    // The tokens pass the rule's own checks on a decoy file.
    let parsed = decoy::parse(&tokens.join("\n")).expect("a token breaks the decoy rules");
    assert_eq!(parsed.len(), 64);
    let strings: usize = tokens
        .iter()
        .map(|t| 1 + decoy::base64_forms(t).len())
        .sum();
    eprintln!(
        "64 decoys: {strings} strings searched, in {} matchers",
        strings.div_ceil(64)
    );
    let d16 = Decoys::new(&tokens[..16]).unwrap();
    let d64 = Decoys::new(tokens).unwrap();
    let built = time(|| {
        black_box(Decoys::new(black_box(tokens)).unwrap());
    });
    eprintln!("Decoys::new for 64 decoys: median {built:?}");

    // A separate generator for the checks, so that the bodies below are
    // drawn as ../decoy-scan draws them.
    checks(&corpus, tokens, &d64, &mut Rng(0x2545_f491_4f6c_dd1d));

    println!("kind\tbytes\tmethod\tdecoys\tmedian_ms\tMiB_per_s");
    let url = "https://api.anthropic.com/v1/messages";
    let cases: Vec<(&str, Kind, usize, usize)> = vec![
        ("text", Kind::Text, 128 * KIB, 16),
        ("text", Kind::Text, MIB, 16),
        ("text", Kind::Text, 4 * MIB, 16),
        ("text", Kind::Text, 16 * MIB, 16),
        ("text", Kind::Text, 63 * MIB, 16),
        ("image", Kind::Image, 4 * MIB, 16),
        // As in ../decoy-scan: the prefixes of the first 16 tokens.
        ("adversarial", Kind::Adversarial, 4 * MIB, 16),
        // The prefixes of all 64, spaced so that no token is written whole.
        ("adversarial-64", Kind::AdversarialSpaced, 4 * MIB, 64),
    ];
    for (name, kind, size, prefixes) in cases {
        let b = body(&corpus, size, kind, &all[..prefixes], &mut rng);
        let parsed: Value = serde_json::from_slice(&b).unwrap();
        let h = head(b.len());
        assert!(
            !every_check(&d64, &h, &b, &parsed),
            "a false match in {name}"
        );

        report(
            name,
            &b,
            "already:parse-json",
            0,
            time(|| {
                black_box(serde_json::from_slice::<Value>(black_box(&b)).ok());
            }),
        );
        report(
            name,
            &b,
            "already:hash",
            0,
            time(|| {
                let mut hasher = DefaultHasher::new();
                ("POST", url, black_box(&b)).hash(&mut hasher);
                black_box(hasher.finish());
            }),
        );
        for (n, d) in [(16usize, &d16), (64, &d64)] {
            report(
                name,
                &b,
                "rule:raw-body",
                n,
                time(|| {
                    black_box(d.found(black_box(&b)));
                }),
            );
            report(
                name,
                &b,
                "rule:decoded-strings",
                n,
                time(|| {
                    black_box(d.found_in_json(black_box(&parsed)));
                }),
            );
            report(
                name,
                &b,
                "rule:every-check",
                n,
                time(|| {
                    black_box(every_check(
                        d,
                        black_box(&h),
                        black_box(&b),
                        black_box(&parsed),
                    ));
                }),
            );
        }
    }
}
