//! The Warden's key (D-77): one Ed25519 key per machine, apart from the
//! operator's, that signs call tokens and verdicts for the commit check
//! (`docs/COMMIT-CHECK.md`, part 2). It lives under the state directory,
//! which a contained agent cannot read (D-28).

use crate::paths::Paths;
use crate::sign::{self, b64url_decode, Identity, ALG};
use crate::util::now_rfc3339;
use ed25519_dalek::{Signature, VerifyingKey};
use serde_json::{json, Value};
use std::fs;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;

/// The Warden's directory under the state directory.
/// The owner segment reserved for the Warden's own calls: an undo's call
/// token names `anl://killhook-warden/undo`, and no run may have this owner
/// (D-207).
pub const UNDO_OWNER: &str = "killhook-warden";

/// The name an undo's call token carries (D-207).
pub const UNDO_NAME: &str = "anl://killhook-warden/undo";

pub fn dir(paths: &Paths) -> PathBuf {
    paths.state.join("warden")
}

/// Loads the Warden's key. The first call on a machine creates it.
pub fn load_or_create(paths: &Paths) -> io::Result<Identity> {
    if let Some(key) = load(paths)? {
        return Ok(key);
    }
    let dir = dir(paths);
    fs::create_dir_all(&dir)?;
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700))?;
    let key = Identity::generate()?;
    let record = json!({
        "kid": key.kid,
        "alg": ALG,
        "seed": key.seed_b64(),
        "public": key.public_b64(),
        "created_at": now_rfc3339(),
    });
    // Several processes may make the key at the same moment: exactly one
    // file is made, and the others use it.
    if sign::create_once(&key_file(paths), record.to_string().as_bytes())? {
        return Ok(key);
    }
    load(paths)?.ok_or_else(|| sign::invalid("the Warden key file is damaged"))
}

fn key_file(paths: &Paths) -> PathBuf {
    dir(paths).join("key")
}

fn load(paths: &Paths) -> io::Result<Option<Identity>> {
    let bytes = match fs::read(key_file(paths)) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let seed: [u8; 32] = serde_json::from_slice::<Value>(&bytes)
        .ok()
        .and_then(|record| record.get("seed")?.as_str().and_then(b64url_decode))
        .and_then(|seed| seed.try_into().ok())
        .ok_or_else(|| sign::invalid("the Warden key file is damaged"))?;
    Ok(Some(Identity::from_seed(seed)))
}

/// The Warden's key if this machine has one, without making it: for those
/// that only verify what it signed (D-236).
pub fn existing(paths: &Paths) -> io::Result<Option<Identity>> {
    load(paths)
}

/// An order the Warden key signed: the watchdog's (D-235, D-236,
/// `docs/WATCHDOG.md` part 8.1). Its JWS names this machine's Warden key
/// and verifies under it, and its payload names that key as its issuer,
/// `{"type": "warden", "id": <kid>}`. Nothing else of it is checked here:
/// a supervisor and `repair` check it next as any order, its `type` first,
/// so a call token or a verdict the same key signed is never taken for one.
pub fn verify_order(paths: &Paths, compact: &str) -> Result<sign::Verified, String> {
    let key = load(paths)
        .ok()
        .flatten()
        .ok_or("this machine has no Warden key")?;
    let header: Value = compact
        .split('.')
        .next()
        .and_then(b64url_decode)
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .ok_or("JWS header is not base64url JSON")?;
    if header.get("kid").and_then(Value::as_str) != Some(key.kid.as_str()) {
        return Err("not signed by this machine's Warden key".to_string());
    }
    let payload = verify(&key.public_b64(), compact)?;
    if payload["issued_by"] != json!({ "type": "warden", "id": key.kid }) {
        return Err("record does not name the Warden key as its issuer".to_string());
    }
    Ok(sign::Verified {
        kid: key.kid.clone(),
        payload,
    })
}

/// The Warden's public key, to register at a receiving system with the
/// check address (§8.7). Holds no secret.
pub fn public_record(paths: &Paths) -> io::Result<Value> {
    Ok(load_or_create(paths)?.public_record())
}

