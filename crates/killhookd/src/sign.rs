//! Signed orders and resets.
//!
//! An order or reset travels as a JWS in compact form, signed with Ed25519.
//! A supervisor acts only on a record whose signature verifies against a key
//! enrolled for the role the record needs, and whose epoch it has not seen.
//!
//! Layout under `<state>/keys`:
//!   operator.json        this operator's signing key (owner-only)
//!   trusted/<kid>.json   public keys this machine accepts, with their roles
//!   accepted/<kid>/      records accepted from each key, until they expire

use crate::paths::Paths;
use crate::util::now_rfc3339;
use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use serde_json::{json, Value};
use std::fs;
use std::io::{self, Read};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// The JWS algorithm identifier: the fully-specified name for Ed25519
/// registered by RFC 9864. The older polymorphic "EdDSA" of RFC 8037 is
/// deprecated there and is not accepted.
pub const ALG: &str = "Ed25519";
const TYP: &str = "killhook+jws";

/// What a key is allowed to sign.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    /// Throttle, hold, halt and kill orders.
    Stop,
    /// Resets, which let work continue.
    Reset,
}

impl Role {
    pub fn as_str(self) -> &'static str {
        match self {
            Role::Stop => "stop",
            Role::Reset => "reset",
        }
    }

    pub fn parse(text: &str) -> Option<Role> {
        match text {
            "stop" => Some(Role::Stop),
            "reset" => Some(Role::Reset),
            _ => None,
        }
    }
}

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

/// Base64url without padding (RFC 4648, section 5).
pub fn b64url_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n = (u32::from(chunk[0]) << 16)
            | (u32::from(*chunk.get(1).unwrap_or(&0)) << 8)
            | u32::from(*chunk.get(2).unwrap_or(&0));
        for i in 0..=chunk.len() {
            out.push(B64[((n >> (18 - 6 * i)) & 63) as usize] as char);
        }
    }
    out
}

