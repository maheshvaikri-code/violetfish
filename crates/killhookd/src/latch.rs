//! Latched states, persisted one file per name.
//!
//! A latch on a name blocks registration of that name and of every name
//! beneath it until a reset removes it.
//!
//! A halt is kept here too, as a file of state `halting` (D-176). It blocks
//! the same way, but a reset leaves it until its deadline has passed. It is
//! written before the halt's order is logged, and carries the signed order,
//! so that its deadline can be read from it until the log holds the order
//! (D-268).

use crate::paths::Paths;
use killhook_proto::{covers, NameState};
use serde_json::{json, Value};
use std::fs;
use std::io;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Latch {
    pub name: String,
    pub state: NameState,
    pub order: String,
    pub reason: String,
    pub at: String,
}

/// File name for a latch. `/` cannot appear in a file name and `+` cannot
/// appear in a name, so the mapping is reversible.
fn file_for(paths: &Paths, name: &str) -> PathBuf {
    let stem = name.trim_start_matches("anl://").replace('/', "+");
    paths.latches().join(format!("{stem}.json"))
}

fn to_json(latch: &Latch) -> Value {
    json!({
        "name": latch.name,
        "state": latch.state.as_str(),
        "order": latch.order,
        "reason": latch.reason,
        "at": latch.at,
    })
}

fn from_json(value: &Value) -> Option<Latch> {
    Some(Latch {
        name: value.get("name")?.as_str()?.to_string(),
        state: NameState::parse(value.get("state")?.as_str()?)?,
        order: value.get("order")?.as_str()?.to_string(),
        reason: value.get("reason")?.as_str()?.to_string(),
        at: value.get("at")?.as_str()?.to_string(),
    })
}

/// The order a latch carries (D-259), so that a latch whose order never
/// reached the audit log can be repaired from it: the compact JWS of an
/// order `vf` signed, or the record of one a rule issued, which has no
/// signature.
#[derive(Debug, Clone, PartialEq)]
pub enum Carried {
    Signed(String),
    Record(Value),
}

/// Writes or replaces the latch for its name. Written to a temporary file and
/// renamed, so a reader never sees a partial record.
pub fn set(paths: &Paths, latch: &Latch) -> io::Result<()> {
    write(paths, latch, None)
}

/// Writes or replaces the latch for its name, carrying its order (D-259).
pub fn set_carrying(paths: &Paths, latch: &Latch, carried: &Carried) -> io::Result<()> {
    write(paths, latch, Some(carried))
}

/// The order the latch on exactly `name` carries, if it carries one.
pub fn carried(paths: &Paths, name: &str) -> Option<Carried> {
    carried_in(&file_for(paths, name))
}

/// The order the latch in the file `path` carries, if it carries one.
fn carried_in(path: &std::path::Path) -> Option<Carried> {
    let value: Value = serde_json::from_slice(&fs::read(path).ok()?).ok()?;
    if let Some(jws) = value.get("jws").and_then(Value::as_str) {
        return Some(Carried::Signed(jws.to_string()));
    }
    value
        .get("record")
        .filter(|record| record.is_object())
        .map(|record| Carried::Record(record.clone()))
}

/// The deadline, in milliseconds, of the halt that the `halting` latch on
/// its name carries (D-268), for a halt whose order the audit log does not
/// hold: between the halt's two writes, or when the log did not take it.
/// Only a signed halt order with the latch's own id and name, whose
/// signature verifies under a key enrolled to stop, gives one. Anything
/// else gives none, and a halt with no deadline counts as past it (D-177).
pub fn carried_halt_deadline(paths: &Paths, latch: &Latch) -> Option<u64> {
    if latch.state != NameState::Halting {
        return None;
    }
    let Some(Carried::Signed(jws)) = carried(paths, &latch.name) else {
        return None;
    };
    let order = crate::sign::verify(paths, &jws, crate::sign::Role::Stop)
        .ok()?
        .payload;
    let fits = order["type"] == "order"
        && order["level"] == "halt"
        && order["id"] == latch.order.as_str()
        && order["target"] == latch.name.as_str();
    fits.then_some(())?;
    crate::util::parse_rfc3339(order["deadline"].as_str()?)
}

fn write(paths: &Paths, latch: &Latch, carried: Option<&Carried>) -> io::Result<()> {
    // `halting` is not latched in the draft (Section 4.1), but a halt is
    // kept here so that nothing new begins under it (D-176).
    debug_assert!(latch.state.is_latched() || latch.state == NameState::Halting);
    let target = file_for(paths, &latch.name);
    // Its own temporary file for each write: the anchor and `vf kill` both
    // latch a name when the kill route ends a run, and with one shared
    // temporary file the second rename finds nothing to rename.
    static WRITES: AtomicU64 = AtomicU64::new(0);
    let tmp = target.with_extension(format!(
        "{}.{}.tmp",
        std::process::id(),
        WRITES.fetch_add(1, Ordering::Relaxed)
    ));
    let mut value = to_json(latch);
    match carried {
        Some(Carried::Signed(jws)) => value["jws"] = json!(jws),
        Some(Carried::Record(record)) => value["record"] = record.clone(),
        None => {}
    }
    if let Err(e) = fs::write(&tmp, serde_json::to_vec(&value)?) {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    fs::rename(&tmp, target).inspect_err(|_| {
        let _ = fs::remove_file(&tmp);
    })
}

/// How a writer's latch may meet the latch already on its name (D-281).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Over {
    /// Any latch on the name that is not higher than this one.
    NotLower,
    /// No latch at all: the writer checked that none was there, and keeps
    /// to that.
    Nothing,
}

/// What `replace` did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Replaced {
    Written,
    /// Not written: the latch on the name, which is higher, or which is
    /// there at all for `Over::Nothing`, stays.
    Kept(Latch),
    /// Written by a kill, which the log does not stop (D-283): the latch
    /// that was there carried an order the log would not take, and was set
    /// aside, where `repair` finds it, before the kill's latch replaced it.
    SetAside(Latch),
    /// Not written: the lock on the name was held for longer than a writer
    /// waits, and a writer of a latch lower than a kill's writes none then
    /// (D-284).
    Busy,
}

/// How high a latch state stands, in the draft's order of levels (Section 6.3) (D-281): a
/// hold, then a halt, then a kill. `severed` is the state of a stop no
/// supervisor confirmed, of a kill or of a hold: it stands with `killed`,
/// since a hold cannot follow either (D-96).
fn rank(state: NameState) -> u8 {
    match state {
        NameState::Held => 1,
        NameState::Halting => 2,
        NameState::Killed | NameState::Severed => 3,
        _ => 0,
    }
}

/// An exclusive lock on one name's latch file, held while a writer reads
/// what the file carries and replaces or removes it, and while a writer
/// logs its own order (D-281). It is a file of its own beside the latch,
/// `<name>.lock`, which `list` and `covering` never read, locked with
/// `flock`, so a writer that is lost lets go of it. If the file cannot be
/// opened, as in a latches directory its owner cannot write, the writer
/// goes on without the lock, and its write fails or succeeds as before.
/// A lock held for longer than `LOCK_WAIT`, which no writer does, is
/// waited for no longer. A writer of a kill's latch then goes on without
/// it, so that nothing that can open the file can stop a kill, and says so
/// in the log; a writer of a lower latch writes none (D-284).
struct NameLock {
    _file: Option<fs::File>,
    /// How long the writer waited before it went on without the lock, if
    /// it did.
    waited: Option<std::time::Duration>,
}

/// How long a writer waits for the lock on a name. A writer holds it for
/// one reading of the audit log and a few writes.
const LOCK_WAIT: std::time::Duration = std::time::Duration::from_secs(2);

/// Lock files this process has waited out, until it next gets one: a
/// second wait in the same command would only delay it again, so it tries
/// once (D-284).
fn waited_out() -> &'static std::sync::Mutex<std::collections::HashSet<PathBuf>> {
    static WAITED: std::sync::OnceLock<std::sync::Mutex<std::collections::HashSet<PathBuf>>> =
        std::sync::OnceLock::new();
    WAITED.get_or_init(Default::default)
}

