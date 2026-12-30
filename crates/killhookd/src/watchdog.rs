//! The watchdog of the draft's Section 6.4, as the anchor runs it (item X,
//! track X7, `docs/WATCHDOG.md`, D-230 to D-239).
//!
//! The run's supervisor is its Warden. It beats to its anchor every third of
//! the interval, over the pipe or socket the anchor already holds (D-232).
//! The anchor's timer counts the supervisor's silence, less the time the
//! anchor itself did not run (`anchor::Silence`), and when the silence
//! reaches the interval it applies the level chosen in advance (D-234): a
//! hold or a kill, by an order the Warden key signs (D-235). It latches the
//! run first, carrying the signed order, then logs the order and
//! `order_applied` by `anchor`, then takes item U's hold or kill route and
//! reports, `severed`.
//!
//! A halt in force on the run, on its own name or on a prefix above it,
//! changes the hold (D-238, part 9.1): the halting latch stays, no
//! `severed` latch is written, and at the halt's deadline the anchor
//! escalates the halt itself if the supervisor has not come back. A
//! supervisor that comes back takes over a hold the anchor delivers to it
//! (D-236), except on a halting run, which the anchor leaves as it is.
//!
//! A supervisor that is gone is not the watchdog's: the anchor fails the run
//! closed at once, as before (D-231).

use crate::anchor::Silence;
use crate::audit;
use crate::client::{self, Delivery};
use crate::latch::{self, Carried, Latch};
use crate::names;
use crate::paths::Paths;
use crate::sign::Identity;
use crate::unanswered::{self, Stopped};
use crate::util::{now_ms, now_rfc3339, parse_rfc3339, rfc3339};
use killhook_proto::{Level, NameState, PROTOCOL_VERSION};
use serde_json::{json, Value};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

/// How long the watchdog's order stays valid (D-235): a supervisor that
/// comes back within a day can still accept it.
const ORDER_LIFETIME_MS: u64 = 24 * 60 * 60 * 1000;
/// D-97's timeouts, for delivering the hold when contact is restored.
const RECEIVED_TIMEOUT: Duration = Duration::from_secs(2);
const REPLY_TIMEOUT: Duration = Duration::from_secs(15);

/// The watchdog of one run.
pub struct Config {
    /// The timer's length (D-233).
    pub interval: Duration,
    /// `hold` or `kill` (D-234).
    pub level: Level,
    /// For tests only: each wake of the timer comes this much later
    /// (`KILLHOOK_TEST_ANCHOR_WAKE_DELAY_MS`, part 3.5).
    pub wake_delay: Duration,
    /// The Warden key, loaded when the run starts (part 6.1).
    pub key: Identity,
}

impl Config {
    /// How often the timer wakes: 250 ms, or a tenth of the interval if that
    /// is shorter (part 3.4).
    pub fn period(&self) -> Duration {
        (self.interval / 10).min(Duration::from_millis(250))
    }
}

#[derive(Default)]
struct State {
    /// A beat came since the timer last looked.
    beat: bool,
    /// The supervisor's channel closed, or it said `finished`.
    ended: bool,
    /// The watchdog has begun to end the run itself: the anchor's main
    /// thread must not fail it closed again.
    killing: bool,
    /// The watchdog has ended the run and reported.
    done: bool,
}

/// What the anchor's reader of the supervisor's channel and the timer
/// share.
#[derive(Clone)]
pub struct Watch(Arc<(Mutex<State>, Condvar)>);

impl Watch {
    fn new() -> Watch {
        Watch(Arc::new((Mutex::new(State::default()), Condvar::new())))
    }

    /// The supervisor beat.
    pub fn beat(&self) {
        self.0 .0.lock().unwrap().beat = true;
    }

    /// The supervisor's channel ended: the timer stops.
    pub fn end(&self) {
        self.0 .0.lock().unwrap().ended = true;
    }

    /// Whether the watchdog has begun to end the run itself.
    pub fn killing(&self) -> bool {
        self.0 .0.lock().unwrap().killing
    }

    /// Waits, for a minute at most, until the watchdog has ended the run and
    /// reported.
    pub fn wait_done(&self) {
        let (lock, done) = &*self.0;
        let state = lock.lock().unwrap();
        let _ = done
            .wait_timeout_while(state, Duration::from_secs(60), |state| !state.done)
            .unwrap();
    }

    fn set_killing(&self) {
        self.0 .0.lock().unwrap().killing = true;
    }

    fn set_done(&self) {
        let (lock, done) = &*self.0;
        lock.lock().unwrap().done = true;
        done.notify_all();
    }

