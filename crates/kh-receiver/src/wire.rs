//! The records on the wire: call tokens and verdicts, which the Warden
//! signs, and checks and outcomes, which this receiver writes. Shapes are
//! those of the upstream schema (`callToken`, `verdict`, `check`,
//! `outcome`); the digest is D-73's and the binding D-74's.

use ed25519_dalek::{Signature, VerifyingKey};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};

use crate::{b64, time, PROTOCOL_VERSION};

/// The HTTP header field that carries the call token (draft Section 8.4).
pub const CALL_TOKEN_HEADER: &str = "killhook-call-token";

/// The one `ext` member VioletFish puts on a verdict (D-74).
pub const BINDING_EXT: &str = "dev.violetfish.check-binding";

/// Outcomes this receiver reports (draft Section 8.6, Table 13).
pub mod outcome {
    pub const COMMITTED: u8 = 0;
    pub const ABORTED: u8 = 1;
    /// An undo's own outcome: the effect it undoes was removed (D-208).
    pub const UNDONE: u8 = 3;
    /// An undo's own outcome: it tried, and the effect remains (D-208).
    pub const UNDO_FAILED: u8 = 4;
    pub const INDETERMINATE: u8 = 5;
}

/// SHA-256 of `bytes`, base64url without padding.
pub fn sha256_b64(bytes: &[u8]) -> String {
    b64::encode(&Sha256::digest(bytes))
}

/// The digest of an action (D-73): SHA-256 over the method, a line feed,
/// the request target as received, a line feed, then the body.
pub fn action_digest(method: &str, target: &str, body: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(method.as_bytes());
    hasher.update(b"\n");
    hasher.update(target.as_bytes());
    hasher.update(b"\n");
    hasher.update(body);
    b64::encode(&hasher.finalize())
}

/// The Warden's public key, registered at start (draft Section 8.7).
#[derive(Debug, Clone)]
pub struct WardenKey {
    key: VerifyingKey,
}

impl WardenKey {
    /// A key from its 32 bytes in base64url.
    pub fn from_public_b64(text: &str) -> Result<WardenKey, String> {
        let bytes: [u8; 32] = b64::decode(text)?
            .try_into()
            .map_err(|_| "the Warden's public key is not 32 bytes".to_string())?;
        let key = VerifyingKey::from_bytes(&bytes)
            .map_err(|_| "the Warden's public key is not a valid Ed25519 key".to_string())?;
        Ok(WardenKey { key })
    }

    /// A key from the JSON `vf keys show --warden` prints: `public`, and
    /// `alg`, which must be `Ed25519` when present. Other members are not
    /// read.
    pub fn from_record(json: &str) -> Result<WardenKey, String> {
        let record: Value =
            serde_json::from_str(json).map_err(|e| format!("the key file is not JSON: {e}"))?;
        if let Some(alg) = record.get("alg") {
            if alg != "Ed25519" {
                return Err(format!("the key's alg is {alg}, not \"Ed25519\""));
            }
        }
        let public = record
            .get("public")
            .and_then(Value::as_str)
            .ok_or("the key file has no \"public\" member")?;
        WardenKey::from_public_b64(public)
    }
}

/// Verifies a compact JWS under `key` and returns its payload, which must
/// be a JSON object. The header's `alg` must be `Ed25519`; `EdDSA` and
/// unsecured JWS are refused (draft Section 5).
pub fn verify_jws(compact: &str, key: &WardenKey) -> Result<Map<String, Value>, String> {
    let parts: Vec<&str> = compact.split('.').collect();
    let [header, payload, signature] = parts[..] else {
        return Err("not a compact JWS".into());
    };
    let header: Value = serde_json::from_slice(&b64::decode(header)?)
        .map_err(|_| "the JWS header is not JSON".to_string())?;
    if header.get("alg").and_then(Value::as_str) != Some("Ed25519") {
        return Err("the JWS alg is not \"Ed25519\"".into());
    }
    let signature: [u8; 64] = b64::decode(signature)?
        .try_into()
        .map_err(|_| "the JWS signature is not 64 bytes".to_string())?;
    let input = &compact[..compact.len() - parts[2].len() - 1];
    key.key
        .verify_strict(input.as_bytes(), &Signature::from_bytes(&signature))
        .map_err(|_| "the JWS signature does not verify under the Warden's key".to_string())?;
    match serde_json::from_slice(&b64::decode(payload)?) {
        Ok(Value::Object(members)) => Ok(members),
        _ => Err("the JWS payload is not a JSON object".into()),
    }
}