fn lock(paths: &Paths, name: &str) -> NameLock {
    let path = file_for(paths, name).with_extension("lock");
    let file = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&path)
        .or_else(|_| fs::File::open(&path))
        .ok();
    #[cfg(unix)]
    if let Some(file) = &file {
        use std::os::unix::io::AsRawFd;
        let began = std::time::Instant::now();
        let wait = if waited_out().lock().unwrap().contains(&path) {
            std::time::Duration::ZERO
        } else {
            LOCK_WAIT
        };
        loop {
            // SAFETY: the descriptor is open for as long as `file` is.
            if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
                waited_out().lock().unwrap().remove(&path);
                break;
            }
            let error = io::Error::last_os_error();
            if error.raw_os_error() != Some(libc::EWOULDBLOCK)
                && error.kind() != io::ErrorKind::Interrupted
            {
                break;
            }
            if began.elapsed() >= wait {
                eprintln!(
                    "the lock on the latch of {name} was held for more than {} seconds; going on without it (D-281)",
                    LOCK_WAIT.as_secs()
                );
                waited_out().lock().unwrap().insert(path);
                return NameLock {
                    _file: None,
                    waited: Some(began.elapsed()),
                };
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }
    NameLock {
        _file: file,
        waited: None,
    }
}

/// The latch on exactly `name` as its file is now: none, the latch, or,
/// for a file that is there but cannot be read, a latch all the same.
fn current(paths: &Paths, name: &str) -> Option<Latch> {
    match fs::read(file_for(paths, name)) {
        Ok(bytes) => Some(
            serde_json::from_slice::<Value>(&bytes)
                .ok()
                .and_then(|value| from_json(&value))
                .unwrap_or_else(|| unreadable(name)),
        ),
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        Err(_) => Some(unreadable(name)),
    }
}

/// Whether the audit log holds an order with this id.
pub fn order_logged(paths: &Paths, id: &str) -> io::Result<bool> {
    Ok(crate::audit::read_all(paths)?
        .iter()
        .any(|record| record["type"] == "order" && record["id"] == id))
}

/// The levels of order that can have left a latch in each state (D-259):
/// a hold `held`; a kill `killed`; a halt `halting`, then `killed` or
/// `severed` when it ends; the other route, or the anchor's kill,
/// `severed`.
pub fn levels_for(state: NameState) -> &'static [&'static str] {
    match state {
        NameState::Held => &["hold"],
        NameState::Killed => &["kill", "halt"],
        NameState::Severed => &["kill", "hold", "halt"],
        NameState::Halting => &["halt"],
        _ => &[],
    }
}

/// Why a latch's order was not written to the log from the latch.
#[derive(Debug)]
pub enum RepairError {
    /// The latch carries no order, or one that fails `repair`'s checks.
    Refused(String),
    /// The audit log did not take it.
    Log(io::Error),
}

impl std::fmt::Display for RepairError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RepairError::Refused(why) => write!(f, "{why}"),
            RepairError::Log(e) => write!(f, "the audit log: {e}"),
        }
    }
}

/// Writes the order a latch carries to the audit log, under the lock on
/// its name, unless the log holds it already (D-259, D-281). Returns
/// whether it wrote it: not when the latch is gone or set by another order
/// since `latch` was read.
pub fn repair(paths: &Paths, latch: &Latch) -> Result<bool, RepairError> {
    let _lock = lock(paths, &latch.name);
    match current(paths, &latch.name) {
        Some(now) if now.order == latch.order => {}
        _ => return Ok(false),
    }
    if order_logged(paths, &latch.order).map_err(RepairError::Log)? {
        return Ok(false);
    }
    repair_carried(paths, latch).map(|()| true)
}

/// `vf killhook repair`'s checks and writes, for one latch (D-259): a
/// signed order must verify under a key enrolled for `stop`; a record
/// without a signature must have been issued by a rule. Either must be the
/// latch's order, fit its name and its state. Then the order, its `jws`
/// entry when signed, and `order_repaired`. Writes nothing it refuses.
fn repair_carried(paths: &Paths, latch: &Latch) -> Result<(), RepairError> {
    repair_carried_from(paths, latch, &file_for(paths, &latch.name))
}

/// `repair_carried`, for the latch in the file `path`: the latch on its
/// name, or one set aside (D-283).
fn repair_carried_from(
    paths: &Paths,
    latch: &Latch,
    path: &std::path::Path,
) -> Result<(), RepairError> {
    let refused = |why: &str| RepairError::Refused(why.to_string());
    let carried = carried_in(path).ok_or_else(|| {
        refused("the latch does not carry its order, so it cannot be repaired; a reset removes the latch")
    })?;
    let (record, signed) = match &carried {
        Carried::Signed(jws) => {
            let verified = match crate::sign::verify(paths, jws, crate::sign::Role::Stop) {
                // Only the Warden key signs for the Warden (part 6.3).
                Ok(verified) if verified.payload["issued_by"]["type"] == "warden" => {
                    return Err(refused(
                        "the carried order names the Warden as its issuer and is not signed by this machine's Warden key",
                    ))
                }
                Ok(verified) => verified,
                Err(why) => match crate::warden::verify_order(paths, jws) {
                    Ok(verified) => {
                        warden_fits(&verified.payload, latch)?;
                        verified
                    }
                    Err(_) => return Err(RepairError::Refused(why)),
                },
            };
            (verified.payload, Some((verified.kid, jws.as_str())))
        }
        Carried::Record(record) => {
            if record["issued_by"]["type"] != "rule" {
                return Err(refused(
                    "the carried record has no signature and was not issued by a rule",
                ));
            }
            (record.clone(), None)
        }
    };
    let text = |key: &str| record[key].as_str().unwrap_or("?");
    if record["type"] != "order" {
        return Err(refused("the carried record is not an order"));
    }
    if record["id"].as_str() != Some(latch.order.as_str()) {
        return Err(RepairError::Refused(format!(
            "the carried order {} is not the latch's order {}",
            text("id"),
            latch.order
        )));
    }
    let target = text("target");
    let fits = match signed {
        // The other route latches a run whose child was the target.
        Some(_) => covers(target, &latch.name) || covers(&latch.name, target),
        None => target == latch.name,
    };
    if !fits {
        return Err(RepairError::Refused(format!(
            "the order's target {target} does not fit the latch on {}",
            latch.name
        )));
    }
    if !levels_for(latch.state).contains(&text("level")) {
        return Err(RepairError::Refused(format!(
            "the order's level {} does not fit a latch {}",
            text("level"),
            latch.state.as_str()
        )));
    }
    let write = |entry: &Value| crate::audit::append(paths, entry).map_err(RepairError::Log);
    write(&record)?;
    if let Some((kid, jws)) = &signed {
        write(&json!({ "type": "jws", "record": latch.order, "kid": kid, "jws": jws }))?;
    }
    write(&json!({
        "type": "order_repaired",
        "order": latch.order,
        "latch": latch.name,
        "latch_state": latch.state.as_str(),
        "latch_at": latch.at,
        "signed": signed.is_some(),
        "at": crate::util::rfc3339(crate::util::now_ms()),
    }))
}