/// Decodes base64url without padding. Rejects anything else.
pub fn b64url_decode(text: &str) -> Option<Vec<u8>> {
    let bytes = text.as_bytes();
    if bytes.len() % 4 == 1 {
        return None;
    }
    let mut out = Vec::with_capacity(bytes.len() / 4 * 3 + 2);
    for chunk in bytes.chunks(4) {
        let mut n = 0u32;
        for (i, &c) in chunk.iter().enumerate() {
            let value = B64.iter().position(|&b| b == c)? as u32;
            n |= value << (18 - 6 * i);
        }
        // Bits that do not belong to a whole byte must be zero.
        let spare = match chunk.len() {
            2 => n & 0xFFFF,
            3 => n & 0xFF,
            _ => 0,
        };
        if spare != 0 {
            return None;
        }
        for i in 0..chunk.len() - 1 {
            out.push((n >> (16 - 8 * i)) as u8);
        }
    }
    Some(out)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// A key identifier is safe to use as a file name.
fn is_kid(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= 64
        && text
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

fn keys_dir(paths: &Paths) -> PathBuf {
    paths.state.join("keys")
}

fn trusted_dir(paths: &Paths) -> PathBuf {
    keys_dir(paths).join("trusted")
}

fn accepted_dir(paths: &Paths) -> PathBuf {
    keys_dir(paths).join("accepted")
}

fn ensure_dirs(paths: &Paths) -> io::Result<()> {
    for dir in [keys_dir(paths), trusted_dir(paths), accepted_dir(paths)] {
        fs::create_dir_all(&dir)?;
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

pub(crate) fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}

/// Writes through a temporary file so a reader never sees a partial record.
fn write_atomic(target: &PathBuf, bytes: &[u8], mode: u32) -> io::Result<()> {
    let tmp = target.with_extension(format!("tmp{}", std::process::id()));
    {
        use std::io::Write;
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(mode)
            .open(&tmp)?;
        file.write_all(bytes)?;
    }
    fs::rename(tmp, target)
}

/// Creates `target` with `bytes` only if it does not exist yet, so that of
/// several processes doing the same, exactly one succeeds. Returns whether
/// this call created it. A reader never sees a partial file.
pub(crate) fn create_once(target: &Path, bytes: &[u8]) -> io::Result<bool> {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let tmp = target.with_extension(format!(
        "new{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    {
        use std::io::Write;
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp)?;
        file.write_all(bytes)?;
    }
    let linked = fs::hard_link(&tmp, target);
    let _ = fs::remove_file(&tmp);
    match linked {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Ok(false),
        Err(e) => Err(e),
    }
}

/// An operator's signing key.
pub struct Identity {
    pub kid: String,
    key: SigningKey,
}

impl Identity {
    pub(crate) fn from_seed(seed: [u8; 32]) -> Identity {
        let key = SigningKey::from_bytes(&seed);
        let kid = format!("k-{}", hex(&key.verifying_key().to_bytes()[..8]));
        Identity { kid, key }
    }

    /// A new key from the system's random source.
    pub fn generate() -> io::Result<Identity> {
        let mut seed = [0u8; 32];
        fs::File::open("/dev/urandom")?.read_exact(&mut seed)?;
        Ok(Identity::from_seed(seed))
    }

    /// The secret seed, base64url, for a key file. Never printed.
    pub(crate) fn seed_b64(&self) -> String {
        b64url_encode(self.key.as_bytes())
    }

    pub fn public_b64(&self) -> String {
        b64url_encode(&self.key.verifying_key().to_bytes())
    }

    /// The record another machine needs to enrol this key. Holds no secret.
    pub fn public_record(&self) -> Value {
        json!({ "kid": self.kid, "alg": ALG, "public": self.public_b64() })
    }

    /// Signs a record. Returns the JWS in compact form.
    pub fn sign(&self, payload: &Value) -> String {
        let header = json!({ "alg": ALG, "kid": self.kid, "typ": TYP });
        let input = format!(
            "{}.{}",
            b64url_encode(header.to_string().as_bytes()),
            b64url_encode(payload.to_string().as_bytes())
        );
        let signature = self.key.sign(input.as_bytes());
        format!("{input}.{}", b64url_encode(&signature.to_bytes()))
    }
}

fn operator_file(paths: &Paths) -> PathBuf {
    keys_dir(paths).join("operator.json")
}

/// Loads this operator's key, if one has been created.
pub fn load_identity(paths: &Paths) -> io::Result<Option<Identity>> {
    let bytes = match fs::read(operator_file(paths)) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let record: Value = serde_json::from_slice(&bytes).map_err(|e| invalid(e.to_string()))?;
    let seed: [u8; 32] = record
        .get("seed")
        .and_then(Value::as_str)
        .and_then(b64url_decode)
        .and_then(|bytes| bytes.try_into().ok())
        .ok_or_else(|| invalid("operator key file is damaged"))?;
    Ok(Some(Identity::from_seed(seed)))
}

/// Loads this operator's key. The first call creates it and enrols it on
/// this machine for both roles. Returns the key and whether it was created.
pub fn load_or_create_identity(paths: &Paths) -> io::Result<(Identity, bool)> {
    if let Some(identity) = load_identity(paths)? {
        wait_until_enrolled(paths, &identity.kid);
        return Ok((identity, false));
    }
    ensure_dirs(paths)?;
    let identity = Identity::generate()?;
    let record = json!({
        "kid": identity.kid,
        "alg": ALG,
        "seed": b64url_encode(identity.key.as_bytes()),
        "public": identity.public_b64(),
        "created_at": now_rfc3339(),
    });
    // Several commands may be making the first key at the same moment.
    // Exactly one of them wins; the others use the winner's key.
    if !create_once(&operator_file(paths), record.to_string().as_bytes())? {
        let winner =
            load_identity(paths)?.ok_or_else(|| invalid("operator key file is damaged"))?;
        wait_until_enrolled(paths, &winner.kid);
        return Ok((winner, false));
    }
    enrol(paths, &identity.public_record(), &[Role::Stop, Role::Reset])?;
    Ok((identity, true))
}

/// Gives the command that created the operator key a moment to enrol it, so
/// that a command arriving just behind it does not sign with a key that is
/// not accepted yet. A key that is never enrolled (it was revoked) is not
/// waited for long.
fn wait_until_enrolled(paths: &Paths, kid: &str) {
    for _ in 0..50 {
        if load_trusted(paths, kid).is_some() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

/// A public key this machine accepts.
#[derive(Debug, Clone)]
pub struct Trusted {
    pub kid: String,
    pub public: String,
    pub roles: Vec<Role>,
    pub enrolled_at: String,
}

fn trusted_from(record: &Value) -> Option<Trusted> {
    Some(Trusted {
        kid: record
            .get("kid")?
            .as_str()
            .filter(|k| is_kid(k))?
            .to_string(),
        public: record.get("public")?.as_str()?.to_string(),
        roles: record
            .get("roles")?
            .as_array()?
            .iter()
            .filter_map(|r| r.as_str().and_then(Role::parse))
            .collect(),
        enrolled_at: record
            .get("enrolled_at")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
    })
}

/// Accepts a public key for the given roles. `record` is what
/// `Identity::public_record` produces.
pub fn enrol(paths: &Paths, record: &Value, roles: &[Role]) -> io::Result<String> {
    let kid = record
        .get("kid")
        .and_then(Value::as_str)
        .filter(|k| is_kid(k))
        .ok_or_else(|| invalid("key record has no usable kid"))?;
    let public = record
        .get("public")
        .and_then(Value::as_str)
        .ok_or_else(|| invalid("key record has no public key"))?;
    let bytes: [u8; 32] = b64url_decode(public)
        .and_then(|b| b.try_into().ok())
        .ok_or_else(|| invalid("public key is not 32 bytes of base64url"))?;
    VerifyingKey::from_bytes(&bytes).map_err(|_| invalid("public key is not a valid point"))?;
    if roles.is_empty() {
        return Err(invalid("at least one role is required"));
    }
    ensure_dirs(paths)?;
    let roles: Vec<&str> = roles.iter().map(|r| r.as_str()).collect();
    let stored = json!({
        "kid": kid,
        "alg": ALG,
        "public": public,
        "roles": roles,
        "enrolled_at": now_rfc3339(),
    });
    write_atomic(
        &trusted_dir(paths).join(format!("{kid}.json")),
        stored.to_string().as_bytes(),
        0o600,
    )?;
    Ok(kid.to_string())
}

/// Stops accepting a key. Returns false if it was not enrolled.
pub fn revoke(paths: &Paths, kid: &str) -> io::Result<bool> {
    if !is_kid(kid) {
        return Ok(false);
    }
    match fs::remove_file(trusted_dir(paths).join(format!("{kid}.json"))) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

/// Every key this machine accepts.
pub fn list_trusted(paths: &Paths) -> io::Result<Vec<Trusted>> {
    let mut keys = Vec::new();
    let entries = match fs::read_dir(trusted_dir(paths)) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(keys),
        Err(e) => return Err(e),
    };
    for entry in entries {
        let path = entry?.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        if let Some(key) = fs::read(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
            .and_then(|record| trusted_from(&record))
        {
            keys.push(key);
        }
    }
    keys.sort_by(|a, b| a.kid.cmp(&b.kid));
    Ok(keys)
}

fn load_trusted(paths: &Paths, kid: &str) -> Option<Trusted> {
    let bytes = fs::read(trusted_dir(paths).join(format!("{kid}.json"))).ok()?;
    trusted_from(&serde_json::from_slice(&bytes).ok()?).filter(|key| key.kid == kid)
}

/// A record whose signature and signer have been checked.
#[derive(Debug)]
pub struct Verified {
    pub kid: String,
    pub payload: Value,
}

/// Checks a compact JWS: well formed, signed with Ed25519 by a key enrolled
/// for `role`, and naming that key as its issuer. Says nothing about expiry,
/// epoch or target, which the caller checks next.
pub fn verify(paths: &Paths, compact: &str, role: Role) -> Result<Verified, String> {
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
    let kid = header
        .get("kid")
        .and_then(Value::as_str)
        .filter(|k| is_kid(k))
        .ok_or("JWS header has no usable kid")?;
    let key = load_trusted(paths, kid).ok_or_else(|| format!("key {kid} is not enrolled"))?;
    let public: [u8; 32] = b64url_decode(&key.public)
        .and_then(|b| b.try_into().ok())
        .ok_or("enrolled key is damaged")?;
    let public = VerifyingKey::from_bytes(&public).map_err(|_| "enrolled key is damaged")?;
    let signature: [u8; 64] = b64url_decode(signature_b64)
        .and_then(|b| b.try_into().ok())
        .ok_or("JWS signature is not 64 bytes of base64url")?;
    let input = format!("{header_b64}.{payload_b64}");
    public
        .verify_strict(input.as_bytes(), &Signature::from_bytes(&signature))
        .map_err(|_| "signature does not verify".to_string())?;
    // Only now is the payload trusted enough to read.
    if !key.roles.contains(&role) {
        return Err(format!(
            "key {kid} is not enrolled for the {} role",
            role.as_str()
        ));
    }
    let payload: Value = b64url_decode(payload_b64)
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .ok_or("JWS payload is not base64url JSON")?;
    if payload["issued_by"]["id"].as_str() != Some(kid) {
        return Err("record does not name the signing key as its issuer".to_string());
    }
    Ok(Verified {
        kid: kid.to_string(),
        payload,
    })
}

/// What a Warden needs to know about a verified record to decide whether it
/// is still current.
#[derive(Debug, Clone, Copy)]
pub struct Stamp<'a> {
    pub kid: &'a str,
    pub id: &'a str,
    /// `Stop` for an order, `Reset` for a reset.
    pub role: Role,
    pub epoch: u64,
    pub target: &'a str,
    pub expires_ms: u64,
}

/// A record identifier that is safe to use as a file name.
fn is_record_id(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= 80
        && text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// Records that a verified order or reset has been accepted, unless it has
/// been superseded.
///
/// A record is superseded when a record of the other kind, from the same
/// key, with a higher epoch and an overlapping target has already been
/// accepted: a hold issued before a reset must not take effect after it, and
/// a reset issued before a hold must not undo it. Records of the same kind
/// may arrive in any order, so several orders issued at the same moment are
/// all accepted. Whether one Warden has already acted on this very record is
/// for that Warden to check; one order is delivered to many.
///
/// Accepted records are kept on disk until they expire, one file each, so
/// that concurrent Wardens never overwrite one another.
pub fn accept_record(paths: &Paths, stamp: &Stamp, now_ms: u64) -> Result<(), String> {
    match accept_record_noting(paths, stamp, now_ms)? {
        None => Ok(()),
        Some(why) => Err(why),
    }
}

/// As `accept_record`, but a record that may be acted on is accepted even
/// when its acceptance cannot be written: `Ok(Some(why))` says what could
/// not be recorded. A record that is not to be acted on, superseded or with
/// an unusable identifier, is refused as `accept_record` refuses it. A kill
/// is never refused because its acceptance cannot be written (owner, 30
/// December 2026): a full disk must not stop it.
pub fn accept_record_noting(
    paths: &Paths,
    stamp: &Stamp,
    now_ms: u64,
) -> Result<Option<String>, String> {
    if !is_kid(stamp.kid) || !is_record_id(stamp.id) {
        return Err("record has an unusable identifier".to_string());
    }
    let dir = accepted_dir(paths).join(stamp.kid);
    let cannot = |e: io::Error| format!("cannot record the accepted record: {e}");
    // The directory is made first, but a failure to make it is said only
    // once the records already there have been read: where there is no
    // directory there is no record, and nothing this record could be
    // superseded by.
    let made = ensure_dirs(paths).and_then(|()| fs::create_dir_all(&dir));
    let entries = match fs::read_dir(&dir) {
        Ok(entries) => entries.flatten().collect(),
        Err(e)
            if matches!(
                e.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
            ) =>
        {
            Vec::new()
        }
        Err(e) => return Err(cannot(e)),
    };
    for entry in entries {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let Some(other) = fs::read(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        else {
            continue;
        };
        if other["expires_ms"].as_u64().unwrap_or(0) < now_ms {
            let _ = fs::remove_file(&path);
            continue;
        }
        let other_target = other["target"].as_str().unwrap_or("");
        let overlaps = killhook_proto::covers(other_target, stamp.target)
            || killhook_proto::covers(stamp.target, other_target);
        let other_kind = other["role"].as_str() != Some(stamp.role.as_str());
        if other_kind && overlaps && other["epoch"].as_u64().unwrap_or(0) > stamp.epoch {
            return Err(format!(
                "superseded: {} was issued before a later {} that covers the same name",
                stamp.id,
                if stamp.role == Role::Stop {
                    "reset"
                } else {
                    "order"
                }
            ));
        }
    }
    if let Err(e) = made {
        return Ok(Some(cannot(e)));
    }
    let record = json!({
        "id": stamp.id,
        "role": stamp.role.as_str(),
        "epoch": stamp.epoch,
        "target": stamp.target,
        "expires_ms": stamp.expires_ms,
    });
    match create_once(
        &dir.join(format!("{}.json", stamp.id)),
        record.to_string().as_bytes(),
    ) {
        Ok(_) => Ok(None),
        Err(e) => Ok(Some(cannot(e))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_paths(tag: &str) -> Paths {
        let dir = std::env::temp_dir().join(format!("kh-sign-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let paths = Paths::from_dirs(&dir, &dir.join("sock"));
        paths.ensure().unwrap();
        paths
    }

    fn order(kid: &str) -> Value {
        json!({ "type": "order", "id": "o-1", "issued_by": { "type": "operator", "id": kid } })
    }

    #[test]
    fn base64url_matches_rfc_4648_vectors() {
        for (plain, encoded) in [
            ("", ""),
            ("f", "Zg"),
            ("fo", "Zm8"),
            ("foo", "Zm9v"),
            ("foob", "Zm9vYg"),
            ("fooba", "Zm9vYmE"),
            ("foobar", "Zm9vYmFy"),
        ] {
            assert_eq!(b64url_encode(plain.as_bytes()), encoded);
            assert_eq!(b64url_decode(encoded).unwrap(), plain.as_bytes());
        }
        assert_eq!(b64url_encode(&[0xfb, 0xff]), "-_8");
        assert!(b64url_decode("Zg==").is_none(), "padding is rejected");
        assert!(b64url_decode("Z").is_none());
        assert!(b64url_decode("Zh").is_none(), "spare bits must be zero");
        assert!(
            b64url_decode("Zm+v").is_none(),
            "standard alphabet is rejected"
        );
    }

    #[test]
    fn ed25519_matches_rfc_8032_test_1() {
        let seed: [u8; 32] = [
            0x9d, 0x61, 0xb1, 0x9d, 0xef, 0xfd, 0x5a, 0x60, 0xba, 0x84, 0x4a, 0xf4, 0x92, 0xec,
            0x2c, 0xc4, 0x44, 0x49, 0xc5, 0x69, 0x7b, 0x32, 0x69, 0x19, 0x70, 0x3b, 0xac, 0x03,
            0x1c, 0xae, 0x7f, 0x60,
        ];
        let identity = Identity::from_seed(seed);
        assert_eq!(
            hex(&identity.key.verifying_key().to_bytes()),
            "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a"
        );
        assert_eq!(identity.kid, "k-d75a980182b10ab7");
    }

    #[test]
    fn signed_record_verifies_and_tampering_is_caught() {
        let paths = temp_paths("verify");
        let (identity, created) = load_or_create_identity(&paths).unwrap();
        assert!(created);
        let jws = identity.sign(&order(&identity.kid));
        let verified = verify(&paths, &jws, Role::Stop).unwrap();
        assert_eq!(verified.kid, identity.kid);
        assert_eq!(verified.payload["id"], "o-1");

        // A different payload under the same signature.
        let parts: Vec<&str> = jws.split('.').collect();
        let mut other = order(&identity.kid);
        other["id"] = json!("o-2");
        let forged = format!(
            "{}.{}.{}",
            parts[0],
            b64url_encode(other.to_string().as_bytes()),
            parts[2]
        );
        assert!(verify(&paths, &forged, Role::Stop)
            .unwrap_err()
            .contains("does not verify"));

        // An unsigned token.
        let none = format!(
            "{}.{}.",
            b64url_encode(br#"{"alg":"none","kid":"k-1"}"#),
            parts[1]
        );
        assert!(verify(&paths, &none, Role::Stop).is_err());
        assert!(jws.starts_with(&b64url_encode(br#"{"alg":"Ed25519","#)));
        assert!(verify(&paths, "not-a-jws", Role::Stop).is_err());
        fs::remove_dir_all(&paths.state).unwrap();
    }

    #[test]
    fn key_must_be_enrolled_and_hold_the_role() {
        let paths = temp_paths("roles");
        let stranger = Identity::generate().unwrap();
        let jws = stranger.sign(&order(&stranger.kid));
        assert!(verify(&paths, &jws, Role::Stop)
            .unwrap_err()
            .contains("not enrolled"));

        enrol(&paths, &stranger.public_record(), &[Role::Stop]).unwrap();
        assert!(verify(&paths, &jws, Role::Stop).is_ok());
        assert!(verify(&paths, &jws, Role::Reset)
            .unwrap_err()
            .contains("reset role"));

        // A record that names someone else as its issuer.
        let borrowed = stranger.sign(&order("k-someone-else"));
        assert!(verify(&paths, &borrowed, Role::Stop)
            .unwrap_err()
            .contains("issuer"));

        assert!(revoke(&paths, &stranger.kid).unwrap());
        assert!(verify(&paths, &jws, Role::Stop).is_err());
        fs::remove_dir_all(&paths.state).unwrap();
    }

    #[test]
    fn identity_survives_reload_and_key_file_is_private() {
        let paths = temp_paths("reload");
        let (first, _) = load_or_create_identity(&paths).unwrap();
        let (second, created) = load_or_create_identity(&paths).unwrap();
        assert!(!created);
        assert_eq!(first.kid, second.kid);
        let mode = fs::metadata(operator_file(&paths))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
        assert_eq!(list_trusted(&paths).unwrap().len(), 1);
        fs::remove_dir_all(&paths.state).unwrap();
    }

    fn stamp<'a>(id: &'a str, role: Role, epoch: u64, target: &'a str) -> Stamp<'a> {
        Stamp {
            kid: "k-1",
            id,
            role,
            epoch,
            target,
            expires_ms: 1_000,
        }
    }

    #[test]
    fn records_of_one_kind_are_accepted_in_any_order() {
        let paths = temp_paths("anyorder");
        // Six holds issued within the same few milliseconds, arriving shuffled.
        for (id, epoch) in [
            ("o-c", 12),
            ("o-a", 10),
            ("o-f", 12),
            ("o-b", 11),
            ("o-e", 10),
            ("o-d", 13),
        ] {
            let target = format!("anl://alex/{id}");
            assert!(
                accept_record(&paths, &stamp(id, Role::Stop, epoch, &target), 100).is_ok(),
                "{id}"
            );
        }
        // The same order reaching a second Warden.
        assert!(
            accept_record(&paths, &stamp("o-a", Role::Stop, 10, "anl://alex/o-a"), 100).is_ok()
        );
        fs::remove_dir_all(&paths.state).unwrap();
    }

    #[test]
    fn an_order_older_than_a_reset_of_the_same_name_is_superseded() {
        let paths = temp_paths("superseded");
        let run = "anl://alex/coder/r-1";
        assert!(accept_record(&paths, &stamp("o-hold", Role::Stop, 10, run), 100).is_ok());
        assert!(accept_record(
            &paths,
            &stamp("x-reset", Role::Reset, 20, "anl://alex/coder"),
            100
        )
        .is_ok());
        // The captured hold, and an older kill that was never delivered.
        for old in ["o-hold", "o-kill"] {
            let refused = accept_record(&paths, &stamp(old, Role::Stop, 10, run), 100).unwrap_err();
            assert!(refused.contains("superseded"), "{refused}");
        }
        // A reset older than a later hold does not undo it.
        assert!(accept_record(&paths, &stamp("o-later", Role::Stop, 30, run), 100).is_ok());
        assert!(accept_record(&paths, &stamp("x-old", Role::Reset, 25, run), 100).is_err());
        assert!(accept_record(&paths, &stamp("x-new", Role::Reset, 31, run), 100).is_ok());
        // Another name is not affected, and neither is another key.
        assert!(accept_record(
            &paths,
            &stamp("o-other", Role::Stop, 5, "anl://alex/tester"),
            100
        )
        .is_ok());
        let other_key = Stamp {
            kid: "k-2",
            ..stamp("o-k2", Role::Stop, 5, run)
        };
        assert!(accept_record(&paths, &other_key, 100).is_ok());
        fs::remove_dir_all(&paths.state).unwrap();
    }

    #[test]
    fn accepted_records_are_forgotten_once_they_expire() {
        let paths = temp_paths("expiry");
        let run = "anl://alex/coder";
        assert!(accept_record(&paths, &stamp("x-reset", Role::Reset, 20, run), 100).is_ok());
        assert!(accept_record(&paths, &stamp("o-old", Role::Stop, 10, run), 100).is_err());
        // After the reset has expired, the only orders that could be older
        // than it have expired too, and are refused for that by the Warden.
        assert!(accept_record(&paths, &stamp("o-old", Role::Stop, 10, run), 2_000).is_ok());
        let left = fs::read_dir(accepted_dir(&paths).join("k-1"))
            .unwrap()
            .count();
        assert_eq!(left, 1, "the expired reset was removed");
        assert!(accept_record(&paths, &stamp("../../evil", Role::Stop, 1, run), 100).is_err());
        fs::remove_dir_all(&paths.state).unwrap();
    }

    #[test]
    fn first_key_is_created_once_by_many_threads() {
        let paths = temp_paths("race");
        let results: Vec<(String, bool)> = std::thread::scope(|scope| {
            let handles: Vec<_> = (0..16)
                .map(|_| {
                    scope.spawn(|| {
                        let (identity, created) = load_or_create_identity(&paths).unwrap();
                        (identity.kid, created)
                    })
                })
                .collect();
            handles.into_iter().map(|h| h.join().unwrap()).collect()
        });
        assert_eq!(results.iter().filter(|(_, created)| *created).count(), 1);
        assert!(results.iter().all(|(kid, _)| kid == &results[0].0));
        assert_eq!(list_trusted(&paths).unwrap().len(), 1);
        fs::remove_dir_all(&paths.state).unwrap();
    }
}