    /// Whether a beat came since the last look, and whether the channel
    /// ended.
    fn take(&self) -> (bool, bool) {
        let mut state = self.0 .0.lock().unwrap();
        (std::mem::take(&mut state.beat), state.ended)
    }
}

/// Owned copies of what the anchor stands above.
struct Context {
    paths: Paths,
    name: String,
    run_id: String,
    /// The run's systemd unit, in systemd mode (D-60).
    unit: Option<String>,
    config: Arc<Config>,
    watch: Watch,
}

/// Starts the timer of the run `name`, and returns what its reader
/// shares with it.
pub fn start(
    paths: &Paths,
    name: &str,
    run_id: &str,
    unit: Option<String>,
    config: Arc<Config>,
) -> Watch {
    let watch = Watch::new();
    let context = Context {
        paths: paths.clone(),
        name: name.to_string(),
        run_id: run_id.to_string(),
        unit,
        config,
        watch: watch.clone(),
    };
    thread::spawn(move || timer(context));
    watch
}

/// A halt in force on the run, on its name or on a prefix above it, and
/// its deadline (part 9.1): from the halt's order in the log or, until the
/// log holds it, from the signed order the halting latch carries
/// (D-268). A halt with no deadline found counts as past it (D-177).
#[derive(Clone)]
struct HaltInForce {
    latch: Latch,
    deadline_ms: u64,
    deadline: String,
    jws: Option<String>,
}

fn halt_in_force(paths: &Paths, name: &str) -> Option<HaltInForce> {
    let latch = latch::covering(paths, name)
        .ok()?
        .into_iter()
        .find(|latch| latch.state == NameState::Halting)?;
    let jws = match latch::carried(paths, &latch.name) {
        Some(Carried::Signed(jws)) => Some(jws),
        _ => None,
    };
    let logged = audit::read_all(paths).ok().and_then(|entries| {
        entries
            .into_iter()
            .find(|entry| entry["type"] == "order" && entry["id"] == latch.order.as_str())
            .and_then(|order| order["deadline"].as_str().map(str::to_string))
    });
    let deadline_ms = logged
        .as_deref()
        .and_then(parse_rfc3339)
        .or_else(|| latch::carried_halt_deadline(paths, &latch))
        .unwrap_or(0);
    Some(HaltInForce {
        deadline: logged.unwrap_or_else(|| rfc3339(deadline_ms)),
        deadline_ms,
        latch,
        jws,
    })
}

/// The watchdog's hold in force, until contact is restored.
struct Fired {
    id: String,
    jws: String,
    /// The halt in force when it was applied, if any: the anchor escalates
    /// it at its deadline unless the supervisor comes back first.
    halt: Option<HaltInForce>,
}

fn timer(context: Context) {
    let period = context.config.period();
    let mut silence = Silence::new(period);
    let mut last = Instant::now();
    let mut fired: Option<Fired> = None;
    loop {
        thread::sleep(period + context.config.wake_delay);
        let now = Instant::now();
        let since = now.duration_since(last);
        last = now;
        let (beat, ended) = context.watch.take();
        if ended {
            return;
        }
        if beat {
            silence.beat();
            if let Some(fired) = fired.take() {
                restored(&context, &fired);
            }
            continue;
        }
        silence.wake(since);
        if let Some(Fired {
            halt: Some(halt), ..
        }) = &fired
        {
            // The supervisor has not come back by the halt's deadline: the
            // anchor escalates the halt in its place (part 9.1).
            if now_ms() >= halt.deadline_ms {
                let halt = halt.clone();
                escalate(&context, &halt);
                return;
            }
            continue;
        }
        if fired.is_some() || silence.counted() < context.config.interval {
            continue;
        }
        let halt = halt_in_force(&context.paths, &context.name);
        match (context.config.level, halt) {
            (Level::Kill, _) => {
                kill(&context);
                return;
            }
            // Expiry after the deadline: the halt is escalated under its
            // own order, and the watchdog issues none (part 9.1).
            (_, Some(halt)) if now_ms() >= halt.deadline_ms => {
                escalate(&context, &halt);
                return;
            }
            (_, halt) => fired = Some(hold(&context, halt)),
        }
    }
}

fn reporter() -> String {
    format!("anchor@pid:{}", std::process::id())
}

/// The run's record, which item U's routes find its processes from.
fn find_run(context: &Context) -> Option<client::Run> {
    client::list_runs(&context.paths)
        .ok()?
        .into_iter()
        .find(|run| run.run_id == context.run_id)
}