/// Checks the members every record shares (draft Section 5): `type`, `v`,
/// no member outside `allowed`, and an `ext` of the schema's form.
fn check_record(record: &Map<String, Value>, kind: &str, allowed: &[&str]) -> Result<(), String> {
    if record.get("type").and_then(Value::as_str) != Some(kind) {
        return Err(format!("not a {kind:?} record"));
    }
    if record.get("v").and_then(Value::as_str) != Some(PROTOCOL_VERSION) {
        return Err(format!(
            "the {kind} has a version other than {PROTOCOL_VERSION:?}"
        ));
    }
    for member in record.keys() {
        if member != "ext" && !allowed.contains(&member.as_str()) {
            return Err(format!(
                "the {kind} has a member the draft does not define: {member:?}"
            ));
        }
    }
    if let Some(ext) = record.get("ext") {
        let ext = ext.as_object().ok_or("ext is not an object")?;
        if let Some(name) = ext.keys().find(|n| !is_ext_name(n)) {
            return Err(format!("ext member {name:?} is not a reversed domain name"));
        }
    }
    Ok(())
}

/// The schema's pattern for `ext` names: `^[a-z0-9-]+(\.[a-z0-9-]+)+$`.
fn is_ext_name(name: &str) -> bool {
    let labels: Vec<&str> = name.split('.').collect();
    labels.len() >= 2
        && labels.iter().all(|label| {
            !label.is_empty()
                && label
                    .bytes()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
        })
}

/// The schema's `id`: a string of 1 to 128 characters.
fn id_member<'a>(record: &'a Map<String, Value>, member: &str) -> Result<&'a str, String> {
    match record.get(member).and_then(Value::as_str) {
        Some(id) if !id.is_empty() && id.chars().count() <= 128 => Ok(id),
        _ => Err(format!(
            "{member} is not an identifier of 1 to 128 characters"
        )),
    }
}

/// The schema's `anlName`: `^anl://[a-z0-9][a-z0-9._-]*(/[a-z0-9][a-z0-9._-]*)+$`.
fn is_anl_name(name: &str) -> bool {
    let Some(rest) = name.strip_prefix("anl://") else {
        return false;
    };
    let segments: Vec<&str> = rest.split('/').collect();
    segments.len() >= 2
        && segments.iter().all(|segment| {
            let mut chars = segment.bytes();
            matches!(chars.next(), Some(c) if c.is_ascii_lowercase() || c.is_ascii_digit())
                && chars.all(|c| {
                    c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'.' | b'_' | b'-')
                })
        })
}

/// An action class (draft Section 8.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Class {
    Pending,
    Leased,
    Compensable,
    Final,
}

/// A call token that verified, with the members this receiver uses.
#[derive(Debug, Clone)]
pub struct CallToken {
    /// The compact JWS as received: sent back in checks and the outcome.
    pub jws: String,
    pub id: String,
    pub name: String,
    pub digest: String,
    pub class: Class,
    pub expires_at: String,
}

/// Verifies a call token and checks its members against the schema's
/// `callToken`: every required member, no member the draft does not define,
/// `v` "0.1".
pub fn verify_call_token(compact: &str, key: &WardenKey) -> Result<CallToken, String> {
    let record = verify_jws(compact, key)?;
    check_record(
        &record,
        "call",
        &["type", "v", "id", "name", "digest", "class", "expires_at"],
    )?;
    let id = id_member(&record, "id")?.to_string();
    let name = match record.get("name").and_then(Value::as_str) {
        Some(name) if is_anl_name(name) => name.to_string(),
        _ => return Err("the call token's name is not an anl name".into()),
    };
    let digest = match record.get("digest").and_then(Value::as_str) {
        Some(digest) if !digest.is_empty() => digest.to_string(),
        _ => return Err("the call token has no digest".into()),
    };
    let class = match record.get("class").and_then(Value::as_str) {
        Some("pending") => Class::Pending,
        Some("leased") => Class::Leased,
        Some("compensable") => Class::Compensable,
        Some("final") => Class::Final,
        _ => return Err("the call token's class is not an action class".into()),
    };
    let expires_at = record
        .get("expires_at")
        .and_then(Value::as_str)
        .ok_or("the call token has no expires_at")?;
    time::parse_ms(expires_at)?;
    Ok(CallToken {
        jws: compact.to_string(),
        id,
        name,
        digest,
        class,
        expires_at: expires_at.to_string(),
    })
}