/// `repair`'s rule for an order the Warden key signed, the watchdog's
/// (`docs/WATCHDOG.md` part 6.3, accepted by the owner on 2026-12-28): a
/// hold or a kill of exactly the latch's name, on a latch `severed`, as
/// the anchor writes it. The checks every carried order gets follow.
fn warden_fits(order: &Value, latch: &Latch) -> Result<(), RepairError> {
    let refused = |why: String| Err(RepairError::Refused(why));
    if order["target"].as_str() != Some(latch.name.as_str()) {
        return refused(format!(
            "the Warden's order {} is not for exactly {}, the latch's name",
            order["id"].as_str().unwrap_or("?"),
            latch.name
        ));
    }
    if !matches!(order["level"].as_str(), Some("hold" | "kill")) {
        return refused(format!(
            "the Warden's order {} is not a hold or a kill",
            order["id"].as_str().unwrap_or("?")
        ));
    }
    if latch.state != NameState::Severed {
        return refused(format!(
            "the Warden's order {} is on a latch {}, and the watchdog latches only severed",
            order["id"].as_str().unwrap_or("?"),
            latch.state.as_str()
        ));
    }
    Ok(())
}

/// Before `latch` is replaced or removed, under the lock on its name: its
/// order goes to the log if the log lacks it, as `repair` writes it
/// (D-281 a). One that fails `repair`'s checks is not logged as an order;
/// `noted` is written instead, an entry naming the latch, its state, its
/// order id and why (D-281 c). An error when the log takes neither: the
/// caller then leaves the latch as it is.
fn keep_order(paths: &Paths, latch: &Latch, mut noted: Value, doing: &str) -> io::Result<()> {
    let refused_by_log = |e: io::Error| {
        io::Error::new(
            e.kind(),
            format!(
                "the latch on {} carries order {}, which the audit log does not hold, and the log could not take it ({e}), so the latch was not {doing}",
                latch.name, latch.order
            ),
        )
    };
    if latch.order != "unknown" && order_logged(paths, &latch.order).map_err(refused_by_log)? {
        return Ok(());
    }
    let why = match repair_carried(paths, latch) {
        Ok(()) => return Ok(()),
        Err(RepairError::Log(e)) => return Err(refused_by_log(e)),
        Err(RepairError::Refused(why)) => why,
    };
    noted["latch"] = json!(latch.name);
    noted["latch_state"] = json!(latch.state.as_str());
    noted["order"] = json!(latch.order);
    noted["why"] = json!(why);
    noted["at"] = json!(crate::util::rfc3339(crate::util::now_ms()));
    crate::audit::append(paths, &noted).map_err(refused_by_log)?;
    eprintln!(
        "the latch on {} ({}, order {}) was {doing}, and its order was not written to the audit log: {why}. The log names the latch ({})",
        latch.name,
        latch.state.as_str(),
        latch.order,
        noted["type"].as_str().unwrap_or_default()
    );
    Ok(())
}

/// Writes the latch for its name under D-281, with the lock on the name
/// held. A latch already there that is higher (`Over::NotLower`), or any
/// latch at all (`Over::Nothing`), stays, and is returned. One that is
/// replaced first has its order written to the log if the log lacks it,
/// or is named there (`keep_order`); if the log takes neither, nothing is
/// written and the error says why. After waiting `LOCK_WAIT` for the lock,
/// a latch lower than a kill's is not written (`Replaced::Busy`); a kill's
/// is, and an entry `latch_unlocked` says so (D-284).
pub fn replace(
    paths: &Paths,
    latch: &Latch,
    carried: Option<&Carried>,
    over: Over,
) -> io::Result<Replaced> {
    replace_with(paths, latch, carried, over, false)
}

/// `replace`, for a kill (D-283): `vf killhook kill`, and the anchor or
/// the stop command failing a run closed. A latch whose order the log will
/// not take does not stop it: that latch is set aside first, where `repair`
/// and `status` find it, and the kill's latch is written. If it cannot be
/// set aside, it stays, and the error says so.
pub fn replace_setting_aside(
    paths: &Paths,
    latch: &Latch,
    carried: Option<&Carried>,
) -> io::Result<Replaced> {
    replace_with(paths, latch, carried, Over::NotLower, true)
}

fn replace_with(
    paths: &Paths,
    latch: &Latch,
    carried: Option<&Carried>,
    over: Over,
    may_set_aside: bool,
) -> io::Result<Replaced> {
    let lock = lock(paths, &latch.name);
    let kill_level = rank(latch.state) == rank(NameState::Killed);
    if lock.waited.is_some() && !kill_level {
        return Ok(Replaced::Busy);
    }
    let mut aside: Option<(Latch, PathBuf)> = None;
    if let Some(now) = current(paths, &latch.name) {
        let kept = match over {
            Over::Nothing => true,
            Over::NotLower => rank(now.state) > rank(latch.state),
        };
        if kept {
            return Ok(Replaced::Kept(now));
        }
        // A latch by the same order is not hidden by writing it again.
        if now.order != latch.order {
            let kept_order = keep_order(
                paths,
                &now,
                json!({ "type": "latch_replaced", "replaced_by": latch.order }),
                "replaced",
            );
            match kept_order {
                Ok(()) => {}
                Err(refused) if may_set_aside => {
                    let path = aside_file(paths, &now, &latch.order);
                    // A second name for the same file: nothing is written,
                    // and the latch stays on the name until the kill's
                    // replaces it.
                    match fs::hard_link(file_for(paths, &now.name), &path) {
                        Ok(()) => {}
                        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
                        Err(e) => {
                            return Err(io::Error::new(
                                e.kind(),
                                format!("{refused}, and it could not be set aside ({e})"),
                            ))
                        }
                    }
                    eprintln!(
                        "{} carries order {}, which the audit log does not hold and could not take: that latch was set aside, and `vf killhook repair {}` writes its order to the log from it (D-283)",
                        now.name, now.order, now.name
                    );
                    aside = Some((now, path));
                }
                Err(refused) => return Err(refused),
            }
        }
    }
    if let Err(e) = write(paths, latch, carried) {
        if let Some((_, path)) = &aside {
            let _ = fs::remove_file(path);
        }
        return Err(e);
    }
    if let Some(waited) = lock.waited {
        // Said, if the log takes it: a kill does not wait for the log.
        let _ = crate::audit::append(
            paths,
            &json!({
                "type": "latch_unlocked",
                "latch": latch.name,
                "latch_state": latch.state.as_str(),
                "order": latch.order,
                "waited_ms": waited.as_millis() as u64,
                "at": crate::util::rfc3339(crate::util::now_ms()),
            }),
        );
    }
    Ok(match aside {
        Some((was, _)) => Replaced::SetAside(was),
        None => Replaced::Written,
    })
}

/// The file a latch is set aside in (D-283): beside the latches, named for
/// the latch's name, its order and the kill that set it aside, with an
/// ending that `list` and `covering` do not read. Order ids hold no `.`.
fn aside_file(paths: &Paths, latch: &Latch, by: &str) -> PathBuf {
    let stem = latch.name.trim_start_matches("anl://").replace('/', "+");
    paths
        .latches()
        .join(format!("{stem}.{}.{by}.aside", latch.order))
}

/// A latch set aside by a kill (D-283): its file, and the latch as it was.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Aside {
    pub path: PathBuf,
    pub latch: Latch,
    /// The order of the kill that set it aside.
    pub by: String,
}