fn interval_text(config: &Config) -> String {
    let ms = config.interval.as_millis();
    if ms.is_multiple_of(1000) {
        format!("{} s", ms / 1000)
    } else {
        format!("{ms} ms")
    }
}

/// Signs the watchdog's order, latches the run `severed` carrying it unless
/// `latched` is false, then logs it with its `jws` entry and
/// `order_applied` by `anchor` (part 6.1, steps 1 to 4). A log that will not
/// take it stops nothing: the level is applied all the same, and the
/// anchor says so (open point 5 of the first revision). Returns the order's
/// id and its JWS.
fn issue(context: &Context, level: Level, latched: bool) -> (String, String) {
    let reason = format!(
        "watchdog: no word from the supervisor for {} ms",
        context.config.interval.as_millis()
    );
    issue_order(
        &context.paths,
        &context.name,
        &context.config.key,
        level,
        &reason,
        latched,
        "anchor",
    )
}

/// `issue`, for any writer: the anchor, or the service's stop command when
/// systemd's watchdog ended the run (D-239), each named in `applied_by`.
fn issue_order(
    paths: &Paths,
    name: &str,
    key: &Identity,
    level: Level,
    reason: &str,
    latched: bool,
    applied_by: &str,
) -> (String, String) {
    let issued_ms = now_ms();
    let id = names::new_record_id("o");
    let order = json!({
        "type": "order",
        "v": PROTOCOL_VERSION,
        "id": id,
        "target": name,
        "level": level.as_str(),
        "reason": reason,
        "issued_by": { "type": "warden", "id": key.kid },
        "issued_at": rfc3339(issued_ms),
        "expires_at": rfc3339(issued_ms + ORDER_LIFETIME_MS),
        "epoch": issued_ms,
        "require": "confirmed",
    });
    let jws = key.sign(&order);
    if latched {
        // Over a latch whose order the log will not take too: it is set
        // aside for `repair`, and the watchdog's latch is written (D-283).
        // `severed` stands with a kill's latches, so the lock on the name
        // does not stop it either (D-284).
        let written = latch::replace_setting_aside(
            paths,
            &Latch {
                name: name.to_string(),
                state: NameState::Severed,
                order: id.clone(),
                reason: reason.to_string(),
                at: rfc3339(issued_ms),
            },
            Some(&Carried::Signed(jws.clone())),
        );
        match written {
            Ok(latch::Replaced::Written | latch::Replaced::SetAside(_)) => {}
            Ok(latch::Replaced::Kept(kept)) => eprintln!(
                "killhook: {name}: the name stays latched {} by order {}, which is higher than the watchdog's order {id}",
                kept.state.as_str(),
                kept.order
            ),
            Ok(latch::Replaced::Busy) => {}
            Err(e) => eprintln!(
                "killhook: {name}: the watchdog's order {id} could not be latched ({e}); the watchdog applies it all the same"
            ),
        }
    }
    // For tests only, between the latch and the log (D-257, part 6.1).
    crate::pause::between_writes();
    let entries = [
        order.clone(),
        json!({ "type": "jws", "record": id, "kid": key.kid, "jws": jws }),
    ];
    match latch::log_once(paths, name, &id, &entries) {
        Ok(_) => {
            let _ = audit::append(
                paths,
                &json!({
                    "type": "order_applied",
                    "order": id,
                    "name": name,
                    "level": level.as_str(),
                    "applied_by": applied_by,
                    "at": now_rfc3339(),
                }),
            );
        }
        Err(e) if latched => eprintln!(
            "killhook: {name}: the watchdog's order {id} is not in the audit log ({e}); the watchdog applies it all the same. `vf killhook repair {name}` writes it there from the latch"
        ),
        Err(e) => eprintln!(
            "killhook: {name}: the watchdog's order {id} is not in the audit log ({e}), and the halt's latch carries it not; the watchdog applies it all the same"
        ),
    }
    (id, jws)
}

/// The watchdog's hold (part 6.1, step 5): item U's hold route, from the
/// anchor, and one report. On a halting run no latch is written.
fn hold(context: &Context, halt: Option<HaltInForce>) -> Fired {
    let (id, jws) = issue(context, Level::Hold, halt.is_none());
    let left = match find_run(context) {
        Some(run) => {
            let stopped = unanswered::freeze_now(&run);
            unanswered::write_report(&context.paths, &run, &id, &stopped, &reporter());
            stopped.left
        }
        None => 0,
    };
    let name = &context.name;
    let interval = interval_text(&context.config);
    match &halt {
        None => eprintln!(
            "killhook: {name}: its supervisor has not answered for {interval}; the watchdog held the run (order {id}){}; the name is latched as severed. If the supervisor comes back it takes over the hold. To end the run: violetfish killhook kill {name}",
            stopped_text(left)
        ),
        Some(halt) => eprintln!(
            "killhook: {name}: its supervisor has not answered for {interval}; the watchdog held the run (order {id}){}. Halt {} stays in force, and its latch decides until its deadline, {}, when the run is killed. To end it now: violetfish killhook kill {name}",
            stopped_text(left),
            halt.latch.order,
            halt.deadline
        ),
    }
    Fired { id, jws, halt }
}