/// The exact body of a check (draft Section 8.5): `call`, `step`, `type`,
/// `v`, in that order, as compact JSON.
pub fn check_body(token_jws: &str, step: u64) -> String {
    // serde_json's map keeps members sorted, which gives the order above.
    json!({"type": "check", "v": PROTOCOL_VERSION, "call": token_jws, "step": step}).to_string()
}

/// A verdict (draft Section 8.5, Table 10).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Go,
    Wait,
    Abort(u8),
}

/// A verdict that verified, and how old it was when it arrived: its
/// arrival time less its `issued_at`, never below zero.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VerifiedVerdict {
    pub verdict: Verdict,
    pub age_ms: i64,
}

/// Verifies a verdict that arrived at `arrived_ms` in answer to the check
/// `check_body` for `call_id` at `step`: the signature, the schema's
/// `verdict` members, the call identifier, the step, and the binding
/// (D-74): `check_sha256` must be the hash of `check_body`, and
/// `issued_at` no more than `go_validity_ms` before the arrival.
pub fn verify_verdict(
    compact: &str,
    key: &WardenKey,
    call_id: &str,
    step: u64,
    check_body: &str,
    arrived_ms: i64,
    go_validity_ms: u64,
) -> Result<VerifiedVerdict, String> {
    let record = verify_jws(compact, key)?;
    check_record(
        &record,
        "verdict",
        &["type", "v", "call_id", "step", "verdict", "reason"],
    )?;
    if id_member(&record, "call_id")? != call_id {
        return Err("the verdict is for another call".into());
    }
    match record.get("step").and_then(Value::as_u64) {
        Some(s) if s >= 1 && s == step => {}
        _ => return Err("the verdict is for another step".into()),
    }
    let reason = match record.get("reason") {
        None => None,
        Some(reason) => match reason.as_u64() {
            Some(r @ 20..=24) => Some(r as u8),
            _ => return Err("the verdict's reason is not one of the draft's".into()),
        },
    };
    let verdict = match (record.get("verdict").and_then(Value::as_u64), reason) {
        (Some(0), None) => Verdict::Go,
        (Some(1), None) => Verdict::Wait,
        (Some(2), Some(reason)) => Verdict::Abort(reason),
        _ => return Err("the verdict is not 0, 1, or 2 with a reason".into()),
    };
    let binding = record
        .get("ext")
        .and_then(|ext| ext.get(BINDING_EXT))
        .ok_or("the verdict carries no check binding")?;
    if binding.get("check_sha256").and_then(Value::as_str)
        != Some(sha256_b64(check_body.as_bytes()).as_str())
    {
        return Err("the verdict is bound to another check".into());
    }
    let issued = binding
        .get("issued_at")
        .and_then(Value::as_str)
        .ok_or("the check binding has no issued_at")?;
    let age_ms = (arrived_ms - time::parse_ms(issued)?).max(0);
    if age_ms > i64::try_from(go_validity_ms).unwrap_or(i64::MAX) {
        return Err(format!(
            "the verdict was issued {age_ms} ms before it arrived, more than the go validity"
        ));
    }
    Ok(VerifiedVerdict { verdict, age_ms })
}