/// Every latch set aside by a kill, oldest first (D-283). `list` and
/// `covering` do not read them: they stop nothing.
pub fn set_aside(paths: &Paths) -> io::Result<Vec<Aside>> {
    let entries = match fs::read_dir(paths.latches()) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    let mut found = Vec::new();
    for entry in entries {
        let path = entry?.path();
        let Some(file) = path.file_name().and_then(|f| f.to_str()) else {
            continue;
        };
        let Some(rest) = file.strip_suffix(".aside") else {
            continue;
        };
        let mut parts = rest.rsplitn(3, '.');
        let (Some(by), Some(order), Some(stem)) = (parts.next(), parts.next(), parts.next()) else {
            continue;
        };
        let latch = fs::read(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
            .and_then(|value| from_json(&value))
            .unwrap_or_else(|| Latch {
                order: order.to_string(),
                ..unreadable(&format!("anl://{}", stem.replace('+', "/")))
            });
        let by = by.to_string();
        found.push(Aside { path, latch, by });
    }
    found.sort_by(|a, b| (&a.latch.at, &a.path).cmp(&(&b.latch.at, &b.path)));
    Ok(found)
}

/// Writes the order of each latch set aside on `name` to the audit log, as
/// `repair` writes it, and removes its file (D-283). One whose order fails
/// `repair`'s checks is named in an entry `latch_replaced` instead, and
/// removed; one whose order the log already holds is removed, with nothing
/// written. Returns how many it wrote or named. Stops at the first the log
/// does not take, which stays.
pub fn repair_set_aside(paths: &Paths, name: &str) -> Result<usize, RepairError> {
    let _lock = lock(paths, name);
    let mut done = 0;
    for aside in set_aside(paths)
        .map_err(RepairError::Log)?
        .into_iter()
        .filter(|aside| aside.latch.name == name)
    {
        let logged = aside.latch.order != "unknown"
            && order_logged(paths, &aside.latch.order).map_err(RepairError::Log)?;
        if !logged {
            match repair_carried_from(paths, &aside.latch, &aside.path) {
                Ok(()) => {}
                Err(RepairError::Log(e)) => return Err(RepairError::Log(e)),
                Err(RepairError::Refused(why)) => {
                    crate::audit::append(
                        paths,
                        &json!({
                            "type": "latch_replaced",
                            "replaced_by": aside.by,
                            "latch": aside.latch.name,
                            "latch_state": aside.latch.state.as_str(),
                            "order": aside.latch.order,
                            "why": why,
                            "at": crate::util::rfc3339(crate::util::now_ms()),
                        }),
                    )
                    .map_err(RepairError::Log)?;
                }
            }
            done += 1;
        }
        match fs::remove_file(&aside.path) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(RepairError::Log(e)),
        }
    }
    Ok(done)
}

/// Writes a writer's own order, `entries`, to the audit log under the lock
/// on `name`, unless the log already holds the order `order`: another
/// writer may have written it from the latch between the writer's latch
/// and its log (D-281). Returns whether it wrote them.
pub fn log_once(paths: &Paths, name: &str, order: &str, entries: &[Value]) -> io::Result<bool> {
    let _lock = lock(paths, name);
    if order_logged(paths, order)? {
        return Ok(false);
    }
    for entry in entries {
        crate::audit::append(paths, entry)?;
    }
    Ok(true)
}

/// Every latch currently set.
pub fn list(paths: &Paths) -> io::Result<Vec<Latch>> {
    let mut latches = Vec::new();
    let entries = match fs::read_dir(paths.latches()) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(latches),
        Err(e) => return Err(e),
    };
    for entry in entries {
        let path = entry?.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let read = fs::read(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
            .and_then(|value| from_json(&value));
        match read {
            Some(latch) => latches.push(latch),
            // A latch that cannot be read is still a latch.
            None => {
                let Some(stem) = path.file_stem().and_then(|stem| stem.to_str()) else {
                    continue;
                };
                latches.push(unreadable(&format!("anl://{}", stem.replace('+', "/"))));
            }
        }
    }
    latches.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(latches)
}

