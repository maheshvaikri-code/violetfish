//! The shared commit check vectors (`tests/vectors/commit-check/`), read by
//! the receiver's own code: the tokens and verdicts verify under the
//! vectors' public key, the digests are those of the vectors' actions
//! (D-73), and the verdicts are bound to the vectors' check body (D-74).

mod common;

use common::{vector, vector_key_file, TestKey};
use kh_receiver::time::parse_ms;
use kh_receiver::wire::{
    action_digest, check_body, outcome_body, sha256_b64, verify_call_token, verify_jws,
    verify_verdict, Class, Verdict, WardenKey, BINDING_EXT,
};
use serde_json::{json, Value};

fn key() -> WardenKey {
    WardenKey::from_record(&std::fs::read_to_string(vector_key_file()).unwrap()).unwrap()
}

fn issued_ms() -> i64 {
    parse_ms("2026-12-19T12:00:00.100Z").unwrap()
}

#[test]
fn the_vector_key_file_registers_its_public_key() {
    let file = vector("warden-test-key.json");
    let from_public = WardenKey::from_public_b64(file["public"].as_str().unwrap()).unwrap();
    let token = vector("call-token-final.json");
    let jws = token["jws"].as_str().unwrap();
    assert!(verify_jws(jws, &from_public).is_ok());
    assert!(verify_jws(jws, &key()).is_ok());
}

#[test]
fn the_call_tokens_verify_and_their_digests_are_of_their_actions() {
    for (name, class) in [
        ("call-token-pending.json", Class::Pending),
        ("call-token-final.json", Class::Final),
    ] {
        let vector = vector(name);
        let jws = vector["jws"].as_str().unwrap();
        let payload = Value::Object(verify_jws(jws, &key()).unwrap());
        assert_eq!(payload, vector["payload"], "{name}");
        let token = verify_call_token(jws, &key()).unwrap();
        assert_eq!(token.class, class);
        assert_eq!(token.id, vector["payload"]["id"]);
        assert_eq!(token.jws, jws);
        let action = &vector["action"];
        assert_eq!(
            action_digest(
                action["method"].as_str().unwrap(),
                action["target"].as_str().unwrap(),
                action["body"].as_str().unwrap().as_bytes()
            ),
            token.digest,
            "{name}"
        );
    }
}

#[test]
fn the_vectors_do_not_verify_under_another_key() {
    // The vector's payload, signed by a key the receiver did not register.
    let stranger_token = TestKey::stranger().sign(&vector("call-token-final.json")["payload"]);
    assert!(verify_call_token(&stranger_token, &key()).is_err());
    // The vector's token, under a registered key that is not the vectors'.
    let mut public =
        common::b64url_decode(vector("warden-test-key.json")["public"].as_str().unwrap());
    public[0] ^= 1;
    if let Ok(other) = WardenKey::from_public_b64(&common::b64url(&public)) {
        let vector = vector("call-token-final.json");
        let jws = vector["jws"].as_str().unwrap();
        assert!(verify_call_token(jws, &other).is_err());
    }
}

#[test]
fn the_check_body_is_the_vectors_byte_for_byte() {
    let check = vector("check.json");
    let token = vector("call-token-pending.json");
    let body = check_body(token["jws"].as_str().unwrap(), 1);
    assert_eq!(body, check["body"].as_str().unwrap());
    assert_eq!(
        serde_json::from_str::<Value>(&body).unwrap(),
        check["record"]
    );
    assert_eq!(
        sha256_b64(body.as_bytes()),
        vector("verdict-go.json")["payload"]["ext"][BINDING_EXT]["check_sha256"]
    );
}

#[test]
fn the_outcome_body_is_the_vectors_byte_for_byte() {
    let outcome = vector("outcome.json");
    let token = vector("call-token-pending.json");
    let body = outcome_body(
        token["jws"].as_str().unwrap(),
        0,
        "2026-12-19T12:00:03.200Z",
    );
    assert_eq!(body, outcome["body"].as_str().unwrap());
}

#[test]
fn each_vector_verdict_verifies_as_its_kind() {
    let check = vector("check.json")["body"].as_str().unwrap().to_string();
    for (name, expected) in [
        ("verdict-go.json", Verdict::Go),
        ("verdict-wait.json", Verdict::Wait),
        ("verdict-abort-20.json", Verdict::Abort(20)),
    ] {
        let jws = vector(name)["jws"].as_str().unwrap().to_string();
        let verified = verify_verdict(
            &jws,
            &key(),
            "c-vector-pending",
            1,
            &check,
            issued_ms() + 100,
            500,
        )
        .unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(verified.verdict, expected, "{name}");
        assert_eq!(verified.age_ms, 100);
    }
}

#[test]
fn a_vector_verdict_is_refused_out_of_its_binding() {
    let check = vector("check.json")["body"].as_str().unwrap().to_string();
    let jws = vector("verdict-go.json")["jws"]
        .as_str()
        .unwrap()
        .to_string();
    let at = issued_ms() + 100;
    let verify = |call: &str, step: u64, body: &str, arrived: i64, validity: u64| {
        verify_verdict(&jws, &key(), call, step, body, arrived, validity)
    };
    assert!(verify("c-vector-pending", 1, &check, at, 500).is_ok());
    // Issued longer ago than the go validity (D-74).
    assert!(verify("c-vector-pending", 1, &check, issued_ms() + 501, 500).is_err());
    assert!(verify("c-vector-pending", 1, &check, issued_ms() + 500, 500).is_ok());
    assert!(verify("c-vector-pending", 1, &check, at, 99).is_err());
    // Another call, another step, another check body.
    assert!(verify("c-vector-final", 1, &check, at, 500).is_err());
    assert!(verify("c-vector-pending", 2, &check, at, 500).is_err());
    let step_two = check_body(
        vector("call-token-pending.json")["jws"].as_str().unwrap(),
        2,
    );
    assert!(verify("c-vector-pending", 1, &step_two, at, 500).is_err());
    let spaced = check.replace(",", ", ");
    assert!(verify("c-vector-pending", 1, &spaced, at, 500).is_err());
}

#[test]
fn a_vector_verdict_signed_by_another_key_is_refused() {
    let check = vector("check.json")["body"].as_str().unwrap().to_string();
    let payload = vector("verdict-go.json")["payload"].clone();
    let forged = TestKey::stranger().sign(&payload);
    assert!(verify_verdict(
        &forged,
        &key(),
        "c-vector-pending",
        1,
        &check,
        issued_ms() + 100,
        500
    )
    .is_err());
    // The same payload signed by the vectors' key verifies.
    let resigned = TestKey::vector().sign(&payload);
    assert!(verify_verdict(
        &resigned,
        &key(),
        "c-vector-pending",
        1,
        &check,
        issued_ms() + 100,
        500
    )
    .is_ok());
    assert_eq!(
        payload["ext"][BINDING_EXT]["issued_at"],
        json!("2026-12-19T12:00:00.100Z")
    );
}