/// Checks a compact JWS against one public key, given as base64url, and
/// returns its payload.
pub fn verify(public_b64: &str, compact: &str) -> Result<Value, String> {
    let public: [u8; 32] = b64url_decode(public_b64)
        .and_then(|bytes| bytes.try_into().ok())
        .ok_or("the public key is not 32 bytes of base64url")?;
    let public = VerifyingKey::from_bytes(&public).map_err(|_| "the public key is not valid")?;
    let parts: Vec<&str> = compact.split('.').collect();
    let [header_b64, payload_b64, signature_b64] = parts[..] else {
        return Err("not a compact JWS".to_string());
    };
    let header: Value = b64url_decode(header_b64)
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .ok_or("JWS header is not base64url JSON")?;
    if header.get("alg").and_then(Value::as_str) != Some(ALG) {
        return Err(format!("JWS algorithm must be {ALG}"));
    }
    let signature: [u8; 64] = b64url_decode(signature_b64)
        .and_then(|bytes| bytes.try_into().ok())
        .ok_or("JWS signature is not 64 bytes of base64url")?;
    public
        .verify_strict(
            format!("{header_b64}.{payload_b64}").as_bytes(),
            &Signature::from_bytes(&signature),
        )
        .map_err(|_| "signature does not verify".to_string())?;
    b64url_decode(payload_b64)
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .ok_or_else(|| "JWS payload is not base64url JSON".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_paths(tag: &str) -> Paths {
        let dir = std::env::temp_dir().join(format!("kh-warden-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let paths = Paths::from_dirs(&dir, &dir.join("sock"));
        paths.ensure().unwrap();
        paths
    }

    #[test]
    fn the_key_is_made_once_kept_private_and_apart_from_the_operators() {
        let paths = temp_paths("once");
        let first = load_or_create(&paths).unwrap();
        let again = load_or_create(&paths).unwrap();
        assert_eq!(first.kid, again.kid);
        let file = dir(&paths).join("key");
        assert_eq!(
            fs::metadata(&file).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(
            fs::metadata(dir(&paths)).unwrap().permissions().mode() & 0o777,
            0o700
        );
        // Not the operator's key, and making it makes no operator key.
        assert!(sign::load_identity(&paths).unwrap().is_none());
        let (operator, _) = sign::load_or_create_identity(&paths).unwrap();
        assert_ne!(operator.kid, first.kid);
        assert_eq!(public_record(&paths).unwrap()["kid"], json!(first.kid));
        fs::remove_dir_all(&paths.state).unwrap();
    }

    #[test]
    fn made_at_once_by_several_it_is_one_key() {
        let paths = temp_paths("race");
        let kids: Vec<String> = std::thread::scope(|scope| {
            let makers: Vec<_> = (0..8)
                .map(|_| scope.spawn(|| load_or_create(&paths).unwrap().kid))
                .collect();
            makers.into_iter().map(|m| m.join().unwrap()).collect()
        });
        assert!(kids.iter().all(|kid| kid == &kids[0]), "{kids:?}");
        fs::remove_dir_all(&paths.state).unwrap();
    }

    #[test]
    fn verify_accepts_only_the_key_it_is_given() {
        let paths = temp_paths("verify");
        let warden = load_or_create(&paths).unwrap();
        let token = json!({ "type": "call", "id": "c-1" });
        let signed = warden.sign(&token);
        assert_eq!(verify(&warden.public_b64(), &signed).unwrap(), token);

        let other = Identity::generate().unwrap();
        assert!(verify(&warden.public_b64(), &other.sign(&token)).is_err());
        assert!(verify(&other.public_b64(), &signed).is_err());

        // A payload changed after signing.
        let parts: Vec<&str> = signed.split('.').collect();
        let changed = sign::b64url_encode(
            json!({ "type": "call", "id": "c-2" })
                .to_string()
                .as_bytes(),
        );
        let tampered = format!("{}.{changed}.{}", parts[0], parts[2]);
        assert!(verify(&warden.public_b64(), &tampered).is_err());
        assert!(verify(&warden.public_b64(), "not a jws").is_err());
        assert!(verify("not a key", &signed).is_err());
        fs::remove_dir_all(&paths.state).unwrap();
    }

    // ---- Shared test vectors for the commit check ----
    //
    // `tests/vectors/commit-check/` holds the records both the check service
    // and `kh-receiver` are tested against: a Warden test key pair, a
    // `pending` and a `final` call token, a check, a verdict of each kind and
    // an outcome. They come from a fixed seed and fixed times, so they are
    // the same each time they are made. Regenerate with
    // `cargo test -p killhookd --lib -- --ignored write_commit_check_vectors`.

    use sha2::{Digest, Sha256};

    fn vectors_dir() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/vectors/commit-check")
    }

    fn b64_sha256(bytes: &[u8]) -> String {
        sign::b64url_encode(&Sha256::digest(bytes))
    }

    /// Every vector file, by name, with its contents.
    fn commit_check_vectors() -> Vec<(&'static str, String)> {
        let seed: [u8; 32] =
            Sha256::digest(b"VioletFish commit-check test vectors: a test key, never a real one")
                .into();
        let key = Identity::from_seed(seed);
        let name = "anl://tester/agent/r-1";
        let pretty = |value: &Value| format!("{}\n", serde_json::to_string_pretty(value).unwrap());

        let mut files = vec![(
            "warden-test-key.json",
            pretty(&json!({
                "comment": "A Warden key for tests only. Never registered anywhere real.",
                "kid": key.kid, "alg": ALG, "seed": key.seed_b64(), "public": key.public_b64(),
            })),
        )];
        // D-73: method, a line feed, the request target, a line feed, the
        // body; SHA-256, base64url without padding.
        let action = |body: &str| json!({ "method": "POST", "target": "/append", "body": body });
        let digest = |action: &Value| {
            b64_sha256(
                format!(
                    "{}\n{}\n{}",
                    action["method"].as_str().unwrap(),
                    action["target"].as_str().unwrap(),
                    action["body"].as_str().unwrap()
                )
                .as_bytes(),
            )
        };
        let mut tokens = Vec::new();
        for (file, class, id, body) in [
            (
                "call-token-pending.json",
                "pending",
                "c-vector-pending",
                "a pending line\n",
            ),
            (
                "call-token-final.json",
                "final",
                "c-vector-final",
                "a final line\n",
            ),
        ] {
            let action = action(body);
            let payload = json!({
                "type": "call", "v": "0.1", "id": id, "name": name,
                "digest": digest(&action), "class": class,
                "expires_at": "2026-12-19T12:00:30.000Z",
            });
            let jws = key.sign(&payload);
            tokens.push(jws.clone());
            files.push((
                file,
                pretty(&json!({ "action": action, "payload": payload, "jws": jws })),
            ));
        }
        let check = json!({ "type": "check", "v": "0.1", "call": tokens[0], "step": 1 });
        let check_body = check.to_string();
        files.push((
            "check.json",
            pretty(&json!({ "record": check, "body": check_body })),
        ));
        for (file, verdict, reason) in [
            ("verdict-go.json", 0, None),
            ("verdict-wait.json", 1, None),
            ("verdict-abort-20.json", 2, Some(20)),
        ] {
            let mut payload = json!({
                "type": "verdict", "v": "0.1", "call_id": "c-vector-pending", "step": 1,
                "verdict": verdict,
                "ext": { "dev.violetfish.check-binding": {
                    "check_sha256": b64_sha256(check_body.as_bytes()),
                    "issued_at": "2026-12-19T12:00:00.100Z",
                } },
            });
            if let Some(reason) = reason {
                payload["reason"] = json!(reason);
            }
            files.push((
                file,
                pretty(&json!({ "payload": payload, "jws": key.sign(&payload) })),
            ));
        }
        let outcome = json!({
            "type": "outcome", "v": "0.1", "call": tokens[0], "outcome": 0,
            "at": "2026-12-19T12:00:03.200Z",
        });
        files.push((
            "outcome.json",
            pretty(&json!({ "record": outcome, "body": outcome.to_string() })),
        ));
        files
    }

    #[test]
    #[ignore = "writes the vector files; run by hand to regenerate them"]
    fn write_commit_check_vectors() {
        fs::create_dir_all(vectors_dir()).unwrap();
        for (file, text) in commit_check_vectors() {
            fs::write(vectors_dir().join(file), text).unwrap();
        }
    }

    #[test]
    fn the_commit_check_vectors_are_the_ones_the_code_makes() {
        for (file, text) in commit_check_vectors() {
            let on_disk = fs::read_to_string(vectors_dir().join(file))
                .unwrap_or_else(|e| panic!("{file}: {e}"));
            assert_eq!(on_disk, text, "{file} differs from what the code makes");
        }
    }
}