/// The latches set on `name` itself or on a prefix above it, the one
/// nearest the root first. Only their files are read: the name and each
/// prefix above it map to one file each, so the directory is not listed and
/// no other name's latch is opened (D-260). A file that is there but cannot
/// be read is a latch, as in `list`.
pub fn covering(paths: &Paths, name: &str) -> io::Result<Vec<Latch>> {
    let mut found = Vec::new();
    let Some(rest) = name.strip_prefix("anl://") else {
        return Ok(found);
    };
    if !killhook_proto::is_anl_prefix(name) {
        return Ok(found);
    }
    let mut above = String::from("anl://");
    for (i, segment) in rest.split('/').enumerate() {
        if i > 0 {
            above.push('/');
        }
        above.push_str(segment);
        let latch = match fs::read(file_for(paths, &above)) {
            Ok(bytes) => serde_json::from_slice::<Value>(&bytes)
                .ok()
                .and_then(|value| from_json(&value))
                .unwrap_or_else(|| unreadable(&above)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(_) => unreadable(&above),
        };
        if covers(&latch.name, name) {
            found.push(latch);
        }
    }
    Ok(found)
}

/// A latch whose file is there but cannot be read: still a latch. The name
/// is in the file name, so the name stays blocked until it is reset.
fn unreadable(name: &str) -> Latch {
    Latch {
        name: name.to_string(),
        state: NameState::Killed,
        order: "unknown".to_string(),
        reason: "the latch file is unreadable; treated as latched".to_string(),
        at: String::new(),
    }
}

/// The latch that blocks `name`, if any: one set on the name itself or on a
/// prefix above it, the one nearest the root.
pub fn blocking(paths: &Paths, name: &str) -> io::Result<Option<Latch>> {
    Ok(covering(paths, name)?.into_iter().next())
}

/// Removes every latch that `target` covers. Returns the names unlatched.
pub fn clear_covered(paths: &Paths, target: &str) -> io::Result<Vec<String>> {
    let mut cleared = Vec::new();
    for latch in list(paths)? {
        if covers(target, &latch.name) {
            fs::remove_file(file_for(paths, &latch.name))?;
            cleared.push(latch.name);
        }
    }
    Ok(cleared)
}

/// The latches a reset of `target` would remove.
pub fn covered(paths: &Paths, target: &str) -> io::Result<Vec<Latch>> {
    Ok(list(paths)?
        .into_iter()
        .filter(|latch| covers(target, &latch.name))
        .collect())
}

/// Removes each of `latches` that is still set by the same order. A latch
/// set again since, by a new order, stays: a reset that has asked every
/// supervisor removes only what it saw before it asked (D-95).
pub fn clear_unchanged(paths: &Paths, latches: &[Latch]) -> io::Result<Vec<String>> {
    clear_unchanged_for(paths, latches, None)
}

/// `clear_unchanged`, for the reset `reset`: each latch is removed under
/// the lock on its name, once its order is in the log, written from the
/// latch if the log lacks it, or once an entry `latch_removed` names it
/// and the reset (D-281). If the log takes neither, that latch is not
/// removed and the error says why.
pub fn clear_unchanged_for(
    paths: &Paths,
    latches: &[Latch],
    reset: Option<&str>,
) -> io::Result<Vec<String>> {
    let mut cleared = Vec::new();
    for seen in latches {
        let _lock = lock(paths, &seen.name);
        // An unreadable latch is listed with the order "unknown", and a
        // reset removes it as before.
        let now = match fs::read(file_for(paths, &seen.name)) {
            Ok(bytes) => serde_json::from_slice::<Value>(&bytes)
                .ok()
                .and_then(|value| from_json(&value))
                .unwrap_or_else(|| unreadable(&seen.name)),
            Err(_) => continue,
        };
        if now.order != seen.order {
            continue;
        }
        let mut noted = json!({ "type": "latch_removed" });
        if let Some(reset) = reset {
            noted["reset"] = json!(reset);
        }
        keep_order(paths, &now, noted, "removed")?;
        match fs::remove_file(file_for(paths, &seen.name)) {
            Ok(()) => cleared.push(seen.name.clone()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
    }
    Ok(cleared)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_paths(tag: &str) -> Paths {
        let dir = std::env::temp_dir().join(format!("kh-latch-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let paths = Paths::from_dirs(&dir, &dir.join("sock"));
        paths.ensure().unwrap();
        paths
    }

    fn latch(name: &str, state: NameState) -> Latch {
        Latch {
            name: name.to_string(),
            state,
            order: "o-1".to_string(),
            reason: "test".to_string(),
            at: "2026-12-01T00:00:00.000Z".to_string(),
        }
    }

    /// The anchor and `vf kill` both latch a name when the kill route ends a
    /// run: writers of one name at the same time must all succeed.
    #[test]
    fn writers_of_one_name_at_once_all_succeed() {
        let paths = temp_paths("race");
        std::thread::scope(|scope| {
            let writers: Vec<_> = (0..8)
                .map(|_| {
                    scope.spawn(|| {
                        for _ in 0..200 {
                            set(&paths, &latch("anl://alex/coder", NameState::Severed))?;
                        }
                        Ok::<(), io::Error>(())
                    })
                })
                .collect();
            for writer in writers {
                writer.join().unwrap().unwrap();
            }
        });
        let found = blocking(&paths, "anl://alex/coder").unwrap();
        assert_eq!(found.map(|l| l.state), Some(NameState::Severed));
        let left: Vec<_> = fs::read_dir(paths.latches())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(left.len(), 1, "{left:?}");
        fs::remove_dir_all(&paths.state).unwrap();
    }

    #[test]
    fn a_latch_set_again_since_the_snapshot_is_kept() {
        let paths = temp_paths("unchanged");
        set(&paths, &latch("anl://alex/a", NameState::Held)).unwrap();
        set(&paths, &latch("anl://alex/b", NameState::Held)).unwrap();
        let seen = covered(&paths, "anl://alex").unwrap();
        assert_eq!(seen.len(), 2);
        let mut again = latch("anl://alex/a", NameState::Held);
        again.order = "o-2".to_string();
        set(&paths, &again).unwrap();
        let cleared = clear_unchanged(&paths, &seen).unwrap();
        assert_eq!(cleared, ["anl://alex/b"]);
        let left = list(&paths).unwrap();
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].order, "o-2");
        fs::remove_dir_all(&paths.state).unwrap();
    }

    /// D-176: a halt is kept in a latch file of state `halting`, which
    /// blocks the names beneath it like a latch.
    #[test]
    fn a_halting_latch_is_written_and_blocks_names_beneath() {
        let paths = temp_paths("halting");
        set(&paths, &latch("anl://alex/coder", NameState::Halting)).unwrap();
        let found = blocking(&paths, "anl://alex/coder/r-1").unwrap();
        assert_eq!(found.map(|l| l.state), Some(NameState::Halting));
        fs::remove_dir_all(&paths.state).unwrap();
    }

    #[test]
    fn latch_blocks_names_beneath_and_survives_reload() {
        let paths = temp_paths("block");
        set(&paths, &latch("anl://alex/coder", NameState::Killed)).unwrap();
        // Read back from disk, as a new process would.
        let found = blocking(&paths, "anl://alex/coder/r-1").unwrap();
        assert_eq!(found.map(|l| l.state), Some(NameState::Killed));
        assert!(blocking(&paths, "anl://alex/coder2/r-1").unwrap().is_none());
        assert!(blocking(&paths, "anl://alex/other/r-1").unwrap().is_none());
        fs::remove_dir_all(&paths.state).unwrap();
    }

    #[test]
    fn a_damaged_latch_file_still_latches_its_name() {
        let paths = temp_paths("damaged");
        set(&paths, &latch("anl://alex/coder", NameState::Held)).unwrap();
        // The file is cut short, as after a full disk or a crash.
        fs::write(
            file_for(&paths, "anl://alex/coder"),
            b"{\"name\": \"anl://al",
        )
        .unwrap();
        let found = blocking(&paths, "anl://alex/coder/r-1")
            .unwrap()
            .expect("not latched");
        assert_eq!(found.name, "anl://alex/coder");
        assert!(found.state.is_latched());
        assert!(found.reason.contains("unreadable"));
        assert!(blocking(&paths, "anl://alex/other/r-1").unwrap().is_none());
        // A reset can still remove it.
        assert_eq!(
            clear_covered(&paths, "anl://alex").unwrap(),
            ["anl://alex/coder"]
        );
        assert!(blocking(&paths, "anl://alex/coder/r-1").unwrap().is_none());
        fs::remove_dir_all(&paths.state).unwrap();
    }

    #[test]
    fn reset_clears_only_what_the_target_covers() {
        let paths = temp_paths("clear");
        set(&paths, &latch("anl://alex/coder", NameState::Killed)).unwrap();
        set(&paths, &latch("anl://alex/coder/r-9", NameState::Held)).unwrap();
        set(&paths, &latch("anl://alex/other", NameState::Held)).unwrap();
        let mut cleared = clear_covered(&paths, "anl://alex/coder").unwrap();
        cleared.sort();
        assert_eq!(cleared, ["anl://alex/coder", "anl://alex/coder/r-9"]);
        let left: Vec<_> = list(&paths).unwrap().into_iter().map(|l| l.name).collect();
        assert_eq!(left, ["anl://alex/other"]);
        fs::remove_dir_all(&paths.state).unwrap();
    }

    /// Makes a FIFO at `path`: whoever opens it to read waits for a writer.
    fn fifo(path: &std::path::Path) {
        use std::os::unix::ffi::OsStrExt;
        let path = std::ffi::CString::new(path.as_os_str().as_bytes()).unwrap();
        // SAFETY: path is a valid C string.
        assert_eq!(unsafe { libc::mkfifo(path.as_ptr(), 0o600) }, 0);
    }

    /// D-260: the latches that block a name are read from the files of the
    /// name and of each prefix above it, and no others. A latch file of
    /// another name that blocks whoever opens it, a FIFO, is never opened:
    /// the answer comes at once, and is the latch above.
    #[test]
    fn blocking_reads_only_the_latches_of_the_name_and_the_prefixes_above_it() {
        let paths = temp_paths("ancestors");
        set(&paths, &latch("anl://alex/coder", NameState::Held)).unwrap();
        let other = file_for(&paths, "anl://alex/other");
        fifo(&other);
        let (send, receive) = std::sync::mpsc::channel();
        let reader = {
            let paths = paths.clone();
            std::thread::spawn(move || {
                let found = blocking(&paths, "anl://alex/coder/r-1")
                    .map(|found| found.map(|latch| (latch.name, latch.state)));
                let _ = send.send(found);
            })
        };
        let found = receive.recv_timeout(std::time::Duration::from_secs(5));
        if found.is_err() {
            // The reader is waiting in the FIFO: open its other end and
            // close it, so that the reader ends.
            use std::os::unix::fs::OpenOptionsExt;
            let _ = fs::OpenOptions::new()
                .write(true)
                .custom_flags(libc::O_NONBLOCK)
                .open(&other);
        }
        let _ = reader.join();
        let found = found
            .expect("blocking() opened the latch file of another name, a FIFO, and waited in it")
            .unwrap();
        assert_eq!(
            found,
            Some(("anl://alex/coder".to_string(), NameState::Held))
        );
        fs::remove_dir_all(&paths.state).unwrap();
    }

    /// D-260: the latch nearest the root is the one that blocks, as before,
    /// and a damaged file above the name still latches it.
    #[test]
    fn the_latch_nearest_the_root_blocks_and_a_damaged_one_above_still_latches() {
        let paths = temp_paths("nearest");
        set(&paths, &latch("anl://alex/coder", NameState::Held)).unwrap();
        set(&paths, &latch("anl://alex", NameState::Killed)).unwrap();
        let found = blocking(&paths, "anl://alex/coder/r-1").unwrap().unwrap();
        assert_eq!(
            (found.name.as_str(), found.state),
            ("anl://alex", NameState::Killed)
        );
        fs::write(file_for(&paths, "anl://alex"), b"{").unwrap();
        let found = blocking(&paths, "anl://alex/coder/r-1").unwrap().unwrap();
        assert_eq!(found.name, "anl://alex");
        assert!(found.state.is_latched() && found.reason.contains("unreadable"));
        assert!(blocking(&paths, "anl://al/coder").unwrap().is_none());
        assert!(blocking(&paths, "not a name").unwrap().is_none());
        fs::remove_dir_all(&paths.state).unwrap();
    }

    /// D-260: what `blocking`, which the gate calls for every call it
    /// releases, costs with 0, 1,000 and 10,000 latch files of other names
    /// present. By hand: `cargo test -p killhookd --lib measure_ -- --ignored
    /// --nocapture`.
    #[test]
    #[ignore]
    fn measure_blocking_with_many_latches_present() {
        for count in [0usize, 1_000, 10_000] {
            let paths = temp_paths(&format!("measure{count}"));
            for i in 0..count {
                set(
                    &paths,
                    &latch(&format!("anl://other/agent-{i}"), NameState::Held),
                )
                .unwrap();
            }
            set(&paths, &latch("anl://alex/coder", NameState::Held)).unwrap();
            let mut times: Vec<f64> = (0..200)
                .map(|_| {
                    let began = std::time::Instant::now();
                    assert!(blocking(&paths, "anl://alex/coder/r-1").unwrap().is_some());
                    began.elapsed().as_secs_f64() * 1000.0
                })
                .collect();
            times.sort_by(f64::total_cmp);
            println!(
                "D-260 measure: blocking() with {count} other latch files: median {:.3} ms, p90 {:.3} ms, slowest {:.3} ms (200 calls)",
                times[100], times[180], times[199]
            );
            fs::remove_dir_all(&paths.state).unwrap();
        }
    }

    #[test]
    fn latch_above_survives_a_reset_below() {
        let paths = temp_paths("above");
        set(&paths, &latch("anl://alex", NameState::Killed)).unwrap();
        assert!(clear_covered(&paths, "anl://alex/coder")
            .unwrap()
            .is_empty());
        assert!(blocking(&paths, "anl://alex/coder/r-1").unwrap().is_some());
        fs::remove_dir_all(&paths.state).unwrap();
    }
    // ---- D-281: no writer hides an order, and none writes a lower latch ----

    fn identity(paths: &Paths) -> crate::sign::Identity {
        crate::sign::load_or_create_identity(paths).unwrap().0
    }

    fn signed_order(identity: &crate::sign::Identity, id: &str, name: &str, level: &str) -> Value {
        json!({
            "type": "order", "v": "0.1", "id": id, "target": name, "level": level,
            "reason": "test", "issued_by": { "type": "operator", "id": identity.kid },
            "issued_at": "2026-12-01T00:00:00.000Z", "expires_at": "2026-12-01T00:05:00.000Z",
            "epoch": 1, "require": "confirmed",
        })
    }

    fn by(order: &str, name: &str, state: NameState) -> Latch {
        Latch {
            order: order.to_string(),
            ..latch(name, state)
        }
    }

    fn entries(paths: &Paths, kind: &str) -> Vec<Value> {
        crate::audit::read_all(paths)
            .unwrap()
            .into_iter()
            .filter(|entry| entry["type"] == kind)
            .collect()
    }

    fn orders_with(paths: &Paths, id: &str) -> usize {
        entries(paths, "order")
            .iter()
            .filter(|order| order["id"] == id)
            .count()
    }

    /// D-281 (a): a latch carrying a signed order the log does not hold is
    /// replaced only once that order is in the log, with its `jws` entry and
    /// `order_repaired` naming the latch.
    #[test]
    fn a_writer_logs_the_order_a_latch_carries_before_it_replaces_the_latch() {
        let paths = temp_paths("d281a");
        let identity = identity(&paths);
        let name = "anl://alex/coder";
        let hold = identity.sign(&signed_order(&identity, "o-hold", name, "hold"));
        set_carrying(
            &paths,
            &by("o-hold", name, NameState::Held),
            &Carried::Signed(hold),
        )
        .unwrap();
        let kill = identity.sign(&signed_order(&identity, "o-kill", name, "kill"));
        let wrote = replace(
            &paths,
            &by("o-kill", name, NameState::Killed),
            Some(&Carried::Signed(kill)),
            Over::NotLower,
        )
        .unwrap();
        assert_eq!(wrote, Replaced::Written);
        assert_eq!(orders_with(&paths, "o-hold"), 1);
        assert!(entries(&paths, "jws")
            .iter()
            .any(|e| e["record"] == "o-hold"));
        let repaired = entries(&paths, "order_repaired");
        assert_eq!(repaired.len(), 1, "{repaired:?}");
        assert_eq!(repaired[0]["order"], "o-hold");
        assert_eq!(repaired[0]["latch"], name);
        assert_eq!(repaired[0]["latch_state"], "held");
        let now = blocking(&paths, name).unwrap().unwrap();
        assert_eq!(
            (now.state, now.order.as_str()),
            (NameState::Killed, "o-kill")
        );
        fs::remove_dir_all(&paths.state).unwrap();
    }

    /// D-281 (c): a carried order that fails `repair`'s checks is not
    /// logged as an order. The latch is replaced, and an entry names the
    /// latch, its state and its order id. A latch file that cannot be read
    /// is named the same way.
    #[test]
    fn a_carried_order_that_fails_the_checks_is_not_logged_and_its_latch_is_named() {
        let paths = temp_paths("d281c");
        let identity = identity(&paths);
        let name = "anl://alex/coder";
        // Unsigned, and not issued by a rule: nothing vouches for it.
        let record = signed_order(&identity, "o-bare", name, "hold");
        set_carrying(
            &paths,
            &by("o-bare", name, NameState::Held),
            &Carried::Record(record),
        )
        .unwrap();
        let wrote = replace(
            &paths,
            &by("o-kill", name, NameState::Killed),
            None,
            Over::NotLower,
        )
        .unwrap();
        assert_eq!(wrote, Replaced::Written);
        assert_eq!(orders_with(&paths, "o-bare"), 0);
        assert!(entries(&paths, "order_repaired").is_empty());
        let named = entries(&paths, "latch_replaced");
        assert_eq!(named.len(), 1, "{named:?}");
        assert_eq!(named[0]["latch"], name);
        assert_eq!(named[0]["latch_state"], "held");
        assert_eq!(named[0]["order"], "o-bare");
        assert_eq!(named[0]["replaced_by"], "o-kill");
        assert!(named[0]["why"].as_str().is_some_and(|why| !why.is_empty()));

        let other = "anl://alex/other";
        fs::write(file_for(&paths, other), b"{\"name\": \"anl://al").unwrap();
        replace(
            &paths,
            &by("o-kill2", other, NameState::Killed),
            None,
            Over::NotLower,
        )
        .unwrap();
        let named = entries(&paths, "latch_replaced");
        assert_eq!(named.len(), 2, "{named:?}");
        assert_eq!(named[1]["latch"], other);
        assert_eq!(named[1]["order"], "unknown");
        fs::remove_dir_all(&paths.state).unwrap();
    }

    /// A latch whose order the log holds is replaced with nothing written.
    #[test]
    fn a_latch_whose_order_is_logged_is_replaced_with_nothing_written() {
        let paths = temp_paths("d281logged");
        let identity = identity(&paths);
        let name = "anl://alex/coder";
        let order = signed_order(&identity, "o-hold", name, "hold");
        crate::audit::append(&paths, &order).unwrap();
        set_carrying(
            &paths,
            &by("o-hold", name, NameState::Held),
            &Carried::Signed(identity.sign(&order)),
        )
        .unwrap();
        let before = crate::audit::read_all(&paths).unwrap().len();
        replace(
            &paths,
            &by("o-kill", name, NameState::Killed),
            None,
            Over::NotLower,
        )
        .unwrap();
        assert_eq!(crate::audit::read_all(&paths).unwrap().len(), before);
        fs::remove_dir_all(&paths.state).unwrap();
    }

    /// D-281 (b): no writer replaces a latch with a lower one: `held` over
    /// `killed`, `severed` or `halting` is not written. Equal or higher is.
    #[test]
    fn no_writer_replaces_a_latch_with_a_lower_one() {
        let paths = temp_paths("d281b");
        let name = "anl://alex/coder";
        for higher in [NameState::Killed, NameState::Severed, NameState::Halting] {
            set(&paths, &by("o-high", name, higher)).unwrap();
            let wrote = replace(
                &paths,
                &by("o-low", name, NameState::Held),
                None,
                Over::NotLower,
            )
            .unwrap();
            assert_eq!(
                wrote,
                Replaced::Kept(by("o-high", name, higher)),
                "{higher:?}"
            );
            assert_eq!(blocking(&paths, name).unwrap().unwrap().order, "o-high");
        }
        set(&paths, &by("o-halt", name, NameState::Halting)).unwrap();
        let wrote = replace(
            &paths,
            &by("o-held", name, NameState::Held),
            None,
            Over::NotLower,
        )
        .unwrap();
        assert!(matches!(wrote, Replaced::Kept(_)));
        for (low, high) in [
            (NameState::Held, NameState::Held),
            (NameState::Held, NameState::Halting),
            (NameState::Halting, NameState::Killed),
            (NameState::Killed, NameState::Severed),
            (NameState::Severed, NameState::Killed),
        ] {
            set(&paths, &by("o-was", name, low)).unwrap();
            let wrote = replace(&paths, &by("o-new", name, high), None, Over::NotLower).unwrap();
            assert_eq!(wrote, Replaced::Written, "{high:?} over {low:?}");
            assert_eq!(blocking(&paths, name).unwrap().unwrap().state, high);
        }
        fs::remove_dir_all(&paths.state).unwrap();
    }

    /// A writer that checked that no latch was on its name writes none over
    /// one written since (`vf killhook halt`, row 5).
    #[test]
    fn a_writer_that_found_no_latch_writes_none_over_one_written_since() {
        let paths = temp_paths("d281nothing");
        let name = "anl://alex/coder";
        set(&paths, &by("o-was", name, NameState::Held)).unwrap();
        let wrote = replace(
            &paths,
            &by("o-halt", name, NameState::Halting),
            None,
            Over::Nothing,
        )
        .unwrap();
        assert_eq!(wrote, Replaced::Kept(by("o-was", name, NameState::Held)));
        let other = "anl://alex/other";
        let wrote = replace(
            &paths,
            &by("o-halt", other, NameState::Halting),
            None,
            Over::Nothing,
        )
        .unwrap();
        assert_eq!(wrote, Replaced::Written);
        fs::remove_dir_all(&paths.state).unwrap();
    }

    /// D-281 (a): when the log will not take the carried order, the latch
    /// is not replaced, and the writer is told.
    #[test]
    fn a_latch_is_not_replaced_when_the_log_will_not_take_its_order() {
        use std::os::unix::fs::PermissionsExt;
        // SAFETY: geteuid takes no arguments.
        if unsafe { libc::geteuid() } == 0 {
            eprintln!("skipped: root can write a file of mode 0400");
            return;
        }
        let paths = temp_paths("d281refused");
        let identity = identity(&paths);
        let name = "anl://alex/coder";
        crate::audit::append(&paths, &json!({ "type": "note" })).unwrap();
        let hold = identity.sign(&signed_order(&identity, "o-hold", name, "hold"));
        set_carrying(
            &paths,
            &by("o-hold", name, NameState::Held),
            &Carried::Signed(hold),
        )
        .unwrap();
        fs::set_permissions(paths.audit(), fs::Permissions::from_mode(0o400)).unwrap();
        let wrote = replace(
            &paths,
            &by("o-kill", name, NameState::Killed),
            None,
            Over::NotLower,
        );
        fs::set_permissions(paths.audit(), fs::Permissions::from_mode(0o600)).unwrap();
        assert!(wrote.is_err(), "{wrote:?}");
        assert_eq!(blocking(&paths, name).unwrap().unwrap().order, "o-hold");
        assert_eq!(orders_with(&paths, "o-hold"), 0);
        fs::remove_dir_all(&paths.state).unwrap();
    }

    /// A writer's own order is written once: not again when the log holds
    /// it, as after another writer repaired it from the latch.
    #[test]
    fn log_once_writes_an_order_the_log_does_not_hold_and_only_that() {
        let paths = temp_paths("d281once");
        let order = json!({ "type": "order", "id": "o-1" });
        let note = json!({ "type": "jws", "record": "o-1" });
        assert!(log_once(
            &paths,
            "anl://alex/coder",
            "o-1",
            &[order.clone(), note.clone()]
        )
        .unwrap());
        assert!(!log_once(&paths, "anl://alex/coder", "o-1", &[order, note]).unwrap());
        assert_eq!(orders_with(&paths, "o-1"), 1);
        assert_eq!(entries(&paths, "jws").len(), 1);
        fs::remove_dir_all(&paths.state).unwrap();
    }

    /// D-281 in a race (rows 3 and 5): eight writers replace one name's
    /// latch at once, each carrying an order of its own the log does not
    /// hold. Every order a replaced latch carried is logged exactly once,
    /// and only the last latch's is not.
    #[test]
    fn writers_of_one_name_at_once_log_each_replaced_order_once() {
        let paths = temp_paths("d281race");
        let identity = identity(&paths);
        let name = "anl://alex/coder";
        let first = identity.sign(&signed_order(&identity, "o-first", name, "kill"));
        set_carrying(
            &paths,
            &by("o-first", name, NameState::Killed),
            &Carried::Signed(first),
        )
        .unwrap();
        let ids: Vec<String> = (0..8).map(|i| format!("o-w{i}")).collect();
        std::thread::scope(|scope| {
            for id in &ids {
                let (paths, identity) = (&paths, &identity);
                scope.spawn(move || {
                    let jws = identity.sign(&signed_order(identity, id, name, "kill"));
                    replace(
                        paths,
                        &by(id, name, NameState::Killed),
                        Some(&Carried::Signed(jws)),
                        Over::NotLower,
                    )
                    .unwrap();
                });
            }
        });
        let last = blocking(&paths, name).unwrap().unwrap().order;
        for id in ids.iter().map(String::as_str).chain(["o-first"]) {
            let want = usize::from(id != last);
            assert_eq!(orders_with(&paths, id), want, "{id}, last {last}");
        }
        assert_eq!(entries(&paths, "order_repaired").len(), 8);
        fs::remove_dir_all(&paths.state).unwrap();
    }
    /// A lock on a name that another process holds and does not let go of,
    /// as an observed run's agent could, which reaches the state directory,
    /// delays a writer by two seconds at most. The writer then goes on
    /// without it, so a kill is never stopped by it (D-281).
    #[test]
    fn a_writer_waits_for_a_lock_held_elsewhere_two_seconds_at_most() {
        use std::os::unix::io::AsRawFd;
        use std::time::{Duration, Instant};
        let paths = temp_paths("d281held");
        let name = "anl://alex/coder";
        let held = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(file_for(&paths, name).with_extension("lock"))
            .unwrap();
        // SAFETY: the descriptor is open for as long as `held` is.
        assert_eq!(unsafe { libc::flock(held.as_raw_fd(), libc::LOCK_EX) }, 0);
        let (send, receive) = std::sync::mpsc::channel();
        let writer = {
            let paths = paths.clone();
            std::thread::spawn(move || {
                let began = Instant::now();
                let wrote = replace(
                    &paths,
                    &by("o-kill", name, NameState::Killed),
                    None,
                    Over::NotLower,
                );
                let _ = send.send((began.elapsed(), wrote.ok()));
            })
        };
        let got = receive.recv_timeout(Duration::from_secs(5));
        drop(held);
        let _ = writer.join();
        let (took, wrote) = got.expect("the writer waited more than five seconds for the lock");
        assert_eq!(wrote, Some(Replaced::Written));
        assert!(took < Duration::from_secs(4), "{took:?}");
        assert_eq!(blocking(&paths, name).unwrap().unwrap().order, "o-kill");
        fs::remove_dir_all(&paths.state).unwrap();
    }

    // ---- D-283: a kill is never stopped by the log ----

    /// Holds the lock on `name` from this process, as a writer that stopped
    /// would, until the returned file is dropped.
    fn hold_lock(paths: &Paths, name: &str) -> fs::File {
        use std::os::unix::io::AsRawFd;
        let held = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(file_for(paths, name).with_extension("lock"))
            .unwrap();
        // SAFETY: the descriptor is open for as long as `held` is.
        assert_eq!(unsafe { libc::flock(held.as_raw_fd(), libc::LOCK_EX) }, 0);
        held
    }

    fn not_root() -> bool {
        // SAFETY: geteuid takes no arguments.
        let root = unsafe { libc::geteuid() } == 0;
        if root {
            eprintln!("skipped: root can write a file of mode 0400");
        }
        !root
    }

    /// A held latch carrying a signed hold the log does not hold, and the
    /// log made unwritable: returns the hold's JWS.
    fn unlogged_hold_and_a_refusing_log(paths: &Paths, name: &str) -> String {
        use std::os::unix::fs::PermissionsExt;
        let identity = identity(paths);
        crate::audit::append(paths, &json!({ "type": "note" })).unwrap();
        let hold = identity.sign(&signed_order(&identity, "o-hold", name, "hold"));
        set_carrying(
            paths,
            &by("o-hold", name, NameState::Held),
            &Carried::Signed(hold.clone()),
        )
        .unwrap();
        fs::set_permissions(paths.audit(), fs::Permissions::from_mode(0o400)).unwrap();
        hold
    }

    fn log_writable(paths: &Paths) {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(paths.audit(), fs::Permissions::from_mode(0o600)).unwrap();
    }

    /// D-283: a kill's latch replaces one whose order the log will not take.
    /// That latch is set aside, as it was, carrying its order; `list` and
    /// the per-name readers (D-260) do not read it, and `set_aside` does.
    #[test]
    fn a_kill_sets_aside_a_latch_whose_order_the_log_will_not_take() {
        if !not_root() {
            return;
        }
        let paths = temp_paths("d283aside");
        let name = "anl://alex/coder";
        let hold = unlogged_hold_and_a_refusing_log(&paths, name);
        let wrote = replace_setting_aside(&paths, &by("o-kill", name, NameState::Killed), None);
        log_writable(&paths);
        assert_eq!(
            wrote.unwrap(),
            Replaced::SetAside(by("o-hold", name, NameState::Held))
        );
        assert_eq!(blocking(&paths, name).unwrap().unwrap().order, "o-kill");
        assert_eq!(list(&paths).unwrap().len(), 1);
        assert_eq!(covering(&paths, name).unwrap().len(), 1);
        let aside = set_aside(&paths).unwrap();
        assert_eq!(aside.len(), 1, "{aside:?}");
        assert_eq!(aside[0].latch, by("o-hold", name, NameState::Held));
        assert_eq!(aside[0].by, "o-kill");
        let file: Value = serde_json::from_slice(&fs::read(&aside[0].path).unwrap()).unwrap();
        assert_eq!(file["jws"], hold.as_str(), "{file}");
        assert_eq!(orders_with(&paths, "o-hold"), 0);
        fs::remove_dir_all(&paths.state).unwrap();
    }

    /// D-283: `repair` writes a set-aside latch's order as it writes any
    /// latch's, then removes the set-aside file.
    #[test]
    fn repair_writes_a_set_aside_latchs_order_and_removes_it() {
        if !not_root() {
            return;
        }
        let paths = temp_paths("d283repair");
        let name = "anl://alex/coder";
        unlogged_hold_and_a_refusing_log(&paths, name);
        replace_setting_aside(&paths, &by("o-kill", name, NameState::Killed), None).unwrap();
        log_writable(&paths);
        assert_eq!(repair_set_aside(&paths, name).unwrap(), 1);
        assert_eq!(orders_with(&paths, "o-hold"), 1);
        let repaired = entries(&paths, "order_repaired");
        assert_eq!(repaired.len(), 1, "{repaired:?}");
        assert_eq!(repaired[0]["order"], "o-hold");
        assert_eq!(repaired[0]["latch"], name);
        assert!(set_aside(&paths).unwrap().is_empty());
        assert_eq!(repair_set_aside(&paths, name).unwrap(), 0);
        assert_eq!(orders_with(&paths, "o-hold"), 1);
        fs::remove_dir_all(&paths.state).unwrap();
    }

    /// D-283 with D-281 (c): a set-aside latch whose order fails `repair`'s
    /// checks is not logged as an order: an entry `latch_replaced` names it
    /// and the kill that set it aside, and the file is removed.
    #[test]
    fn a_set_aside_latch_whose_order_fails_the_checks_is_named_and_removed() {
        use std::os::unix::fs::PermissionsExt;
        if !not_root() {
            return;
        }
        let paths = temp_paths("d283refused");
        let name = "anl://alex/coder";
        crate::audit::append(&paths, &json!({ "type": "note" })).unwrap();
        set(&paths, &by("o-bare", name, NameState::Held)).unwrap();
        fs::set_permissions(paths.audit(), fs::Permissions::from_mode(0o400)).unwrap();
        let wrote = replace_setting_aside(&paths, &by("o-kill", name, NameState::Killed), None);
        log_writable(&paths);
        assert!(matches!(wrote, Ok(Replaced::SetAside(_))), "{wrote:?}");
        assert_eq!(repair_set_aside(&paths, name).unwrap(), 1);
        assert_eq!(orders_with(&paths, "o-bare"), 0);
        let named = entries(&paths, "latch_replaced");
        assert_eq!(named.len(), 1, "{named:?}");
        assert_eq!(named[0]["latch"], name);
        assert_eq!(named[0]["latch_state"], "held");
        assert_eq!(named[0]["order"], "o-bare");
        assert_eq!(named[0]["replaced_by"], "o-kill");
        assert!(set_aside(&paths).unwrap().is_empty());
        fs::remove_dir_all(&paths.state).unwrap();
    }

    /// D-284: a writer of a latch lower than a kill's, a hold or a halt,
    /// that has waited for a lock held elsewhere writes no latch.
    #[test]
    fn a_lower_writer_writes_no_latch_after_waiting_for_the_lock() {
        let paths = temp_paths("d284lower");
        let name = "anl://alex/coder";
        let held = hold_lock(&paths, name);
        let began = std::time::Instant::now();
        let hold = replace(
            &paths,
            &by("o-hold", name, NameState::Held),
            None,
            Over::NotLower,
        );
        let halt = replace(
            &paths,
            &by("o-halt", name, NameState::Halting),
            None,
            Over::Nothing,
        );
        drop(held);
        assert_eq!(hold.unwrap(), Replaced::Busy);
        assert_eq!(halt.unwrap(), Replaced::Busy);
        assert!(began.elapsed() < std::time::Duration::from_secs(6));
        assert!(blocking(&paths, name).unwrap().is_none());
        fs::remove_dir_all(&paths.state).unwrap();
    }

    /// D-284: a writer of a kill's latch that has waited for the lock writes
    /// its latch, and an entry `latch_unlocked` says it wrote without it.
    #[test]
    fn a_kill_level_writer_that_went_on_without_the_lock_says_so_in_the_log() {
        let paths = temp_paths("d284kill");
        let name = "anl://alex/coder";
        let held = hold_lock(&paths, name);
        let wrote = replace(
            &paths,
            &by("o-kill", name, NameState::Killed),
            None,
            Over::NotLower,
        );
        drop(held);
        assert_eq!(wrote.unwrap(), Replaced::Written);
        assert_eq!(blocking(&paths, name).unwrap().unwrap().order, "o-kill");
        let unlocked = entries(&paths, "latch_unlocked");
        assert_eq!(unlocked.len(), 1, "{unlocked:?}");
        assert_eq!(unlocked[0]["latch"], name);
        assert_eq!(unlocked[0]["order"], "o-kill");
        assert_eq!(unlocked[0]["latch_state"], "killed");
        assert!(unlocked[0]["waited_ms"]
            .as_u64()
            .is_some_and(|ms| ms >= 2000));
        fs::remove_dir_all(&paths.state).unwrap();
    }
}