/// The exact body of an outcome (draft Section 8.6): `at`, `call`,
/// `outcome`, `type`, `v`, in that order, as compact JSON.
pub fn outcome_body(token_jws: &str, outcome: u8, at: &str) -> String {
    json!({"type": "outcome", "v": PROTOCOL_VERSION, "call": token_jws, "outcome": outcome, "at": at})
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::b64;
    use ed25519_dalek::{Signer, SigningKey};
    use serde_json::json;

    /// The vectors' test key, `tests/vectors/commit-check/warden-test-key.json`.
    const SEED: &str = "bLpX9Y7mV054D50umXgrhyY_-EsZDX3KHmiiGHrxV9k";
    const PUBLIC: &str = "GtJiKnTAwdqlP4IVLfAz9J8Mn1e76xrZL8wyh7kGGEc";

    fn signer() -> SigningKey {
        let seed: [u8; 32] = b64::decode(SEED).unwrap().try_into().unwrap();
        SigningKey::from_bytes(&seed)
    }

    fn key() -> WardenKey {
        WardenKey::from_public_b64(PUBLIC).unwrap()
    }

    fn sign_with_header(header: &Value, payload: &Value) -> String {
        let input = format!(
            "{}.{}",
            b64::encode(header.to_string().as_bytes()),
            b64::encode(payload.to_string().as_bytes())
        );
        let signature = signer().sign(input.as_bytes());
        format!("{input}.{}", b64::encode(&signature.to_bytes()))
    }

    fn sign(payload: &Value) -> String {
        sign_with_header(
            &json!({"alg": "Ed25519", "kid": "k-test", "typ": "killhook+jws"}),
            payload,
        )
    }

    fn token_payload() -> Value {
        json!({
            "type": "call", "v": "0.1", "id": "c-1", "name": "anl://tester/agent/r-1",
            "digest": "QjLCIfXk-LOxWp_08rDPioHFiM2Lo3A2_w_cMl9AgZ0", "class": "final",
            "expires_at": "2026-12-19T12:00:30.000Z"
        })
    }

    fn with(mut value: Value, member: &str, set: Option<Value>) -> Value {
        let object = value.as_object_mut().unwrap();
        match set {
            Some(v) => {
                object.insert(member.to_string(), v);
            }
            None => {
                object.remove(member);
            }
        }
        value
    }

    #[test]
    fn digest_is_d73() {
        // SHA-256 of "POST\n/append\na final line\n", from the vectors.
        assert_eq!(
            action_digest("POST", "/append", b"a final line\n"),
            "QjLCIfXk-LOxWp_08rDPioHFiM2Lo3A2_w_cMl9AgZ0"
        );
        assert_eq!(
            sha256_b64(b"abc"),
            "ungWv48Bz-pBQUDeXa4iI7ADYaOWF3qctBD_YfIAFa0"
        );
    }

    #[test]
    fn key_record_is_read_and_alg_checked() {
        let record = format!(r#"{{"kid":"k-1","alg":"Ed25519","public":"{PUBLIC}"}}"#);
        assert!(WardenKey::from_record(&record).is_ok());
        let eddsa = format!(r#"{{"alg":"EdDSA","public":"{PUBLIC}"}}"#);
        assert!(WardenKey::from_record(&eddsa).is_err());
        assert!(WardenKey::from_record(r#"{"alg":"Ed25519"}"#).is_err());
        assert!(WardenKey::from_public_b64("AAAA").is_err());
    }

    #[test]
    fn jws_needs_alg_ed25519_and_a_good_signature() {
        let payload = token_payload();
        assert!(verify_jws(&sign(&payload), &key()).is_ok());
        let eddsa = sign_with_header(&json!({"alg": "EdDSA"}), &payload);
        assert!(verify_jws(&eddsa, &key()).unwrap_err().contains("alg"));
        let none = format!(
            "{}.{}.",
            b64::encode(br#"{"alg":"none"}"#),
            b64::encode(payload.to_string().as_bytes())
        );
        assert!(verify_jws(&none, &key()).is_err());
        let good = sign(&payload);
        let mut parts: Vec<&str> = good.split('.').collect();
        let other = b64::encode(
            with(payload.clone(), "id", Some(json!("c-2")))
                .to_string()
                .as_bytes(),
        );
        parts[1] = &other;
        assert!(verify_jws(&parts.join("."), &key())
            .unwrap_err()
            .contains("signature"));
        assert!(verify_jws("a.b", &key()).is_err());
        assert!(verify_jws(&format!("{good}.x"), &key()).is_err());
        let array = sign(&json!([1, 2]));
        assert!(verify_jws(&array, &key()).is_err());
    }

    #[test]
    fn call_token_members_are_the_schemas() {
        let token = verify_call_token(&sign(&token_payload()), &key()).unwrap();
        assert_eq!(token.id, "c-1");
        assert_eq!(token.class, Class::Final);
        let with_ext = with(
            token_payload(),
            "ext",
            Some(json!({"dev.example.thing": {"x": 1}})),
        );
        assert!(verify_call_token(&sign(&with_ext), &key()).is_ok());

        let bad = [
            with(token_payload(), "extra", Some(json!(1))),
            with(token_payload(), "v", Some(json!("0.2"))),
            with(token_payload(), "type", Some(json!("order"))),
            with(token_payload(), "class", Some(json!("lazy"))),
            with(token_payload(), "name", Some(json!("agent"))),
            with(token_payload(), "id", Some(json!(""))),
            with(token_payload(), "id", Some(json!("c".repeat(129)))),
            with(token_payload(), "digest", Some(json!(""))),
            with(token_payload(), "expires_at", Some(json!("tomorrow"))),
            with(token_payload(), "ext", Some(json!({"NoDots": 1}))),
            with(token_payload(), "ext", Some(json!([]))),
            with(token_payload(), "digest", None),
            with(token_payload(), "expires_at", None),
        ];
        for payload in bad {
            assert!(
                verify_call_token(&sign(&payload), &key()).is_err(),
                "accepted {payload}"
            );
        }
        for (name, class) in [
            ("pending", Class::Pending),
            ("leased", Class::Leased),
            ("compensable", Class::Compensable),
        ] {
            let payload = with(token_payload(), "class", Some(json!(name)));
            assert_eq!(
                verify_call_token(&sign(&payload), &key()).unwrap().class,
                class
            );
        }
    }

    fn verdict_payload(check: &str, verdict: u8, reason: Option<u8>) -> Value {
        let mut value = json!({
            "type": "verdict", "v": "0.1", "call_id": "c-1", "step": 1, "verdict": verdict,
            "ext": {BINDING_EXT: {
                "check_sha256": sha256_b64(check.as_bytes()),
                "issued_at": "2026-12-19T12:00:00.100Z"
            }}
        });
        if let Some(r) = reason {
            value["reason"] = json!(r);
        }
        value
    }

    #[test]
    fn verdict_members_are_the_schemas() {
        let check = check_body("tok", 1);
        let at = crate::time::parse_ms("2026-12-19T12:00:00.300Z").unwrap();
        let ok =
            |payload: &Value| verify_verdict(&sign(payload), &key(), "c-1", 1, &check, at, 500);
        assert_eq!(
            ok(&verdict_payload(&check, 0, None)).unwrap(),
            VerifiedVerdict {
                verdict: Verdict::Go,
                age_ms: 200
            }
        );
        assert_eq!(
            ok(&verdict_payload(&check, 2, Some(24))).unwrap().verdict,
            Verdict::Abort(24)
        );
        let mut other_ext = verdict_payload(&check, 1, None);
        other_ext["ext"]["dev.example.other"] = json!(true);
        assert_eq!(ok(&other_ext).unwrap().verdict, Verdict::Wait);
        // Issued after it arrived, by a clock ahead of this one: age 0.
        let early = verify_verdict(
            &sign(&verdict_payload(&check, 0, None)),
            &key(),
            "c-1",
            1,
            &check,
            at - 1_000,
            500,
        );
        assert_eq!(early.unwrap().age_ms, 0);

        let mut no_binding = verdict_payload(&check, 0, None);
        no_binding.as_object_mut().unwrap().remove("ext");
        let mut bad_issued = verdict_payload(&check, 0, None);
        bad_issued["ext"][BINDING_EXT]["issued_at"] = json!("soon");
        let bad = [
            verdict_payload(&check, 0, Some(20)),
            verdict_payload(&check, 1, Some(20)),
            verdict_payload(&check, 2, None),
            verdict_payload(&check, 2, Some(25)),
            verdict_payload(&check, 3, None),
            with(verdict_payload(&check, 0, None), "extra", Some(json!(1))),
            with(verdict_payload(&check, 0, None), "v", Some(json!("0.2"))),
            with(
                verdict_payload(&check, 0, None),
                "type",
                Some(json!("call")),
            ),
            with(verdict_payload(&check, 0, None), "step", Some(json!(0))),
            with(verdict_payload(&check, 0, None), "call_id", None),
            no_binding,
            bad_issued,
        ];
        for payload in bad {
            assert!(ok(&payload).is_err(), "accepted {payload}");
        }
    }

    #[test]
    fn check_and_outcome_bodies_are_compact_with_sorted_members() {
        assert_eq!(
            check_body("a.b.c", 2),
            r#"{"call":"a.b.c","step":2,"type":"check","v":"0.1"}"#
        );
        assert_eq!(
            outcome_body("a.b.c", 5, "2026-12-19T12:00:03.200Z"),
            r#"{"at":"2026-12-19T12:00:03.200Z","call":"a.b.c","outcome":5,"type":"outcome","v":"0.1"}"#
        );
    }
}