fn stopped_text(left: usize) -> String {
    if left == 0 {
        String::new()
    } else {
        format!(", {left} process(es) not stopped")
    }
}

/// Ends the run for `order`, as item U's kill route does, from the anchor:
/// the supervisor and every process of the run at once (part 6.1).
fn end_run(context: &Context) -> Option<(client::Run, Stopped)> {
    context.watch.set_killing();
    // In systemd mode the service's stop command must not record the
    // supervisor as lost: it is the watchdog that kills it (one order and
    // one report, part 6.1).
    if context.unit.is_some() {
        let _ = std::fs::remove_file(crate::anchor::live_marker(&context.paths, &context.run_id));
    }
    let run = find_run(context)?;
    let stopped = unanswered::kill_now(&run);
    Some((run, stopped))
}

/// What a run the watchdog ended leaves: its record and socket belong to a
/// supervisor that is gone.
fn ended(context: &Context) {
    let _ = std::fs::remove_file(context.paths.run_record(&context.run_id));
    let _ = std::fs::remove_file(context.paths.run_socket(&context.run_id));
    context.watch.set_done();
}

/// The watchdog's kill (part 6.1): one order, one report.
fn kill(context: &Context) {
    let (id, _) = issue(context, Level::Kill, true);
    let name = &context.name;
    let interval = interval_text(&context.config);
    match end_run(context) {
        Some((run, stopped)) => {
            unanswered::write_report(&context.paths, &run, &id, &stopped, &reporter());
            eprintln!(
                "killhook: {name}: its supervisor has not answered for {interval}; the watchdog killed the run (order {id}): {} process(es) ended, {} left; the name is latched as severed. Reset it with: violetfish killhook reset {name} --reason <text>",
                stopped.items.len(),
                stopped.left
            );
        }
        None => eprintln!(
            "killhook: {name}: its supervisor has not answered for {interval}, and the watchdog's kill (order {id}) found no record of the run to end it by"
        ),
    }
    ended(context);
}

/// systemd's own watchdog ended the run (D-239, part 10): the beats
/// stopped and the anchor did not act, so the user manager killed the
/// service's control group, and its stop command records it here as the
/// anchor would have (part 6.1): the `severed` latch carrying the order the
/// Warden key signs, the order with its `logged` and `jws` entries,
/// `order_applied` by `stop-command`, then the report, `severed`, by
/// `stop-command@pid:N`. The control group was gone before the stop
/// command ran, so the report has no items and no residual, as the stop
/// command's report for a lost supervisor (D-60).
pub fn backstop(paths: &Paths, name: &str, run_id: &str, interval: Duration, key: &Identity) {
    let reason = format!(
        "watchdog: no word from the supervisor for {} ms; systemd's watchdog killed the run's control group",
        (interval + crate::anchor::BACKSTOP_MARGIN).as_millis()
    );
    let (id, _) = issue_order(paths, name, key, Level::Kill, &reason, true, "stop-command");
    let mut report = json!({
        "type": "report",
        "v": PROTOCOL_VERSION,
        "id": names::new_report_id(),
        "order": id,
        "name": name,
        "items": [],
        "residual": [],
        "result": "severed",
        "reported_by": format!("stop-command@pid:{}", std::process::id()),
        "reported_at": now_rfc3339(),
    });
    // The calls the run had released, with the outcomes heard so far, and
    // no wait (D-120).
    if let Some(calls) = crate::calls::report_calls(paths, name, None) {
        report["calls"] = calls;
    }
    let _ = audit::append(paths, &report);
    // The run's record and socket belong to a supervisor that is gone.
    let _ = std::fs::remove_file(paths.run_record(run_id));
    let _ = std::fs::remove_file(paths.run_socket(run_id));
}

