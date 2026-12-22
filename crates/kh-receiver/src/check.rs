//! The receiving system's side of the commit check (draft Sections 8.5 and
//! 8.6; `docs/COMMIT-CHECK.md`, part 5): asking at a step until a go or an
//! abort, the go validity, the wait limit and the tries, checking at the
//! last step before the effect, and sending one outcome.
//!
//! It is `kh-receiver`'s own check loop, made public so that
//! `kh-mcp-receiver` uses it rather than a copy (the owner, 21 December
//! 2026, on D-198). The two receivers differ only where a caller says so:
//! what each event is written with, whether the caller may cancel a call
//! (MCP cancellation; never in `kh-receiver`), how the effect is carried
//! out, and the name their log lines begin with.

use std::thread;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::config::{CheckAddress, Times};
use crate::http;
use crate::time;
use crate::wire::{self, CallToken, Verdict, WardenKey};

/// A check that ended in an abort: the Warden's reason, 21 at the wait
/// limit, or 24 when no try was answered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Aborted(pub u8);

/// Writes one event of a call to the receiver's event log: its name, and
/// the fields beside the call's own (D-158).
pub type Events<'a> = &'a dyn Fn(&str, Value);

/// What the check needs: the Warden's key, the check address, the times,
/// and the name the receiver's log lines begin with.
pub struct Checker {
    pub key: WardenKey,
    pub check: CheckAddress,
    pub times: Times,
    program: &'static str,
}

impl Checker {
    pub fn new(key: WardenKey, check: CheckAddress, times: Times, program: &'static str) -> Self {
        Checker {
            key,
            check,
            times,
            program,
        }
    }

    /// Writes one line to standard error, as `<program>: <message>`.
    pub fn log(&self, message: &str) {
        eprintln!("{}: {message}", self.program);
    }

    /// Checks at `step`, the last before the effect, and carries the effect
    /// out with `append` within the go validity of a go; `append` returns
    /// None when the go ran out first, and the go is asked for again at the
    /// same step (D-84).
    pub fn commit<F: From<Aborted>>(
        &self,
        token: &CallToken,
        step: u64,
        first_check: &mut Option<Instant>,
        events: Events<'_>,
        cancelled: &dyn Fn() -> Option<F>,
        append: &dyn Fn(Instant) -> Option<F>,
    ) -> F {
        loop {
            match self.obtain_go(token, step, first_check, events, cancelled) {
                Err(finish) => return finish,
                Ok(valid_until) => {
                    if let Some(finish) = append(valid_until) {
                        return finish;
                    }
                    self.log(&format!("call {}: the go ran out; asking again", token.id));
                }
            }
        }
    }

    /// Asks at `step` until a go, which it returns with the instant it stops
    /// being valid, or an abort, with its reason: the Warden's, 21 at the
    /// wait limit, or 24 when no try is answered. Before each try it asks
    /// `cancelled`, and ends with what that gives, if anything.
    pub fn obtain_go<F: From<Aborted>>(
        &self,
        token: &CallToken,
        step: u64,
        first_check: &mut Option<Instant>,
        events: Events<'_>,
        cancelled: &dyn Fn() -> Option<F>,
    ) -> Result<Instant, F> {
        let body = wire::check_body(&token.jws, step);
        let limit = Duration::from_millis(self.times.wait_limit_ms);
        loop {
            let first = *first_check.get_or_insert_with(Instant::now);
            let mut answered = None;
            for attempt in 1..=self.times.tries {
                if let Some(finish) = cancelled() {
                    return Err(finish);
                }
                events("check", json!({ "step": step, "try": attempt }));
                match self.ask(&token.id, step, &body) {
                    Ok(answer) => {
                        let verdict = match answer.0 {
                            Verdict::Go => json!({ "step": step, "verdict": "go" }),
                            Verdict::Wait => json!({ "step": step, "verdict": "wait" }),
                            Verdict::Abort(reason) => {
                                json!({ "step": step, "verdict": "abort", "reason": reason })
                            }
                        };
                        events("verdict", verdict);
                        answered = Some(answer);
                        break;
                    }
                    Err(e) => {
                        self.log(&format!(
                            "call {} step {step}: try {attempt} unanswered: {e}",
                            token.id
                        ));
                        events(
                            "unanswered",
                            json!({ "step": step, "try": attempt, "error": e }),
                        );
                    }
                }
            }
            match answered {
                None => return Err(Aborted(24).into()),
                Some((Verdict::Go, valid_until)) => return Ok(valid_until),
                Some((Verdict::Abort(reason), _)) => return Err(Aborted(reason).into()),
                Some((Verdict::Wait, _)) => {
                    let waited = first.elapsed();
                    if waited >= limit {
                        return Err(Aborted(21).into());
                    }
                    let recheck = Duration::from_millis(self.times.recheck_ms);
                    thread::sleep(recheck.min(limit - waited));
                    if first.elapsed() >= limit {
                        return Err(Aborted(21).into());
                    }
                }
            }
        }
    }

    /// One try: sends the check and verifies the verdict (D-72, D-74). A
    /// verdict that does not verify is no answer.
    pub fn ask(&self, call_id: &str, step: u64, body: &str) -> Result<(Verdict, Instant), String> {
        let timeout = Duration::from_millis(self.times.answer_timeout_ms);
        let (status, answer) = http::post_json(self.check.addr, &self.check.path, body, timeout)?;
        let arrived = Instant::now();
        let arrived_ms = time::now_ms();
        if status != 200 {
            return Err(format!("status {status}"));
        }
        let jws = std::str::from_utf8(&answer).map_err(|_| "the answer is not text")?;
        let validity = self.times.go_validity_ms;
        let verified = wire::verify_verdict(
            jws.trim(),
            &self.key,
            call_id,
            step,
            body,
            arrived_ms,
            validity,
        )?;
        let left = validity.saturating_sub(u64::try_from(verified.age_ms).unwrap_or(u64::MAX));
        Ok((verified.verdict, arrived + Duration::from_millis(left)))
    }

    /// Sends one outcome to the check address, trying as for a check. If
    /// none is acknowledged, the Warden records the call as unknown.
    pub fn send_outcome(&self, token: &CallToken, code: u8, at: &str) {
        let body = wire::outcome_body(&token.jws, code, at);
        let timeout = Duration::from_millis(self.times.answer_timeout_ms);
        for attempt in 1..=self.times.tries {
            match http::post_json(self.check.addr, &self.check.path, &body, timeout) {
                Ok((204, _)) => return,
                Ok((status, _)) => self.log(&format!(
                    "call {}: outcome try {attempt}: status {status}",
                    token.id
                )),
                Err(e) => self.log(&format!("call {}: outcome try {attempt}: {e}", token.id)),
            }
        }
        self.log(&format!(
            "call {}: the outcome was not acknowledged",
            token.id
        ));
    }
}