/// The anchor's escalation of a halt whose supervisor is silent at its
/// deadline (part 9.1), in the supervisor's order (D-177, D-267): the
/// halt's order in the log, `halt_escalated` by `anchor`, the kill, the
/// latch by the halt's order, then the halt's final report.
fn escalate(context: &Context, halt: &HaltInForce) {
    let paths = &context.paths;
    let name = &context.name;
    let order = halt.latch.order.as_str();
    if !latch::order_logged(paths, order).unwrap_or(true) {
        if let Err(e) = latch::repair(paths, &halt.latch) {
            eprintln!(
                "killhook: {name}: halt {order} is not in the audit log, and could not be written there from its latch ({e})"
            );
        }
    }
    let _ = audit::append(
        paths,
        &json!({
            "type": "halt_escalated",
            "order": order,
            "name": name,
            "deadline": halt.deadline,
            "at": now_rfc3339(),
            "escalated_by": "anchor",
        }),
    );
    let stopped = end_run(context);
    let written = latch::replace_setting_aside(
        paths,
        &Latch {
            name: name.to_string(),
            state: NameState::Severed,
            order: order.to_string(),
            reason: halt.latch.reason.clone(),
            at: now_rfc3339(),
        },
        halt.jws.clone().map(Carried::Signed).as_ref(),
    );
    if let Err(e) = written {
        eprintln!("killhook: {name}: not latched severed by halt {order} ({e})");
    }
    match stopped {
        Some((run, stopped)) => {
            unanswered::write_report(paths, &run, order, &stopped, &reporter());
            eprintln!(
                "killhook: {name}: halt {order} reached its deadline while its supervisor was silent; the anchor escalated it and killed the run: {} process(es) ended, {} left; the name is latched as severed",
                stopped.items.len(),
                stopped.left
            );
        }
        None => eprintln!(
            "killhook: {name}: halt {order} reached its deadline while its supervisor was silent, and the anchor found no record of the run to end it by"
        ),
    }
    ended(context);
}

/// The supervisor beats again after the watchdog's hold (D-236, part 8):
/// the anchor delivers the hold, which the supervisor takes over. Not on a
/// halting run, whose supervisor would refuse a hold (D-178): it finds its
/// halt still in force, and the processes the anchor stopped stay stopped.
fn restored(context: &Context, fired: &Fired) {
    let name = &context.name;
    let id = &fired.id;
    if let Some(halt) = &fired.halt {
        eprintln!(
            "killhook: {name}: contact restored; the watchdog's hold (order {id}) was not delivered, because halt {} is in force: the run stays frozen until the halt's deadline or a kill",
            halt.latch.order
        );
        return;
    }
    let Some(run) = find_run(context) else {
        return;
    };
    let request = json!({ "op": "order", "jws": fired.jws });
    match client::deliver(&run, &request, RECEIVED_TIMEOUT, REPLY_TIMEOUT) {
        Delivery::Answered(reply) if reply["ok"] == true => {
            eprintln!("killhook: {name}: contact restored; the supervisor took over the hold (order {id})")
        }
        Delivery::Answered(reply) => eprintln!(
            "killhook: {name}: contact restored, but the supervisor refused the watchdog's hold (order {id}): {}. The run stays as the watchdog left it, its processes stopped: a reset continues it, and a kill ends it",
            reply["error"].as_str().unwrap_or("no reason given")
        ),
        Delivery::NotReceived(why) | Delivery::NoAnswer(why) => eprintln!(
            "killhook: {name}: the supervisor beat again, but the watchdog's hold (order {id}) could not be delivered ({why}). The run stays as the watchdog left it, its processes stopped"
        ),
    }
}

/// The `frozen_by_watchdog` of a run, as `status` gives it (part 8): the
/// watchdog's hold on the run's name that the anchor applied and no
/// supervisor took over, with nothing after it that ended the hold.
pub fn frozen_by(entries: &[Value], name: &str) -> Option<Value> {
    let mut frozen: Option<(String, Value)> = None;
    for entry in entries {
        match entry["type"].as_str() {
            Some("order_applied")
                if entry["name"] == name
                    && entry["applied_by"] == "anchor"
                    && entry["level"] == "hold" =>
            {
                if let Some(order) = entry["order"].as_str() {
                    frozen = Some((order.to_string(), entry["at"].clone()));
                }
            }
            Some("order_applied") if entry["applied_by"] == "supervisor" => {
                if frozen
                    .as_ref()
                    .is_some_and(|(order, _)| entry["order"] == order.as_str())
                {
                    frozen = None;
                }
            }
            Some("resumed")
                if entry["names"]
                    .as_array()
                    .is_some_and(|names| names.iter().any(|n| n == name)) =>
            {
                frozen = None
            }
            Some("run_ended") if entry["name"] == name => frozen = None,
            _ => {}
        }
    }
    frozen.map(|(order, at)| json!({ "order": order, "at": at }))
}
