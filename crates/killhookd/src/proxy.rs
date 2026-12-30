//! The model proxy: a loopback HTTP server, one per run, that forwards the
//! agent's model calls to the provider and counts them on the way.
//!
//! It is where the two breakers live. Before a call is forwarded the proxy
//! checks the run's budget and whether the agent is repeating itself. A call
//! that fails either check is answered locally, never reaches the provider,
//! and trips a hold on the run. Only a `POST` is a model call; any other
//! request is forwarded uncounted, unless the run is held (D-62).
//!
//! By default the proxy stores no keys: the agent's own authorisation header
//! is passed through. With `--key-env` the proxy holds the key instead: the
//! agent gets a placeholder, and the proxy puts the key in on the way out
//! (D-54). An agent that does not use the base-URL variables is not metered.
//!
//! It is also where a throttle slows a run (item X2, `docs/THROTTLE.md`):
//! with `--throttle-rate` set and a throttle in force, every request waits
//! its turn at the gate, at most a set number wait, and the next is answered
//! 429 (D-180, D-181, D-189).

use crate::decoy::Decoys;
use crate::paths::Paths;
use crate::sign::Identity;
use serde_json::{json, Value};
use std::borrow::Cow;
use std::collections::hash_map::DefaultHasher;
use std::collections::VecDeque;
use std::hash::{Hash, Hasher};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

/// Identical consecutive calls that trip the loop breaker when the operator
/// asks for it without giving a number.
pub const DEFAULT_LOOP_LIMIT: u32 = 3;

const MAX_HEAD: usize = 64 * 1024;
const MAX_REQUEST_BODY: usize = 64 * 1024 * 1024;
/// How much of a non-streamed response is kept to read its usage from.
const MAX_USAGE_BODY: usize = 8 * 1024 * 1024;

/// The providers the proxy forwards to unless told otherwise:
/// (route name, upstream base URL, variable the agent reads).
const DEFAULT_UPSTREAMS: [(&str, &str); 2] = [
    ("anthropic", "https://api.anthropic.com"),
    ("openai", "https://api.openai.com/v1"),
];

/// A limit on what one run may spend on model calls.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Budget {
    /// Number of calls forwarded.
    Calls(u64),
    /// Input plus output tokens reported by the provider.
    Tokens(u64),
    /// US dollars, worked out from a price table.
    Usd(f64),
}

impl Budget {
    /// Parses `40calls`, `250000tok` or `5usd` (also `2.50usd`).
    pub fn parse(text: &str) -> Result<Budget, String> {
        let bad = || format!("`{text}` is not a budget: use <n>calls, <n>tok or <amount>usd");
        if let Some(n) = text.strip_suffix("calls") {
            return n.parse().map(Budget::Calls).map_err(|_| bad());
        }
        if let Some(n) = text.strip_suffix("tok") {
            return n.parse().map(Budget::Tokens).map_err(|_| bad());
        }
        if let Some(n) = text.strip_suffix("usd") {
            return match n.parse::<f64>() {
                Ok(amount) if amount.is_finite() && amount >= 0.0 => Ok(Budget::Usd(amount)),
                _ => Err(bad()),
            };
        }
        Err(bad())
    }

    pub fn describe(&self) -> String {
        match self {
            Budget::Calls(n) => format!("{n} calls"),
            Budget::Tokens(n) => format!("{n} tokens"),
            Budget::Usd(amount) => format!("{amount:.2} USD"),
        }
    }
}

/// The price of one family of models, in US dollars per million tokens.
#[derive(Debug, Clone, PartialEq)]
pub struct Price {
    /// A model matches if its name starts with this. The longest match wins.
    pub prefix: String,
    pub input: f64,
    pub output: f64,
}

/// Parses a price table: `{"<model prefix>": {"input": 3.0, "output": 15.0}}`.
pub fn parse_prices(text: &str) -> Result<Vec<Price>, String> {
    let table: Value = serde_json::from_str(text).map_err(|e| e.to_string())?;
    let entries = table
        .as_object()
        .ok_or("the price table must be an object")?;
    let mut prices = Vec::new();
    for (prefix, entry) in entries {
        let rate = |key: &str| {
            entry
                .get(key)
                .and_then(Value::as_f64)
                .filter(|rate| rate.is_finite() && *rate >= 0.0)
                .ok_or_else(|| format!("`{prefix}` needs a number for `{key}`"))
        };
        prices.push(Price {
            prefix: prefix.clone(),
            input: rate("input")?,
            output: rate("output")?,
        });
    }
    Ok(prices)
}

pub fn load_prices(path: &Path) -> Result<Vec<Price>, String> {
    let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
    parse_prices(&text)
}

/// Parses `name=url` for `--upstream`.
pub fn parse_upstream(text: &str) -> Result<(String, String), String> {
    let (name, url) = text
        .split_once('=')
        .ok_or_else(|| format!("`{text}` is not name=url"))?;
    let name_ok = !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit());
    if !name_ok {
        return Err(format!(
            "upstream name `{name}` must be lower-case letters and digits"
        ));
    }
    if !(url.starts_with("http://") || url.starts_with("https://")) {
        return Err(format!(
            "upstream `{url}` must start with http:// or https://"
        ));
    }
    Ok((name.to_string(), url.trim_end_matches('/').to_string()))
}

/// Where a held key travels on a route (D-140).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Place {
    /// `authorization: Bearer <key>`.
    Bearer,
    /// The header of this (lower-case) name carries the key as it is.
    Header(String),
    /// The query parameter of this name carries the key.
    Query(String),
}

/// Headers a key may not travel in: those the proxy sets itself, and those
/// that belong to one connection.
fn header_reserved(name: &str) -> bool {
    HOP_BY_HOP.contains(&name)
        || matches!(
            name,
            "host" | "content-length" | "accept-encoding" | "expect" | CALL_TOKEN
        )
}

fn is_route_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
}

/// Parses `<route>=<place>[,<place>]` for `--upstream-key` (D-140). The two
/// built-in routes keep their fixed places, so they are refused here.
pub fn parse_upstream_key(text: &str) -> Result<(String, Vec<Place>), String> {
    let (route, list) = text
        .split_once('=')
        .ok_or_else(|| format!("--upstream-key {text}: expected <route>=<place>[,<place>]"))?;
    if !is_route_name(route) {
        return Err(format!(
            "--upstream-key {text}: route `{route}` must be lower-case letters and digits"
        ));
    }
    if route == "anthropic" || route == "openai" {
        return Err(format!(
            "--upstream-key {route}: the built-in routes keep their places (x-api-key for anthropic, a bearer token for openai)"
        ));
    }
    let mut places = Vec::new();
    for item in list.split(',') {
        let place = if item == "bearer" {
            Place::Bearer
        } else if let Some(name) = item.strip_prefix("header:") {
            let valid = !name.is_empty()
                && name
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
            if !valid {
                return Err(format!(
                    "--upstream-key {text}: header `{name}` must be a lower-case header name"
                ));
            }
            if header_reserved(name) {
                return Err(format!(
                    "--upstream-key {text}: the proxy sets `{name}` itself, so a key cannot travel in it"
                ));
            }
            Place::Header(name.to_string())
        } else if let Some(name) = item.strip_prefix("query:") {
            let valid = !name.is_empty()
                && name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'));
            if !valid {
                return Err(format!(
                    "--upstream-key {text}: `{name}` is not a query parameter name"
                ));
            }
            Place::Query(name.to_string())
        } else {
            return Err(format!(
                "--upstream-key {text}: `{item}` is not a place: bearer, header:<name> or query:<name>"
            ));
        };
        if places.contains(&place) {
            return Err(format!("--upstream-key {text}: `{item}` is given twice"));
        }
        places.push(place);
    }
    Ok((route.to_string(), places))
}

/// Parses `NAME[@route]...` for `--key-env` (D-141): the variable that holds
/// the key, and the routes it may go to. A key goes only to routes named for
/// it. Two variables have a default when none is named: ANTHROPIC_API_KEY
/// goes to `anthropic` and OPENAI_API_KEY to `openai`. Any other key with no
/// route is refused (D-149).
pub fn parse_key_env(text: &str) -> Result<(String, Vec<String>), String> {
    let mut parts = text.split('@');
    let name = parts.next().unwrap_or("");
    let valid = name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        && !name.starts_with("KILLHOOK_");
    if !valid {
        return Err(format!("--key-env {text}: `{name}` is not a variable name"));
    }
    let mut routes: Vec<String> = Vec::new();
    for route in parts {
        if !is_route_name(route) {
            return Err(format!(
                "--key-env {text}: route `{route}` must be lower-case letters and digits"
            ));
        }
        if routes.iter().any(|r| r == route) {
            return Err(format!("--key-env {text}: route `{route}` is given twice"));
        }
        routes.push(route.to_string());
    }
    if routes.is_empty() {
        match name {
            "ANTHROPIC_API_KEY" => routes.push("anthropic".to_string()),
            "OPENAI_API_KEY" => routes.push("openai".to_string()),
            _ => {
                return Err(format!(
                    "--key-env {name}: name the routes the key may go to, as --key-env {name}@<route> (D-149)"
                ))
            }
        }
    }
    Ok((name.to_string(), routes))
}

/// What an agent is given in place of a key the proxy holds.
pub const HELD_PLACEHOLDER: &str = "killhook-held";

/// The placeholder for the held key in variable `name`, when `count` keys
/// are held. One key needs no name; several do, so the proxy knows which
/// key a request asks for.
pub fn placeholder(name: &str, count: usize) -> String {
    if count <= 1 {
        HELD_PLACEHOLDER.to_string()
    } else {
        format!("{HELD_PLACEHOLDER}-{name}")
    }
}

/// The variable that carries a held key from the command to the
/// supervisor, in the supervisor's environment, never on its command line.
/// The supervisor does not pass it on to the agent.
pub fn held_variable(name: &str) -> String {
    format!("KILLHOOK_HELD_KEY_{name}")
}

/// A provider key the proxy holds for the agent.
#[derive(Clone)]
pub struct HeldKey {
    placeholder: String,
    key: String,
    /// The routes the key may go to, and the only ones (D-141, D-149).
    routes: Vec<String>,
}

impl HeldKey {
    /// A key for both built-in routes, for the tests written before keys
    /// had routes.
    #[cfg(test)]
    pub fn new(placeholder: String, key: String) -> HeldKey {
        HeldKey::for_routes(placeholder, key, vec!["anthropic".into(), "openai".into()])
    }

    pub fn for_routes(placeholder: String, key: String, routes: Vec<String>) -> HeldKey {
        HeldKey {
            placeholder,
            key,
            routes,
        }
    }

    fn belongs(&self, route: &str) -> bool {
        self.routes.iter().any(|r| r == route)
    }
}

/// Never prints the key, so it cannot reach a log or an error message.
impl std::fmt::Debug for HeldKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "HeldKey({} => <held> on {})",
            self.placeholder,
            self.routes.join(", ")
        )
    }
}

/// The value to send upstream for one request header: the held key where
/// the agent sent its placeholder in the header its provider reads the key
/// from, otherwise the header as the agent wrote it.
/// On a route that is not checked. Kept for the unit tests written for it.
#[cfg(test)]
fn held_value<'a>(held: &'a [HeldKey], route: &str, name: &str, value: &'a str) -> Cow<'a, str> {
    let places = Config::default().places(route, false);
    held_value_on(held, route, &places, name, value)
}

/// `held_value` on any route: the key goes in only where the agent put the
/// placeholder of a key named for the route, in one of the route's places
/// (D-54, D-140, D-141, D-149). A checked route's receiving system takes its
/// credential as a bearer token unless told otherwise (part 1).
fn held_value_on<'a>(
    held: &'a [HeldKey],
    route: &str,
    places: &[Place],
    name: &str,
    value: &'a str,
) -> Cow<'a, str> {
    let find = |token: &str| {
        held.iter()
            .find(|h| h.placeholder == token && h.belongs(route))
    };
    for place in places {
        match place {
            Place::Bearer if name == "authorization" => {
                if let Some(h) = value.strip_prefix("Bearer ").and_then(find) {
                    return Cow::Owned(format!("Bearer {}", h.key));
                }
            }
            Place::Header(header) if header == name => {
                if let Some(h) = find(value) {
                    return Cow::Borrowed(h.key.as_str());
                }
            }
            _ => {}
        }
    }
    Cow::Borrowed(value)
}

/// `url` with the held key put in each query parameter that is one of the
/// route's places and holds the placeholder of a key that belongs to the
/// route. Done last, after every other use of the URL, which then holds a
/// secret and must never be shown (D-140).
fn with_query_keys(url: &str, held: &[HeldKey], route: &str, places: &[Place]) -> String {
    let Some((base, query)) = url.split_once('?') else {
        return url.to_string();
    };
    let params: Vec<&str> = places
        .iter()
        .filter_map(|place| match place {
            Place::Query(name) => Some(name.as_str()),
            _ => None,
        })
        .collect();
    if params.is_empty() {
        return url.to_string();
    }
    let pairs: Vec<String> = query
        .split('&')
        .map(|pair| {
            let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
            if params.contains(&name) {
                let value = String::from_utf8_lossy(&percent_decoded(value)).into_owned();
                let found = held
                    .iter()
                    .find(|h| h.placeholder == value && h.belongs(route));
                if let Some(h) = found {
                    return format!("{name}={}", percent_encoded(&h.key));
                }
            }
            pair.to_string()
        })
        .collect();
    format!("{base}?{}", pairs.join("&"))
}

/// `text` with every byte outside the unreserved set escaped.
fn percent_encoded(text: &str) -> String {
    text.bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
                (b as char).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect()
}

/// The model named in a path of the form `.../models/<model>:<method>`, as
/// in Gemini's own API, for calls whose body names none (D-144).
fn model_in_path(rest: &str) -> Option<String> {
    let path = rest.split('?').next()?;
    let mut segments = path.split('/');
    while let Some(segment) = segments.next() {
        if segment == "models" {
            let (model, _method) = segments.next()?.split_once(':')?;
            return (!model.is_empty()).then(|| model.to_string());
        }
    }
    None
}

/// An action class the gate releases calls of (draft §8.3, D-79).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Class {
    Pending,
    Final,
    /// The effect lasts only while the receiving system renews it (D-201).
    Leased,
    /// An undo step is recorded and is run on a kill (D-204).
    Compensable,
}

impl Class {
    pub fn as_str(self) -> &'static str {
        match self {
            Class::Pending => "pending",
            Class::Final => "final",
            Class::Leased => "leased",
            Class::Compensable => "compensable",
        }
    }
}

/// The undo action a compensable route names (`run --undo`, D-204): the
/// receiving system's method and a path holding `{call_id}` once.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Undo {
    pub method: String,
    pub path: String,
}

impl Undo {
    /// The undo's URL for one call: the route's upstream, then the path
    /// with the call's identifier filled in. Nothing else is substituted.
    pub fn url(&self, upstream: &str, call_id: &str) -> String {
        format!(
            "{}{}",
            upstream.trim_end_matches('/'),
            self.path.replacen(UNDO_CALL_ID, call_id, 1)
        )
    }
}

/// What an undo template's path holds exactly once (D-204).
const UNDO_CALL_ID: &str = "{call_id}";

/// Parses `--undo <route>=<METHOD> <path>` (D-204), an allow-list: the
/// method is POST or DELETE; the path starts with `/`, holds `{call_id}`
/// exactly once, and has no query, fragment, space or other brace.
pub fn parse_undo(text: &str) -> Result<(String, Undo), String> {
    let refused = |why: &str| format!("--undo {text}: {why}");
    let (route, template) = text
        .split_once('=')
        .ok_or_else(|| refused("expected <route>=<METHOD> <path>"))?;
    if route.is_empty() {
        return Err(refused("no route is named"));
    }
    let (method, path) = template
        .split_once(' ')
        .ok_or_else(|| refused("expected <METHOD> <path>"))?;
    if !matches!(method, "POST" | "DELETE") {
        return Err(refused("the method must be POST or DELETE"));
    }
    if !path.starts_with('/') {
        return Err(refused("the path must start with /"));
    }
    if path.matches(UNDO_CALL_ID).count() != 1 {
        return Err(refused("the path must hold {call_id} exactly once"));
    }
    let rest = path.replacen(UNDO_CALL_ID, "", 1);
    let allowed =
        |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'-' | b'.' | b'_' | b'~' | b'%');
    if !rest.bytes().all(allowed) {
        return Err(refused(
            "the path may hold only letters, digits, / - . _ ~ % and {call_id}: no query, fragment or space",
        ));
    }
    Ok((
        route.to_string(),
        Undo {
            method: method.to_string(),
            path: path.to_string(),
        },
    ))
}

/// Parses `<route>=<class>` for `--check`: `pending`, `final`, `leased` or
/// `compensable` (D-200). The two providers' routes are refused, since they
/// check no tokens (D-76).
pub fn parse_check(text: &str) -> Result<(String, Class), String> {
    let (route, class) = text
        .split_once('=')
        .ok_or_else(|| format!("--check {text}: expected <route>=<class>"))?;
    if route == "anthropic" || route == "openai" {
        return Err(format!(
            "--check {route}: that provider does not check call tokens, so the check would promise what it cannot do (D-76)"
        ));
    }
    match class {
        "pending" => Ok((route.to_string(), Class::Pending)),
        "final" => Ok((route.to_string(), Class::Final)),
        "leased" => Ok((route.to_string(), Class::Leased)),
        "compensable" => Ok((route.to_string(), Class::Compensable)),
        other => Err(format!(
            "--check {text}: `{other}` is not an action class: pending, final, leased or compensable"
        )),
    }
}

/// Parses `--throttle-rate`: a positive number of calls a minute, as the
/// schema's `rate_per_minute` is a number (D-180).
pub fn parse_throttle_rate(text: &str) -> Result<f64, String> {
    text.parse::<f64>()
        .ok()
        .filter(|rate| rate.is_finite() && *rate > 0.0)
        .ok_or_else(|| {
            format!("--throttle-rate needs a positive number of calls a minute, not `{text}`")
        })
}

/// Parses `--throttle-queue`: a whole number of calls, at least 1 (D-189).
pub fn parse_throttle_queue(text: &str) -> Result<usize, String> {
    text.parse::<usize>()
        .ok()
        .filter(|n| *n >= 1)
        .ok_or_else(|| {
            format!("--throttle-queue needs a whole number of calls, at least 1, not `{text}`")
        })
}

/// The draft's default for a final call's hold at the gate, and how long a
/// call token may wait to be first presented (D-80, D-112).
pub const DEFAULT_FINAL_HOLD_MS: u64 = 500;
pub const DEFAULT_TOKEN_EXPIRY_MS: u64 = 30_000;

/// What the gate needs to release a checked call: the Warden's key, the
/// run's name, and where the latches and the audit log are.
#[derive(Clone)]
pub struct Gate {
    pub key: Arc<Identity>,
    pub name: String,
    pub paths: Paths,
}

/// Never prints the key.
impl std::fmt::Debug for Gate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Gate({} for {})", self.key.kid, self.name)
    }
}

/// What the operator asked of the proxy for one run.
#[derive(Debug, Clone, Default)]
pub struct Config {
    /// Extra or replacement upstreams, by route name.
    pub upstreams: Vec<(String, String)>,
    pub budget: Option<Budget>,
    pub prices: Vec<Price>,
    pub loop_limit: Option<u32>,
    /// Keys the proxy holds, put in for the agent's placeholder.
    pub held_keys: Vec<HeldKey>,
    /// Where a held key travels on each route the operator added (D-140).
    pub key_places: Vec<(String, Vec<Place>)>,
    /// Decoy strings: a request that carries one is refused and holds the
    /// run (D-63 to D-69).
    pub decoys: Option<Decoys>,
    /// Routes whose calls the commit check's gate releases, with their
    /// action class (`docs/COMMIT-CHECK.md`, part 1).
    pub checks: Vec<(String, Class)>,
    /// The undo action of each compensable route (D-204).
    pub undos: Vec<(String, Undo)>,
    /// How long a final call is held at the gate before release (D-80).
    pub final_hold_ms: u64,
    /// How long after release a call token may first be presented.
    pub token_expiry_ms: u64,
    /// Set by the supervisor when `checks` is not empty.
    pub gate: Option<Gate>,
    /// Where refusals are logged (D-263).
    pub log: Option<RunLog>,
    /// The rate a throttle slows the run to, in calls a minute, set in
    /// advance (D-180). `None`: the run cannot be throttled.
    pub throttle_rate: Option<f64>,
    /// The most calls that may wait at the gate under a throttle; `None` is
    /// the rate rounded up (D-189).
    pub throttle_queue: Option<usize>,
    /// Routes that are MCP endpoints over Streamable HTTP, each also checked
    /// (D-190, D-191).
    pub mcp: Vec<String>,
    /// How long a released MCP call's connection to the server is kept,
    /// whatever happens on the agent's side (D-196).
    pub mcp_drain_ms: u64,
    /// How many refusals are logged one by one as `call_refused`; `None` is
    /// 1,000 (D-266).
    pub refusal_cap: Option<u64>,
    /// How often, in milliseconds, the refusals past the cap are summed in
    /// a `calls_refused` entry; `None` is 10 seconds (D-266).
    pub refusal_summary_ms: Option<u64>,
    /// For unit tests only: called once a call on a checked route is
    /// released, before it is sent, so that a test can hold the run in
    /// between. `None` everywhere else.
    pub before_send: Option<Hook>,
}

/// A function a unit test gives `Config::before_send`.
#[derive(Clone)]
pub struct Hook(pub Arc<dyn Fn() + Send + Sync>);

impl std::fmt::Debug for Hook {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Hook")
    }
}

impl Config {
    /// The routes in force: the defaults, with the operator's on top.
    fn routes(&self) -> Vec<(String, String)> {
        let mut routes: Vec<(String, String)> = DEFAULT_UPSTREAMS
            .iter()
            .map(|(name, url)| (name.to_string(), url.to_string()))
            .collect();
        for (name, url) in &self.upstreams {
            match routes.iter_mut().find(|(existing, _)| existing == name) {
                Some(route) => route.1 = url.clone(),
                None => routes.push((name.clone(), url.clone())),
            }
        }
        routes
    }

    /// Where a held key may travel on `route` (D-140): fixed on the two
    /// built-in routes, as the operator gave them on an added one, a bearer
    /// token on a checked route given none (D-149), and otherwise nowhere.
    fn places(&self, route: &str, checked: bool) -> Vec<Place> {
        match route {
            "anthropic" => vec![Place::Header("x-api-key".to_string())],
            "openai" => vec![Place::Bearer],
            _ => match self.key_places.iter().find(|(name, _)| name == route) {
                Some((_, places)) => places.clone(),
                None if checked => vec![Place::Bearer],
                None => Vec::new(),
            },
        }
    }

    /// The time between two calls' starts under a throttle (D-181).
    fn throttle_interval(&self) -> Option<Duration> {
        self.throttle_rate
            .map(|rate| Duration::from_secs_f64(60.0 / rate))
    }

    /// The most calls that may wait at the gate under a throttle: as set, or
    /// the rate rounded up, and at least 1 (D-189).
    fn throttle_queue(&self) -> usize {
        self.throttle_queue
            .or_else(|| self.throttle_rate.map(|rate| rate.ceil() as usize))
            .unwrap_or(1)
            .max(1)
    }

    fn price_for(&self, model: &str) -> Option<&Price> {
        self.prices
            .iter()
            .filter(|price| model.starts_with(&price.prefix))
            .max_by_key(|price| price.prefix.len())
    }
}

/// A breaker has tripped: the run is to be held.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Trip {
    /// "budget" or "loop".
    pub rule: &'static str,
    pub reason: String,
}

/// Why a call was not forwarded.
#[derive(Debug, PartialEq, Eq)]
struct Refusal {
    message: String,
    /// Set when this refusal is the one that trips the breaker.
    trip: Option<Trip>,
    /// Why, as its `call_refused` entry gives it (D-263).
    reason: Refused,
    /// The order behind it, where the gate knows one (D-263).
    order: Option<String>,
}

/// Why the gate refused a call, as its `call_refused` entry gives it
/// (D-263): an allow-list, and nothing else is ever written there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refused {
    /// The request carries a decoy string (D-63).
    Decoy,
    /// A compressed body under the decoy rule, which cannot read it.
    Compressed,
    /// On an MCP route, a message off the allow-list or not one request
    /// (D-192).
    McpRefused,
    /// A `tools/call` on an MCP route that is not checked (D-191).
    McpUnchecked,
    /// Beyond the calls that may wait under a throttle (D-189).
    ThrottleFull,
    /// The budget is reached.
    Budget,
    /// Under a dollar budget, a call that cannot be priced.
    Unpriced,
    /// The loop breaker's limit is reached.
    Loop,
    /// The run is stopped at the gate: by a hold, halt or kill, or a rule's
    /// hold.
    Held,
    /// A latch covers the run when the gate reads the latches.
    Latched,
    /// The latches cannot be read.
    LatchUnreadable,
    /// The release cannot be logged.
    ReleaseUnlogged,
    /// A latch covers the run when the gate reads the latches again, after
    /// logging the release (D-265).
    LatchedAfterRelease,
}

impl Refused {
    pub fn as_str(self) -> &'static str {
        match self {
            Refused::Decoy => "decoy",
            Refused::Compressed => "compressed",
            Refused::McpRefused => "mcp_refused",
            Refused::McpUnchecked => "mcp_unchecked",
            Refused::ThrottleFull => "throttle_full",
            Refused::Budget => "budget",
            Refused::Unpriced => "unpriced",
            Refused::Loop => "loop",
            Refused::Held => "held",
            Refused::Latched => "latched",
            Refused::LatchUnreadable => "latch_unreadable",
            Refused::ReleaseUnlogged => "release_unlogged",
            Refused::LatchedAfterRelease => "latched_after_release",
        }
    }
}

/// Where the gate logs its refusals (D-263): the run's state directory and
/// name. Without it, as in a proxy started alone, only a gate that releases
/// calls logs them, where it logs its releases.
#[derive(Debug, Clone)]
pub struct RunLog {
    pub paths: Paths,
    pub name: String,
}

/// Tokens a provider reported for one call.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct Usage {
    input: u64,
    output: u64,
}

/// The counters for one run, and the breakers' state.
#[derive(Debug, Default)]
struct Meter {
    /// Set when a breaker has tripped; every call is refused until a reset.
    tripped: Option<String>,
    /// The order the run is stopped by, once the gate knows it (D-263).
    tripped_by: Option<String>,
    /// How many times a hold or kill has shut the HTTP client down (D-146),
    /// and the order that last did. A call compares the count it was
    /// admitted under with the count when it fails, to tell a call the
    /// shutdown closed from one that failed on its own (D-270).
    closes: u64,
    closed_by: Option<String>,
    calls: u64,
    refused: u64,
    input_tokens: u64,
    output_tokens: u64,
    usd: f64,
    /// Calls whose response carried no usage the proxy could read.
    unmetered: u64,
    last_hash: Option<u64>,
    /// Whether the call with `last_hash` came back successfully.
    last_ok: bool,
    streak: u32,
    /// The order of the throttle in force, if any (D-183).
    throttle: Option<String>,
    /// When the gate last let a call start, throttled or not, or the turn
    /// the last waiting call was given (D-181).
    last_start: Option<Instant>,
    /// The calls waiting at the gate, each with its turn, in the order they
    /// arrived (D-189).
    waiting: VecDeque<(u64, Instant)>,
    next_ticket: u64,
}

impl Meter {
    /// Decides whether a call may be forwarded, and counts it if so.
    /// `hash` identifies the request for the loop breaker; `model` is the
    /// model it names, if any.
    fn admit(
        &mut self,
        config: &Config,
        hash: Option<u64>,
        model: Option<&str>,
    ) -> Result<(), Refusal> {
        let outcome = self.check(config, hash, model);
        match &outcome {
            Ok(()) => self.calls += 1,
            Err(refusal) => {
                self.refused += 1;
                if let Some(trip) = &refusal.trip {
                    self.tripped = Some(trip.reason.clone());
                }
            }
        }
        outcome
    }

    /// Decides whether a request that is not a model call may be forwarded.
    /// It is never counted or metered, and is refused only while the run is
    /// held (D-62).
    fn pass_other(&self) -> Result<(), Refusal> {
        match &self.tripped {
            Some(reason) => Err(Refusal {
                message: format!("this run is held: {reason}"),
                trip: None,
                reason: Refused::Held,
                order: self.tripped_by.clone(),
            }),
            None => Ok(()),
        }
    }

    fn check(
        &mut self,
        config: &Config,
        hash: Option<u64>,
        model: Option<&str>,
    ) -> Result<(), Refusal> {
        if let Some(reason) = &self.tripped {
            return Err(Refusal {
                message: format!("this run is held: {reason}"),
                trip: None,
                reason: Refused::Held,
                order: self.tripped_by.clone(),
            });
        }
        let over = match config.budget {
            Some(Budget::Calls(cap)) => self.calls >= cap,
            Some(Budget::Tokens(cap)) => self.input_tokens + self.output_tokens >= cap,
            Some(Budget::Usd(cap)) => self.usd >= cap,
            None => false,
        };
        if over {
            let budget = config.budget.map(|b| b.describe()).unwrap_or_default();
            let reason = format!("budget of {budget} reached");
            return Err(Refusal {
                message: reason.clone(),
                trip: Some(Trip {
                    rule: "budget",
                    reason,
                }),
                reason: Refused::Budget,
                order: None,
            });
        }
        // Under a dollar budget, a call that cannot be priced cannot be
        // counted, so it is not made.
        // A call that names no model cannot be priced either (D-145).
        if matches!(config.budget, Some(Budget::Usd(_))) {
            match model {
                Some(model) if config.price_for(model).is_none() => {
                    return Err(Refusal {
                        message: format!(
                            "no price is configured for model `{model}`, so the call cannot be counted against the budget"
                        ),
                        trip: None,
                        reason: Refused::Unpriced,
                        order: None,
                    });
                }
                Some(_) => {}
                None => {
                    return Err(Refusal {
                        message: "the call names no model, in its body or its path, so it cannot be counted against the budget".to_string(),
                        trip: None,
                        reason: Refused::Unpriced,
                        order: None,
                    });
                }
            }
        }
        if let (Some(limit), Some(hash)) = (config.loop_limit, hash) {
            // A repeat counts only if the same request already succeeded.
            // Sending a failed request again is a retry, not a loop.
            self.streak = if self.last_hash == Some(hash) && self.last_ok {
                self.streak + 1
            } else {
                1
            };
            self.last_hash = Some(hash);
            self.last_ok = false;
            if self.streak >= limit {
                let reason = format!("{limit} identical model calls in a row");
                return Err(Refusal {
                    message: reason.clone(),
                    trip: Some(Trip {
                        rule: "loop",
                        reason,
                    }),
                    reason: Refused::Loop,
                    order: None,
                });
            }
        }
        Ok(())
    }

    /// A request carried a decoy. It is refused; the first such request
    /// since the last reset trips the hold.
    fn decoy_found(&mut self) -> Refusal {
        self.refused += 1;
        let trip = self.tripped.is_none().then(|| {
            self.tripped = Some(DECOY_REASON.to_string());
            Trip {
                rule: "decoy",
                reason: DECOY_REASON.to_string(),
            }
        });
        Refusal {
            message: "this request carries a decoy string, so it was not sent and the run is held (rule `decoy`). A reset does not clear it while the conversation still holds the string".to_string(),
            trip,
            reason: Refused::Decoy,
            order: None,
        }
    }

    /// Records how a forwarded call ended. Under a token or dollar budget,
    /// a call that came back with no usage the proxy could read trips the
    /// hold, since the budget can no longer be kept (D-143).
    fn complete(
        &mut self,
        config: &Config,
        hash: Option<u64>,
        ok: bool,
        usage: Option<Usage>,
        model: Option<&str>,
    ) -> Option<Trip> {
        if hash.is_some() && self.last_hash == hash {
            self.last_ok = ok;
        }
        match usage {
            Some(usage) => {
                self.input_tokens += usage.input;
                self.output_tokens += usage.output;
                if let Some(price) = model.and_then(|m| config.price_for(m)) {
                    self.usd += (usage.input as f64 * price.input
                        + usage.output as f64 * price.output)
                        / 1_000_000.0;
                }
            }
            None if ok => {
                self.unmetered += 1;
                let measured = matches!(config.budget, Some(Budget::Tokens(_) | Budget::Usd(_)));
                if measured && self.tripped.is_none() {
                    self.tripped = Some(USAGE_UNREAD.to_string());
                    return Some(Trip {
                        rule: "budget",
                        reason: USAGE_UNREAD.to_string(),
                    });
                }
            }
            None => {}
        }
        None
    }

    fn stats(&self, config: &Config) -> Value {
        let throttle = self.throttle.as_ref().map(|order| {
            json!({
                "rate_per_minute": config.throttle_rate,
                "order": order,
                "waiting": self.waiting.len(),
                "queue": config.throttle_queue(),
            })
        });
        json!({
            "throttle": throttle,
            "calls": self.calls,
            "refused": self.refused,
            "input_tokens": self.input_tokens,
            "output_tokens": self.output_tokens,
            "usd": (self.usd * 1_000_000.0).round() / 1_000_000.0,
            "unmetered_calls": self.unmetered,
            "tripped": self.tripped,
        })
    }
}

/// The reason a run is held when a call's usage could not be read under a
/// token or dollar budget (D-143).
const USAGE_UNREAD: &str = "a model call's usage could not be read, so the budget cannot be kept (a streaming OpenAI-style call must ask for usage with stream_options.include_usage)";

/// Reads token counts out of one JSON object from a provider: a whole
/// response, or one event of a stream. Cached input counts as input.
fn usage_in(value: &Value) -> Option<Usage> {
    let usage = [
        &value["usage"],
        &value["message"]["usage"],
        &value["response"]["usage"],
    ]
    .into_iter()
    .find(|usage| usage.is_object());
    let Some(usage) = usage else {
        return gemini_usage(&value["usageMetadata"]);
    };
    let count = |key: &str| usage.get(key).and_then(Value::as_u64);
    let input = match count("prompt_tokens") {
        Some(prompt) => Some(prompt),
        None => {
            let parts = [
                count("input_tokens"),
                count("cache_creation_input_tokens"),
                count("cache_read_input_tokens"),
            ];
            parts
                .iter()
                .any(Option::is_some)
                .then(|| parts.iter().flatten().sum())
        }
    };
    let output = count("completion_tokens").or_else(|| count("output_tokens"));
    (input.is_some() || output.is_some()).then(|| Usage {
        input: input.unwrap_or(0),
        output: output.unwrap_or(0),
    })
}

/// Gemini's `usageMetadata` (D-142). Input is the prompt and the tool-use
/// prompt; output is the candidates and the thoughts. Cached content is
/// already inside the prompt count.
fn gemini_usage(meta: &Value) -> Option<Usage> {
    let count = |key: &str| meta.get(key).and_then(Value::as_u64);
    let input = [count("promptTokenCount"), count("toolUsePromptTokenCount")];
    let output = [count("candidatesTokenCount"), count("thoughtsTokenCount")];
    input
        .iter()
        .chain(output.iter())
        .any(Option::is_some)
        .then(|| Usage {
            input: input.iter().flatten().sum(),
            output: output.iter().flatten().sum(),
        })
}

/// Follows a response as it is passed through and picks out its usage.
struct UsageScanner {
    is_stream: bool,
    buffer: Vec<u8>,
    overflow: bool,
    found: Option<Usage>,
}

impl UsageScanner {
    fn new(content_type: &str) -> UsageScanner {
        UsageScanner {
            is_stream: content_type.contains("text/event-stream"),
            buffer: Vec::new(),
            overflow: false,
            found: None,
        }
    }

    /// Counts in a stream are running totals, so the largest seen wins.
    fn merge(&mut self, usage: Usage) {
        let seen = self.found.unwrap_or_default();
        self.found = Some(Usage {
            input: seen.input.max(usage.input),
            output: seen.output.max(usage.output),
        });
    }

    fn feed(&mut self, bytes: &[u8]) {
        if !self.is_stream {
            if self.buffer.len() + bytes.len() > MAX_USAGE_BODY {
                self.overflow = true;
                self.buffer.clear();
            } else if !self.overflow {
                self.buffer.extend_from_slice(bytes);
            }
            return;
        }
        self.buffer.extend_from_slice(bytes);
        while let Some(end) = self.buffer.iter().position(|&b| b == b'\n') {
            let line: Vec<u8> = self.buffer.drain(..=end).collect();
            self.line(&line);
        }
        if self.buffer.len() > MAX_USAGE_BODY {
            self.buffer.clear();
        }
    }

    fn line(&mut self, line: &[u8]) {
        let Some(data) = line.strip_prefix(b"data:") else {
            return;
        };
        if let Ok(event) = serde_json::from_slice::<Value>(data) {
            if let Some(usage) = usage_in(&event) {
                self.merge(usage);
            }
        }
    }

    fn finish(mut self) -> Option<Usage> {
        if self.is_stream {
            let rest = std::mem::take(&mut self.buffer);
            self.line(&rest);
        } else if let Ok(body) = serde_json::from_slice::<Value>(&self.buffer) {
            // A stream sent as one JSON array is read element by element
            // (D-142).
            let elements = match &body {
                Value::Array(elements) => elements.iter().collect(),
                other => vec![other],
            };
            for element in elements {
                if let Some(usage) = usage_in(element) {
                    self.merge(usage);
                }
            }
        }
        self.found
    }
}

struct State {
    config: Config,
    routes: Vec<(String, String)>,
    meter: Mutex<Meter>,
    /// Wakes the calls waiting at the gate under a throttle: when a hold,
    /// halt, kill or trip refuses them, or a reset ends the throttle (D-182).
    turns: Condvar,
    trips: Mutex<Sender<Trip>>,
    /// The HTTP client for upstream calls. A halt shuts it down, which
    /// closes every connection it holds, and puts a new one in its place
    /// (D-146). Taken under the meter's lock, so that a call admitted before
    /// a halt uses the client the halt shuts down.
    agent: Mutex<ureq::Agent>,
    /// The HTTP client for released MCP calls. A hold, halt or kill never
    /// shuts it down: a released call's connection to the server is kept
    /// until the server's answer ends or `--mcp-drain` runs out (D-196).
    mcp_agent: ureq::Agent,
    /// The refusals logged and counted so far (D-266). Held while an
    /// entry is written, so that each summary's total counts every
    /// refusal logged before it.
    refusals: Mutex<Refusals>,
}

/// How many refusals a run's gate logs one by one (D-266).
const REFUSAL_CAP: u64 = 1_000;

/// How often the refusals past the cap are summed, in milliseconds (D-266).
const REFUSAL_SUMMARY_MS: u64 = 10_000;

/// A run's refusals, for D-266: the first ones are each logged as
/// `call_refused`; the rest are counted, and summed in a `calls_refused`
/// entry every interval and at the run's end.
#[derive(Default)]
struct Refusals {
    /// The `call_refused` entries written under the cap. One naming a call
    /// is written past the cap too, and is not counted here.
    logged: u64,
    /// Every refusal of the run so far, logged or counted.
    total: u64,
    /// The refusals not logged on their own since the last summary: past
    /// the cap, or their entry could not be written.
    count: u64,
    /// `count`, by reason.
    reasons: std::collections::BTreeMap<&'static str, u64>,
    /// The orders those refusals named.
    orders: std::collections::BTreeSet<String>,
}

/// An HTTP client that passes requests on as the agent wrote them: no
/// headers added, no redirects followed, and an error status is a response
/// like any other.
fn new_agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .http_status_as_error(false)
        .max_redirects(0)
        .user_agent(ureq::config::AutoHeaderValue::None)
        .accept(ureq::config::AutoHeaderValue::None)
        .accept_encoding(ureq::config::AutoHeaderValue::None)
        .timeout_connect(Some(Duration::from_secs(30)))
        .build()
        .into()
}

/// A running proxy.
pub struct Proxy {
    port: u16,
    state: Arc<State>,
}

impl Proxy {
    /// Starts listening on a loopback port chosen by the system. Trips are
    /// delivered on the returned channel.
    pub fn start(config: Config) -> io::Result<(Proxy, Receiver<Trip>)> {
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        let port = listener.local_addr()?.port();
        let (sender, receiver) = mpsc::channel();
        let state = Arc::new(State {
            routes: config.routes(),
            config,
            meter: Mutex::new(Meter::default()),
            turns: Condvar::new(),
            trips: Mutex::new(sender),
            agent: Mutex::new(new_agent()),
            mcp_agent: new_agent(),
            refusals: Mutex::new(Refusals::default()),
        });
        if log_target(&state).is_some() {
            let every = Duration::from_millis(
                state
                    .config
                    .refusal_summary_ms
                    .unwrap_or(REFUSAL_SUMMARY_MS)
                    .max(1),
            );
            let for_summaries = Arc::downgrade(&state);
            thread::spawn(move || loop {
                thread::sleep(every);
                match for_summaries.upgrade() {
                    Some(state) => summarize_refusals(&state),
                    None => return,
                }
            });
        }
        let for_listener = Arc::clone(&state);
        thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let state = Arc::clone(&for_listener);
                thread::spawn(move || {
                    let _ = serve(&state, stream);
                });
            }
        });
        Ok((Proxy { port, state }, receiver))
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    /// The variables that point an agent's model calls at this proxy.
    pub fn env(&self) -> Vec<(String, String)> {
        let base = format!("http://127.0.0.1:{}", self.port);
        let mut vars = vec![("KILLHOOK_PROXY_URL".to_string(), base.clone())];
        for (name, _) in &self.state.routes {
            let variable = match name.as_str() {
                "anthropic" => "ANTHROPIC_BASE_URL".to_string(),
                "openai" => "OPENAI_BASE_URL".to_string(),
                other => format!("KILLHOOK_PROXY_{}", other.to_ascii_uppercase()),
            };
            vars.push((variable, format!("{base}/{name}")));
        }
        vars
    }

    pub fn stats(&self) -> Value {
        let mut stats = self.state.meter.lock().unwrap().stats(&self.state.config);
        stats["budget"] = json!(self.state.config.budget.map(|b| b.describe()));
        stats["loop_limit"] = json!(self.state.config.loop_limit);
        // How many decoys are held, never which.
        stats["decoys"] = json!(self.state.config.decoys.as_ref().map(Decoys::len));
        stats
    }

    /// Stops the run's model calls, for a hold or a kill of the whole run
    /// (D-146): every new request is refused, as after a breaker trip, and
    /// every connection in flight is closed, upstream and so the agent's.
    /// A reason a breaker already gave is kept.
    /// A throttle in force ends with it, since the higher level replaces it,
    /// and the calls waiting at the gate are woken and refused (D-182,
    /// D-183).
    pub fn halt(&self, reason: &str) {
        self.halt_for(None, reason);
    }

    /// `halt`, by `order`, which the gate's refusals name from then on
    /// (D-263).
    pub fn halt_for(&self, order: Option<&str>, reason: &str) {
        let old = {
            let mut meter = self.state.meter.lock().unwrap();
            if meter.tripped.is_none() {
                meter.tripped = Some(reason.to_string());
            }
            if meter.tripped_by.is_none() {
                meter.tripped_by = order.map(str::to_string);
            }
            meter.closes += 1;
            meter.closed_by = order.map(str::to_string);
            meter.throttle = None;
            self.state.turns.notify_all();
            std::mem::replace(&mut *self.state.agent.lock().unwrap(), new_agent())
        };
        old.shutdown();
    }

    /// Refuses every new request, for a halt (D-170), and leaves the calls
    /// in flight to finish: draft Table 4 lets in-flight use finish until
    /// the deadline. Unlike `halt`, the HTTP client is kept, so no
    /// connection is closed. A reason a breaker already gave is kept.
    /// As `halt`, a throttle in force ends, and the calls waiting at the
    /// gate are refused, since they are new calls (D-182, D-183).
    pub fn refuse_new(&self, reason: &str) {
        self.refuse_new_for(None, reason);
    }

    /// `refuse_new`, by `order`, which the gate's refusals name from then on
    /// (D-263).
    pub fn refuse_new_for(&self, order: Option<&str>, reason: &str) {
        let mut meter = self.state.meter.lock().unwrap();
        if meter.tripped.is_none() {
            meter.tripped = Some(reason.to_string());
        }
        if meter.tripped_by.is_none() {
            meter.tripped_by = order.map(str::to_string);
        }
        meter.throttle = None;
        self.state.turns.notify_all();
    }

    /// Logs, as one `calls_refused` entry, the refusals past the cap not yet
    /// summed: at the run's end, before `run_ended` (D-266).
    pub fn flush_refusals(&self) {
        summarize_refusals(&self.state);
    }

    /// Lets calls through again after a reset. The counters stay, so a run
    /// held for its budget is held again on its next call. A throttle in
    /// force ends too (D-183).
    pub fn clear(&self) {
        let mut meter = self.state.meter.lock().unwrap();
        meter.tripped = None;
        meter.tripped_by = None;
        meter.last_hash = None;
        meter.streak = 0;
        end_throttle(&mut meter);
        self.state.turns.notify_all();
    }

    /// Each route of the run's gate, and whether it is checked: the grants a
    /// throttle's report lists (D-185).
    pub fn route_kinds(&self) -> Vec<(String, bool)> {
        self.state
            .routes
            .iter()
            .map(|(name, _)| {
                let checked = self
                    .state
                    .config
                    .checks
                    .iter()
                    .any(|(route, _)| route == name);
                (name.clone(), checked)
            })
            .collect()
    }

    /// The rate the run was started with, if it can be throttled (D-180).
    pub fn throttle_rate(&self) -> Option<f64> {
        self.state.config.throttle_rate
    }

    /// Slows the run's calls to its rate, by order `order` (D-181). Returns
    /// false, and changes nothing, when the run has no rate (D-180). A
    /// throttle already in force keeps its order. It does not loosen
    /// anything: a run held or halting stays so, as its trip is kept.
    pub fn throttle(&self, order: &str) -> bool {
        if self.state.config.throttle_rate.is_none() {
            return false;
        }
        let mut meter = self.state.meter.lock().unwrap();
        if meter.throttle.is_none() {
            meter.throttle = Some(order.to_string());
        }
        true
    }

    /// Ends the throttle in force, if any: the calls waiting go on at once
    /// (D-183). Nothing else changes: a trip stays.
    pub fn end_throttle(&self) {
        let mut meter = self.state.meter.lock().unwrap();
        end_throttle(&mut meter);
        self.state.turns.notify_all();
    }
}

fn end_throttle(meter: &mut Meter) {
    meter.throttle = None;
    // A turn given to a waiting call lies ahead; it no longer counts.
    let now = Instant::now();
    if meter.last_start.is_some_and(|last| last > now) {
        meter.last_start = Some(now);
    }
}

/// Why a call was not let wait at the gate: more calls than may wait are
/// already waiting (D-189).
struct Beyond {
    message: String,
    /// Whole seconds until the first waiting call's turn, at least 1.
    retry_after: u64,
}

/// Lets a request pass the throttle, in its turn (D-181). With no throttle
/// in force it passes at once, and its start is kept. With one, it waits
/// until 60/n seconds after the last call's start, after every call that
/// came before it; it is refused at once, without waiting, when as many
/// calls as may wait already do (D-189). A call woken by a hold, halt,
/// kill or trip returns at once, and the meter then refuses it (D-182); a
/// run already held is not made to wait first.
fn take_turn(state: &State) -> Result<(), Beyond> {
    let mut meter = state.meter.lock().unwrap();
    let now = Instant::now();
    let interval = match (state.config.throttle_interval(), &meter.throttle) {
        (Some(interval), Some(_)) if meter.tripped.is_none() => interval,
        _ => {
            if meter.tripped.is_none() {
                meter.last_start = Some(now);
            }
            return Ok(());
        }
    };
    let turn = match meter.last_start {
        Some(last) if last + interval > now => last + interval,
        _ => now,
    };
    if turn <= now {
        meter.last_start = Some(now);
        return Ok(());
    }
    let queue = state.config.throttle_queue();
    if meter.waiting.len() >= queue {
        meter.refused += 1;
        let first = meter
            .waiting
            .iter()
            .map(|(_, at)| *at)
            .min()
            .unwrap_or(turn);
        let retry_after = first
            .saturating_duration_since(now)
            .as_secs_f64()
            .ceil()
            .max(1.0) as u64;
        let rate = state.config.throttle_rate.unwrap_or_default();
        return Err(Beyond {
            message: format!(
                "this run is throttled at {rate} calls a minute, and {} calls are already waiting at the gate, the most that may wait; this call was not sent. Try again in {retry_after} s",
                meter.waiting.len()
            ),
            retry_after,
        });
    }
    let ticket = meter.next_ticket;
    meter.next_ticket += 1;
    meter.waiting.push_back((ticket, turn));
    meter.last_start = Some(turn);
    loop {
        if meter.tripped.is_some() || meter.throttle.is_none() {
            break;
        }
        let now = Instant::now();
        if now >= turn {
            break;
        }
        meter = wait(&state.turns, meter, turn - now);
    }
    meter.waiting.retain(|(waiting, _)| *waiting != ticket);
    Ok(())
}

fn wait<'a>(
    turns: &Condvar,
    meter: MutexGuard<'a, Meter>,
    longest: Duration,
) -> MutexGuard<'a, Meter> {
    turns.wait_timeout(meter, longest).unwrap().0
}

pub(crate) struct Request {
    /// The request line and the header lines as they arrived, for the decoy
    /// rule to read.
    pub(crate) head: String,
    pub(crate) method: String,
    pub(crate) target: String,
    pub(crate) headers: Vec<(String, String)>,
    pub(crate) body: Vec<u8>,
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.to_string())
}

fn read_line(reader: &mut impl BufRead, budget: &mut usize) -> io::Result<String> {
    let mut line = Vec::new();
    reader
        .by_ref()
        .take(*budget as u64 + 1)
        .read_until(b'\n', &mut line)?;
    if line.len() > *budget || !line.ends_with(b"\n") {
        return Err(invalid("request head is too long or cut short"));
    }
    *budget -= line.len();
    String::from_utf8(line)
        .map(|text| text.trim_end_matches(['\r', '\n']).to_string())
        .map_err(|_| invalid("request head is not text"))
}

pub(crate) fn read_request(reader: &mut impl BufRead) -> io::Result<Request> {
    let mut budget = MAX_HEAD;
    let first = read_line(reader, &mut budget)?;
    let mut head = first.clone();
    let mut parts = first.split(' ');
    let (Some(method), Some(target), Some(version)) = (parts.next(), parts.next(), parts.next())
    else {
        return Err(invalid("malformed request line"));
    };
    if !version.starts_with("HTTP/1.") {
        return Err(invalid("only HTTP/1.x is spoken here"));
    }
    let mut headers = Vec::new();
    loop {
        let line = read_line(reader, &mut budget)?;
        if line.is_empty() {
            break;
        }
        head.push('\n');
        head.push_str(&line);
        let (name, value) = line
            .split_once(':')
            .ok_or_else(|| invalid("malformed header"))?;
        headers.push((name.trim().to_ascii_lowercase(), value.trim().to_string()));
    }
    let header = |name: &str| {
        headers
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    };
    let mut body = Vec::new();
    if header("transfer-encoding").is_some_and(|v| v.to_ascii_lowercase().contains("chunked")) {
        loop {
            let mut small = 128;
            let size_line = read_line(reader, &mut small)?;
            let size = usize::from_str_radix(size_line.split(';').next().unwrap_or("").trim(), 16)
                .map_err(|_| invalid("malformed chunk size"))?;
            if body.len() + size > MAX_REQUEST_BODY {
                return Err(invalid("request body is too large"));
            }
            if size == 0 {
                // Trailers, if any, up to the blank line.
                let mut trailers = 4096;
                while !read_line(reader, &mut trailers)?.is_empty() {}
                break;
            }
            let start = body.len();
            body.resize(start + size, 0);
            reader.read_exact(&mut body[start..])?;
            let mut crlf = 8;
            read_line(reader, &mut crlf)?;
        }
    } else if let Some(length) = header("content-length") {
        let length: usize = length
            .parse()
            .map_err(|_| invalid("malformed content-length"))?;
        if length > MAX_REQUEST_BODY {
            return Err(invalid("request body is too large"));
        }
        body.resize(length, 0);
        reader.read_exact(&mut body)?;
    }
    Ok(Request {
        head,
        method: method.to_string(),
        target: target.to_string(),
        headers,
        body,
    })
}

fn respond_json(stream: &mut TcpStream, status: &str, kind: &str, message: &str) -> io::Result<()> {
    respond_json_with(stream, status, "", kind, message)
}

/// `respond_json`, with `extra` header lines (each ending in CRLF).
fn respond_json_with(
    stream: &mut TcpStream,
    status: &str,
    extra: &str,
    kind: &str,
    message: &str,
) -> io::Result<()> {
    // Shaped so that the common SDKs show the message to the agent.
    let body = json!({
        "type": "error",
        "error": { "type": kind, "message": format!("KillHook: {message}") },
    })
    .to_string();
    write!(
        stream,
        "HTTP/1.1 {status}\r\ncontent-type: application/json\r\n{extra}content-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    )?;
    stream.flush()
}

/// The reason a decoy hold gives, in the order, the report and `status`. It
/// never names the string.
const DECOY_REASON: &str = "a decoy string was sent through the model proxy";

/// What the decoy rule makes of a request.
#[derive(Debug, PartialEq, Eq)]
enum Screen {
    Clean,
    /// The body is compressed, so it cannot be read; refused (D-64).
    Compressed,
    /// A decoy is in the request line, a header or the body.
    Decoy,
}

/// Looks for decoys in the whole request: the request line (also with its
/// percent escapes undone), the headers, the raw body and, when the body is
/// JSON, every string in it.
fn screen(decoys: &Decoys, request: &Request, parsed: Option<&Value>) -> Screen {
    let target = percent_decoded(&request.target);
    if decoys.found(request.head.as_bytes()) || decoys.found(&target) {
        return Screen::Decoy;
    }
    let compressed = request.headers.iter().any(|(name, value)| {
        name == "content-encoding" && !value.trim().eq_ignore_ascii_case("identity")
    });
    if compressed {
        return Screen::Compressed;
    }
    if decoys.found(&request.body) || parsed.is_some_and(|body| decoys.found_in_json(body)) {
        return Screen::Decoy;
    }
    Screen::Clean
}

/// `text` with every `%XX` escape undone. Anything else, a `%` without two
/// hexadecimal digits included, is kept as it is.
fn percent_decoded(text: &str) -> Vec<u8> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = |b: u8| (b as char).to_digit(16);
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(high), Some(low)) = (hex(bytes[i + 1]), hex(bytes[i + 2])) {
                out.push((high * 16 + low) as u8);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    out
}

/// Headers that belong to one connection and are not passed on.
/// The header field that carries a call token over HTTP (§8.4).
pub(crate) const CALL_TOKEN: &str = "killhook-call-token";

/// Releases one call on a checked route: holds a final call for the final
/// hold; refuses it if the run is held or killed; signs its call token;
/// logs its release. `body` is what is digested: the body as sent, or for
/// an MCP call the body as forwarded with the token's value emptied
/// (D-194). Returns the call's identifier and its token, or why the call is
/// refused.
///
/// The latches are read again once the release is logged (D-265): an order
/// latched in between, after the first reading, refuses the call, which is
/// logged as refused, naming its release. Since a hold or a kill is latched
/// before its order is logged (D-258), every hold or kill logged before the
/// release is seen there. A halt, logged first (D-177), is not (#106).
fn release(
    state: &State,
    gate: &Gate,
    class: Class,
    method: &str,
    body: &[u8],
    url: &str,
    undo: Option<(&Undo, &str)>,
) -> Result<(String, String), NotReleased> {
    use sha2::{Digest, Sha256};
    if class == Class::Final && state.config.final_hold_ms > 0 {
        thread::sleep(Duration::from_millis(state.config.final_hold_ms));
    }
    match crate::latch::blocking(&gate.paths, &gate.name) {
        // For tests only: a test latches the run here (D-265).
        Ok(None) => crate::pause::before_release(),
        Ok(Some(latch)) => {
            return Err(NotReleased {
                message: format!(
                    "{} is {}, so this call was not released",
                    latch.name,
                    latch.state.as_str()
                ),
                reason: Refused::Latched,
                order: Some(latch.order),
                call_id: None,
            })
        }
        Err(e) => {
            return Err(NotReleased {
                message: format!("the latches cannot be read ({e}), so this call was not released"),
                reason: Refused::LatchUnreadable,
                order: None,
                call_id: None,
            })
        }
    }
    // The request target as the receiving system receives it (D-73).
    let after_scheme = url.split_once("://").map_or(url, |(_, rest)| rest);
    let target = after_scheme.find('/').map_or("/", |at| &after_scheme[at..]);
    let mut action = Vec::new();
    action.extend_from_slice(method.as_bytes());
    action.push(b'\n');
    action.extend_from_slice(target.as_bytes());
    action.push(b'\n');
    action.extend_from_slice(body);
    let digest = crate::sign::b64url_encode(&Sha256::digest(&action));
    let id = crate::names::new_record_id("c");
    let now = crate::util::now_ms();
    let token = json!({
        "type": "call",
        "v": killhook_proto::PROTOCOL_VERSION,
        "id": id,
        "name": gate.name,
        "digest": digest,
        "class": class.as_str(),
        "expires_at": crate::util::rfc3339(now + state.config.token_expiry_ms),
    });
    let mut record = json!({
        "type": "call_released",
        "call_id": id,
        "name": gate.name,
        "class": class.as_str(),
        "digest": digest,
        "at": crate::util::rfc3339(now),
    });
    // A compensable call's undo action, which the agent cannot change: the
    // operator's template, filled in with this call's identifier (D-204).
    if let (Class::Compensable, Some((undo, upstream))) = (class, undo) {
        record["undo"] = json!({ "method": undo.method, "url": undo.url(upstream, &id) });
    }
    // Logged before the call leaves: the check service relies on it.
    crate::audit::append(&gate.paths, &record).map_err(|e| NotReleased {
        message: format!("the release could not be logged ({e}), so this call was not released"),
        reason: Refused::ReleaseUnlogged,
        order: None,
        call_id: None,
    })?;
    match crate::latch::blocking(&gate.paths, &gate.name) {
        Ok(None) => Ok((id, gate.key.sign(&token))),
        Ok(Some(latch)) => Err(NotReleased {
            message: format!(
                "{} was {} by the time this call's release was logged, so it was not released",
                latch.name,
                latch.state.as_str()
            ),
            reason: Refused::LatchedAfterRelease,
            order: Some(latch.order),
            call_id: Some(id),
        }),
        Err(e) => Err(NotReleased {
            message: format!(
                "the latches cannot be read again once the release was logged ({e}), so this call was not released"
            ),
            reason: Refused::LatchUnreadable,
            order: None,
            call_id: Some(id),
        }),
    }
}

/// The refusal of a call while a latch covers the run (D-237,
/// `docs/WATCHDOG.md` part 7): any latch but a halt's, which lets use in
/// flight go on until its deadline (D-170). The latches are read as
/// D-260 reads them, the run's name and each prefix above it. A gate with
/// no run to log for, as in a proxy started alone, reads none.
fn latch_in_the_way(state: &State) -> Option<Refusal> {
    let (paths, name) = log_target(state)?;
    match crate::latch::covering(paths, name) {
        Ok(latches) => latches
            .into_iter()
            .rfind(|latch| latch.state != killhook_proto::NameState::Halting)
            .map(|latch| Refusal {
                message: format!(
                    "{} is {} by order {}, so this call was not forwarded",
                    latch.name,
                    latch.state.as_str(),
                    latch.order
                ),
                trip: None,
                reason: Refused::Latched,
                order: Some(latch.order),
            }),
        Err(e) => Some(Refusal {
            message: format!("the latches cannot be read ({e}), so this call was not forwarded"),
            trip: None,
            reason: Refused::LatchUnreadable,
            order: None,
        }),
    }
}

/// Why the gate did not release a call (D-263): with the release it logged
/// first, when the latches were read again after it (D-265).
struct NotReleased {
    message: String,
    reason: Refused,
    order: Option<String>,
    call_id: Option<String>,
}

/// Whether ureq refused a request because its agent was shut down, which it
/// checks before it makes or takes a connection and before anything is
/// written to one: the request was never sent (D-270).
fn shut_before_sending(error: &ureq::Error) -> bool {
    matches!(error, ureq::Error::Io(e)
        if e.kind() == io::ErrorKind::NotConnected && e.to_string() == "Agent is shut down")
}

/// Logs that a hold or kill closed a released call on a route that is not
/// MCP (D-270): `stage` is `before_sending`, `before_answer` or
/// `during_answer`. VioletFish's own entry. One that cannot be written is
/// lost, as a release that cannot be logged is never sent.
fn log_closed(gate: &Gate, call_id: &str, order: Option<&str>, stage: &str) {
    let _ = crate::audit::append(
        &gate.paths,
        &json!({
            "type": "call_closed",
            "call_id": call_id,
            "name": gate.name,
            "order": order,
            "stage": stage,
            "at": crate::util::now_rfc3339(),
        }),
    );
}

/// Logs a refusal by the gate (D-263): VioletFish's own entry, which
/// `audit::append` gives D-261's time. Nothing from the request: the route
/// only when it is one the run has, since a route that is not may be a
/// decoy (D-63). A refusal that cannot be logged is still a refusal.
fn log_refused(
    state: &State,
    route: Option<&str>,
    class: Option<Class>,
    reason: Refused,
    order: Option<&str>,
    status: u16,
    call_id: Option<&str>,
) {
    let Some((paths, name)) = log_target(state) else {
        return;
    };
    let mut refusals = state.refusals.lock().unwrap();
    refusals.total += 1;
    let cap = state.config.refusal_cap.unwrap_or(REFUSAL_CAP);
    if call_id.is_some() || refusals.logged < cap {
        let mut entry = json!({
        "type": "call_refused",
        "name": name,
        "route": route,
        "class": class.map(Class::as_str),
        "reason": reason.as_str(),
        "order": order,
        "status": status,
        "at": crate::util::now_rfc3339(),
        });
        if let Some(call_id) = call_id {
            entry["call_id"] = json!(call_id);
        }
        if crate::audit::append(paths, &entry).is_ok() {
            if call_id.is_none() {
                refusals.logged += 1;
            }
            return;
        }
    }
    refusals.count += 1;
    *refusals.reasons.entry(reason.as_str()).or_insert(0) += 1;
    if let Some(order) = order {
        refusals.orders.insert(order.to_string());
    }
}

/// Where the gate logs: the run's log, or the gate's own (D-263).
fn log_target(state: &State) -> Option<(&Paths, &str)> {
    match (&state.config.log, &state.config.gate) {
        (Some(log), _) => Some((&log.paths, log.name.as_str())),
        (None, Some(gate)) => Some((&gate.paths, gate.name.as_str())),
        (None, None) => None,
    }
}

/// Writes one `calls_refused` entry for the refusals not logged on their
/// own since the last, if there are any (D-266). If it cannot be written,
/// they stay counted for the next.
fn summarize_refusals(state: &State) {
    let Some((paths, name)) = log_target(state) else {
        return;
    };
    let mut refusals = state.refusals.lock().unwrap();
    if refusals.count == 0 {
        return;
    }
    let entry = json!({
        "type": "calls_refused",
        "name": name,
        "count": refusals.count,
        "reasons": refusals.reasons,
        "orders": refusals.orders,
        "total": refusals.total,
        "at": crate::util::now_rfc3339(),
    });
    if crate::audit::append(paths, &entry).is_ok() {
        refusals.count = 0;
        refusals.reasons.clear();
        refusals.orders.clear();
    }
}

const HOP_BY_HOP: [&str; 9] = [
    "connection",
    "keep-alive",
    "proxy-connection",
    "proxy-authenticate",
    "proxy-authorization",
    "te",
    "trailer",
    "transfer-encoding",
    "upgrade",
];

/// A refusal on an MCP route: a JSON-RPC error with the request's id, or
/// `null` when it is not known, code -31001, HTTP 403 (D-199).
fn respond_mcp(stream: &mut TcpStream, id: Option<&[u8]>, message: &str) -> io::Result<()> {
    respond_mcp_with(stream, "403 Forbidden", "", id, message)
}

/// A JSON-RPC refusal on an MCP route with another status and extra header
/// lines: the throttle's queue-full answer, 429 with `retry-after` (D-189;
/// D-199 as amended by the owner on 2026-12-21).
fn respond_mcp_with(
    stream: &mut TcpStream,
    status: &str,
    extra: &str,
    id: Option<&[u8]>,
    message: &str,
) -> io::Result<()> {
    let body = crate::mcp::refusal_body(id, message);
    write!(
        stream,
        "HTTP/1.1 {status}\r\ncontent-type: application/json\r\n{extra}content-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    )?;
    stream.flush()
}

/// A refusal in the shape of its route: a JSON-RPC error on an MCP route
/// (D-199), the providers' shape elsewhere.
fn refuse(stream: &mut TcpStream, mcp: Option<Option<&[u8]>>, message: &str) -> io::Result<()> {
    match mcp {
        Some(id) => respond_mcp(stream, id, message),
        None => respond_json(stream, "403 Forbidden", "killhook_refused", message),
    }
}

/// A released MCP call: what the gate needs to watch its answer (D-195,
/// D-196).
struct Released<'a> {
    gate: &'a Gate,
    call_id: String,
    token: String,
    /// When the gate stops waiting for the server's answer.
    until: Instant,
}

impl Released<'_> {
    /// Logs one of the gate's own entries about this call. They are
    /// VioletFish's, like `call_released`, and never hold the token.
    fn log(&self, kind: &str) {
        let _ = crate::audit::append(
            &self.gate.paths,
            &json!({
                "type": kind,
                "call_id": self.call_id,
                "name": self.gate.name,
                "at": crate::util::now_rfc3339(),
            }),
        );
    }
}

fn serve(state: &State, stream: TcpStream) -> io::Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(60)))?;
    let mut writer = stream.try_clone()?;
    let request = match read_request(&mut BufReader::new(stream)) {
        Ok(request) => request,
        Err(e) if e.kind() == io::ErrorKind::InvalidData => {
            return respond_json(
                &mut writer,
                "400 Bad Request",
                "invalid_request",
                &e.to_string(),
            );
        }
        Err(e) => return Err(e),
    };

    // "/<route>/<rest>" goes to "<upstream>/<rest>".
    let path = request.target.trim_start_matches('/');
    let (route, rest) = path.split_once('/').unwrap_or((path, ""));
    // A route marked as an MCP endpoint (D-190, D-191).
    let mcp_route = state.config.mcp.iter().any(|marked| marked == route);
    // The class of a checked route; and each refusal on record (D-263),
    // with the route only when the run has it.
    let class = state
        .config
        .checks
        .iter()
        .find(|(checked, _)| checked == route)
        .map(|(_, class)| *class);
    let known = state.routes.iter().any(|(name, _)| name == route);
    let refused = |reason: Refused, order: Option<&str>, status: u16, call_id: Option<&str>| {
        log_refused(
            state,
            known.then_some(route),
            class,
            reason,
            order,
            status,
            call_id,
        )
    };

    let parsed = serde_json::from_slice::<Value>(&request.body).ok();
    // The decoy rule reads the whole request before anything is done with
    // it, so that no part of a request carrying a decoy is forwarded or
    // repeated back, not even in the refusal of an unknown route. On an MCP
    // route the refusal is a JSON-RPC error whose id is null, since the id
    // too is part of the request.
    if let Some(decoys) = &state.config.decoys {
        let refusal = match screen(decoys, &request, parsed.as_ref()) {
            Screen::Clean => None,
            Screen::Compressed => {
                state.meter.lock().unwrap().refused += 1;
                Some(Refusal {
                    message: "a compressed request body (any content-encoding other than identity) cannot be read for decoy strings, so it is refused while the decoy rule is on".to_string(),
                    trip: None,
                    reason: Refused::Compressed,
                    order: None,
                })
            }
            Screen::Decoy => Some(state.meter.lock().unwrap().decoy_found()),
        };
        if let Some(refusal) = refusal {
            refused(refusal.reason, refusal.order.as_deref(), 403, None);
            let answered = refuse(&mut writer, mcp_route.then_some(None), &refusal.message);
            if let Some(trip) = refusal.trip {
                let _ = state.trips.lock().unwrap().send(trip);
            }
            return answered;
        }
    }

    let Some((_, upstream)) = state.routes.iter().find(|(name, _)| name == route) else {
        return respond_json(
            &mut writer,
            "404 Not Found",
            "not_found",
            &format!("no upstream is configured for `/{route}`"),
        );
    };
    let url = format!("{upstream}/{rest}");

    // On an MCP route the body is classed before anything else: a call, a
    // read, or refused (D-192).
    let message = if mcp_route {
        match crate::mcp::classify(&request.method, &request.headers, &request.body) {
            Ok(message) => Some(message),
            Err(message) => {
                refused(Refused::McpRefused, None, 403, None);
                return respond_mcp(&mut writer, message.id.as_deref(), &message.message);
            }
        }
    } else {
        None
    };
    let mcp_id = message.as_ref().map(|m| Some(m.id.as_slice()));

    // A throttle slows every request that would go, on every route and of
    // every method, before the budget and the loop breaker, so that a call
    // refused while it waited is not counted (D-181). Beyond the calls that
    // may wait, 429 at once (D-189); on an MCP route its body is a JSON-RPC
    // error with the request's id, the one refusal there that is not 403
    // (D-199 as amended by the owner on 2026-12-21).
    if let Err(beyond) = take_turn(state) {
        refused(Refused::ThrottleFull, None, 429, None);
        let status = "429 Too Many Requests";
        let retry_after = format!("retry-after: {}\r\n", beyond.retry_after);
        return match &message {
            Some(message) => respond_mcp_with(
                &mut writer,
                status,
                &retry_after,
                Some(&message.id),
                &beyond.message,
            ),
            None => respond_json_with(
                &mut writer,
                status,
                &retry_after,
                "killhook_refused",
                &beyond.message,
            ),
        };
    }

    let model = parsed
        .as_ref()
        .and_then(|body| body["model"].as_str())
        .map(str::to_string)
        .or_else(|| model_in_path(rest));
    // Only a call with a body can be a repeated model call.
    let hash = (!request.body.is_empty()).then(|| {
        let mut hasher = DefaultHasher::new();
        (&request.method, &url, &request.body).hash(&mut hasher);
        hasher.finish()
    });

    // A model call is a POST: providers bill nothing else. Any other request,
    // such as a HEAD or a GET a client sends to check the connection, passes
    // uncounted, unless the run is held (D-62). An MCP message is not a model
    // call: never counted or metered, and refused only while held (D-199).
    let model_call = request.method == "POST" && !mcp_route;
    // Every call, model calls included, is refused while a latch covers the
    // run that its supervisor has not applied: a gate that comes back from a
    // stop under the watchdog's latch sends nothing (D-237). A run its
    // supervisor held is refused as held, as before.
    // A call the gate releases reads the latches in its release, twice
    // (D-265), and is refused there.
    let releasing = class.is_some()
        && state.config.gate.is_some()
        && message
            .as_ref()
            .is_none_or(|message| message.kind == crate::mcp::Kind::Call);
    let latched = if releasing {
        None
    } else {
        latch_in_the_way(state)
    };
    let (admitted, agent, closes) = {
        let mut meter = state.meter.lock().unwrap();
        let admitted = match (&meter.tripped, latched) {
            (None, Some(refusal)) => {
                meter.refused += 1;
                Err(refusal)
            }
            _ if model_call => meter.admit(&state.config, hash, model.as_deref()),
            _ => meter.pass_other(),
        };
        (admitted, state.agent.lock().unwrap().clone(), meter.closes)
    };
    // The order whose hold or kill shut down the client this call was
    // admitted with, if one has since (D-270).
    let closed_by = || {
        let meter = state.meter.lock().unwrap();
        (meter.closes != closes).then(|| meter.closed_by.clone())
    };
    if let Err(refusal) = admitted {
        refused(refusal.reason, refusal.order.as_deref(), 403, None);
        let answered = refuse(&mut writer, mcp_id, &refusal.message);
        if let Some(trip) = refusal.trip {
            let _ = state.trips.lock().unwrap().send(trip);
        }
        return answered;
    }

    // The commit check's gate: a call on a checked route leaves with a
    // call token, after its release is logged (part 1). On an MCP route only
    // a `tools/call` is a call, and its token goes in its body (D-192,
    // D-193).
    let mcp_call = message
        .as_ref()
        .filter(|message| message.kind == crate::mcp::Kind::Call);
    let mut body = request.body;
    let mut token = None;
    let mut released = None;
    // A released call on a route that is not MCP: its id, for `call_closed`.
    let mut sent_call = None;
    match (class, &state.config.gate) {
        (Some(class), Some(gate)) if !mcp_route || mcp_call.is_some() => {
            let (digested, at) = match mcp_call {
                Some(message) => message.with_empty_token(&body),
                None => (Vec::new(), 0),
            };
            let digested_body = if mcp_call.is_some() { &digested } else { &body };
            let undo = state
                .config
                .undos
                .iter()
                .find(|(undone, _)| undone == route)
                .map(|(_, undo)| (undo, upstream.as_str()));
            match release(
                state,
                gate,
                class,
                &request.method,
                digested_body,
                &url,
                undo,
            ) {
                Ok((call_id, signed)) => {
                    if mcp_call.is_some() {
                        body = crate::mcp::put_token(&digested, at, &signed);
                        released = Some(Released {
                            gate,
                            call_id,
                            token: signed,
                            until: Instant::now()
                                + Duration::from_millis(state.config.mcp_drain_ms),
                        });
                    } else {
                        token = Some(signed);
                        sent_call = Some((gate, call_id));
                    }
                }
                Err(not) => {
                    if model_call {
                        state.meter.lock().unwrap().complete(
                            &state.config,
                            hash,
                            false,
                            None,
                            model.as_deref(),
                        );
                    }
                    refused(
                        not.reason,
                        not.order.as_deref(),
                        403,
                        not.call_id.as_deref(),
                    );
                    return refuse(&mut writer, mcp_id, &not.message);
                }
            }
        }
        // A `tools/call` never leaves without a token. `run` and the
        // supervisor refuse `--mcp` without `--check`, so this is a guard.
        _ if mcp_call.is_some() => {
            refused(Refused::McpUnchecked, None, 403, None);
            return respond_mcp(
                &mut writer,
                mcp_id.flatten(),
                "this MCP route is not checked, so its tools/call cannot be released (D-191)",
            );
        }
        _ => {}
    }
    if token.is_some() || released.is_some() {
        if let Some(hook) = &state.config.before_send {
            (hook.0)();
        }
    } else if let Some(refusal) = latch_in_the_way(state) {
        // Read again just before the call goes (D-237): a released call was
        // read twice already, in its release (D-265).
        if model_call {
            state.meter.lock().unwrap().complete(
                &state.config,
                hash,
                false,
                None,
                model.as_deref(),
            );
        }
        refused(refusal.reason, refusal.order.as_deref(), 403, None);
        return refuse(&mut writer, mcp_id, &refusal.message);
    }

    // The key goes into the URL last, after the loop hash, the model and
    // the gate's digest have used it: from here the URL is a secret.
    let places = state.config.places(route, class.is_some());
    let url = with_query_keys(&url, &state.config.held_keys, route, &places);
    let mut builder = ureq::http::Request::builder()
        .method(request.method.as_str())
        .uri(&url);
    for (name, value) in &request.headers {
        let skip = HOP_BY_HOP.contains(&name.as_str())
            || matches!(
                name.as_str(),
                "host" | "content-length" | "accept-encoding" | "expect" | CALL_TOKEN
            );
        if !skip {
            let value = held_value_on(&state.config.held_keys, route, &places, name, value);
            builder = builder.header(name, value.as_ref());
        }
    }
    // On an MCP route the token is in the body only, never in a header
    // field (D-193).
    if let Some(token) = &token {
        builder = builder.header(CALL_TOKEN, token.as_str());
    }
    // Ask for an uncompressed answer so that usage can be read from it.
    builder = builder.header("accept-encoding", "identity");
    // A released MCP call goes by the client a hold never shuts down, and
    // only until its drain runs out (D-196).
    let agent = match &released {
        Some(_) => state.mcp_agent.clone(),
        None => agent,
    };
    // Neither error is repeated: it may hold the URL, and with it a key.
    let outcome = builder.body(body).ok().map(|upstream_request| {
        let upstream_request = match &released {
            Some(call) => agent
                .configure_request(upstream_request)
                .timeout_global(Some(call.until.saturating_duration_since(Instant::now())))
                .build(),
            None => upstream_request,
        };
        agent.run(upstream_request)
    });
    let mut response = match outcome {
        Some(Ok(response)) => response,
        Some(Err(error)) if sent_call.is_some() && closed_by().is_some() => {
            // A hold or kill shut the client down after this call's
            // release was logged (D-270). Refused before any connection
            // was made, it was never sent.
            let order = closed_by().flatten();
            let unsent = shut_before_sending(&error);
            if let Some((gate, call_id)) = &sent_call {
                log_closed(
                    gate,
                    call_id,
                    order.as_deref(),
                    if unsent {
                        "before_sending"
                    } else {
                        "before_answer"
                    },
                );
            }
            if model_call {
                state.meter.lock().unwrap().complete(
                    &state.config,
                    hash,
                    false,
                    None,
                    model.as_deref(),
                );
            }
            if unsent {
                return refuse(
                    &mut writer,
                    None,
                    &format!(
                        "{} was stopped by order {} after this call was released and before it left, so it was not sent",
                        state.config.gate.as_ref().map_or("the run", |g| g.name.as_str()),
                        order.as_deref().unwrap_or("unknown"),
                    ),
                );
            }
            return respond_json(
                &mut writer,
                "502 Bad Gateway",
                "upstream_unreachable",
                &format!("could not reach the provider on route `{route}`"),
            );
        }
        _ => {
            if model_call {
                state.meter.lock().unwrap().complete(
                    &state.config,
                    hash,
                    false,
                    None,
                    model.as_deref(),
                );
            }
            if let Some(call) = &released {
                if Instant::now() >= call.until {
                    call.log("mcp_drain_ended");
                }
            }
            return respond_json(
                &mut writer,
                "502 Bad Gateway",
                "upstream_unreachable",
                &format!("could not reach the provider on route `{route}`"),
            );
        }
    };

    let status = response.status();
    let content_type = response
        .headers()
        .get("content-type")
        .and_then(|value| value.to_str().ok())
        .unwrap_or("")
        .to_string();
    let no_body = request.method == "HEAD" || matches!(status.as_u16(), 204 | 304);
    let mut head = format!(
        "HTTP/1.1 {} {}\r\n",
        status.as_u16(),
        status.canonical_reason().unwrap_or("")
    );
    let mut cut_in_head = false;
    for (name, value) in response.headers() {
        let name = name.as_str();
        // The agent never sees a call token (§8.4), not even one a
        // receiving system sends back.
        if HOP_BY_HOP.contains(&name)
            || name == CALL_TOKEN
            || (name == "content-length" && !no_body)
        {
            continue;
        }
        if let Ok(value) = value.to_str() {
            // Nor in any other header field of a released MCP call's answer
            // (D-195).
            if released
                .as_ref()
                .is_some_and(|call| value.contains(call.token.as_str()))
            {
                cut_in_head = true;
                continue;
            }
            head.push_str(&format!("{name}: {value}\r\n"));
        }
    }
    if !no_body {
        head.push_str("transfer-encoding: chunked\r\n");
    }
    head.push_str("connection: close\r\n\r\n");

    if let Some(call) = &released {
        if cut_in_head {
            call.log("mcp_token_cut");
        }
        return pass_released(&mut writer, &head, no_body, &mut response, call);
    }

    let mut scanner = UsageScanner::new(&content_type);
    // Whether the answer failed on the receiver's side, not the agent's.
    let mut cut = false;
    // Pass the body through as it arrives, so a stream stays a stream.
    let passed = (|| -> io::Result<()> {
        writer.write_all(head.as_bytes())?;
        if no_body {
            return writer.flush();
        }
        let mut reader = response.body_mut().as_reader();
        let mut chunk = [0u8; 16 * 1024];
        loop {
            let n = reader.read(&mut chunk).inspect_err(|_| cut = true)?;
            if n == 0 {
                break;
            }
            scanner.feed(&chunk[..n]);
            write!(writer, "{n:x}\r\n")?;
            writer.write_all(&chunk[..n])?;
            writer.write_all(b"\r\n")?;
            writer.flush()?;
        }
        writer.write_all(b"0\r\n\r\n")?;
        writer.flush()
    })();
    // A hold or kill closed the answer of a released call (D-270).
    if let (true, Some((gate, call_id))) = (passed.is_err() && cut, &sent_call) {
        if let Some(order) = closed_by() {
            log_closed(gate, call_id, order.as_deref(), "during_answer");
        }
    }
    // Whatever was used is counted, even if the agent hung up half way.
    if model_call {
        let trip = state.meter.lock().unwrap().complete(
            &state.config,
            hash,
            status.is_success(),
            scanner.finish(),
            model.as_deref(),
        );
        if let Some(trip) = trip {
            let _ = state.trips.lock().unwrap().send(trip);
        }
    }
    passed
}

/// Passes a released MCP call's answer to the agent as it arrives, and
/// keeps its connection to the server until the answer ends, whatever
/// happens on the agent's side, up to the drain (D-196):
///
/// - the agent hangs up: the rest of the answer is read and discarded;
/// - the answer holds the call's token: it is cut before the token, the
///   agent's connection is closed, the cut is logged, and the rest of the
///   answer is read and discarded (D-195);
/// - the drain runs out: the connection to the server is closed, which the
///   server takes as a cancellation, and that is logged.
fn pass_released(
    writer: &mut TcpStream,
    head: &str,
    no_body: bool,
    response: &mut ureq::http::Response<ureq::Body>,
    call: &Released,
) -> io::Result<()> {
    let mut cut = crate::mcp::TokenCut::new(&call.token);
    // Whether the agent is still being written to.
    let mut open = true;
    let send = |writer: &mut TcpStream, bytes: &[u8], open: &mut bool| {
        if !*open || bytes.is_empty() {
            return;
        }
        // A frozen agent cannot keep the gate past the drain.
        let left = call
            .until
            .saturating_duration_since(Instant::now())
            .max(Duration::from_millis(1));
        let sent = writer
            .set_write_timeout(Some(left))
            .and_then(|_| write!(writer, "{:x}\r\n", bytes.len()))
            .and_then(|_| writer.write_all(bytes))
            .and_then(|_| writer.write_all(b"\r\n"))
            .and_then(|_| writer.flush());
        if sent.is_err() {
            *open = false;
        }
    };
    let left = call
        .until
        .saturating_duration_since(Instant::now())
        .max(Duration::from_millis(1));
    if writer
        .set_write_timeout(Some(left))
        .and_then(|_| writer.write_all(head.as_bytes()))
        .and_then(|_| writer.flush())
        .is_err()
    {
        open = false;
    }
    if no_body {
        return Ok(());
    }
    let mut reader = response.body_mut().as_reader();
    let mut chunk = [0u8; 16 * 1024];
    let mut ended = false;
    loop {
        let n = match reader.read(&mut chunk) {
            Ok(0) => {
                ended = true;
                break;
            }
            Ok(n) => n,
            Err(e) => {
                let timed_out = e
                    .get_ref()
                    .and_then(|inner| inner.downcast_ref::<ureq::Error>())
                    .is_some_and(|inner| matches!(inner, ureq::Error::Timeout(_)));
                if timed_out || Instant::now() >= call.until {
                    call.log("mcp_drain_ended");
                }
                break;
            }
        };
        if cut.found() {
            continue;
        }
        let pass = cut.feed(&chunk[..n]);
        send(writer, &pass, &mut open);
        if cut.found() {
            call.log("mcp_token_cut");
            open = false;
            let _ = writer.shutdown(std::net::Shutdown::Both);
        }
    }
    if ended && !cut.found() {
        let rest = cut.finish();
        send(writer, &rest, &mut open);
        if open {
            let _ = writer.write_all(b"0\r\n\r\n").and_then(|_| writer.flush());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn held_key_replaces_only_its_placeholder_in_the_providers_header() {
        let held = [HeldKey::new("killhook-held".into(), "sk-real".into())];
        let value = |route, name, value| held_value(&held, route, name, value).into_owned();
        assert_eq!(value("anthropic", "x-api-key", "killhook-held"), "sk-real");
        assert_eq!(
            value("openai", "authorization", "Bearer killhook-held"),
            "Bearer sk-real"
        );
        // Any other value, header or route is passed on as written.
        assert_eq!(value("anthropic", "x-api-key", "sk-own"), "sk-own");
        assert_eq!(
            value("anthropic", "authorization", "Bearer killhook-held"),
            "Bearer killhook-held"
        );
        assert_eq!(
            value("openai", "x-api-key", "killhook-held"),
            "killhook-held"
        );
        assert_eq!(
            value("custom", "x-api-key", "killhook-held"),
            "killhook-held"
        );
        assert_eq!(
            value("openai", "authorization", "killhook-held"),
            "killhook-held"
        );
    }

    #[test]
    fn several_held_keys_each_have_their_own_placeholder() {
        assert_eq!(placeholder("A_KEY", 1), "killhook-held");
        assert_eq!(placeholder("A_KEY", 2), "killhook-held-A_KEY");
        let held = [
            HeldKey::new(placeholder("A_KEY", 2), "sk-a".into()),
            HeldKey::new(placeholder("B_KEY", 2), "sk-b".into()),
        ];
        assert_eq!(
            held_value(&held, "anthropic", "x-api-key", "killhook-held-B_KEY"),
            "sk-b"
        );
    }

    #[test]
    fn a_held_key_is_never_printed() {
        let config = Config {
            held_keys: vec![HeldKey::new("killhook-held".into(), "sk-secret-9".into())],
            ..Config::default()
        };
        let printed = format!("{config:?}");
        assert!(!printed.contains("sk-secret-9"), "{printed}");
        assert!(printed.contains("<held>"), "{printed}");
    }

    fn config(budget: Option<Budget>, loop_limit: Option<u32>) -> Config {
        Config {
            budget,
            loop_limit,
            prices: parse_prices(
                r#"{"big-": {"input": 10, "output": 50}, "big-mini": {"input": 1, "output": 5}}"#,
            )
            .unwrap(),
            ..Config::default()
        }
    }

    fn used(input: u64, output: u64) -> Option<Usage> {
        Some(Usage { input, output })
    }

    #[test]
    fn budgets_parse() {
        assert_eq!(Budget::parse("40calls"), Ok(Budget::Calls(40)));
        assert_eq!(Budget::parse("250000tok"), Ok(Budget::Tokens(250_000)));
        assert_eq!(Budget::parse("2.50usd"), Ok(Budget::Usd(2.5)));
        for bad in [
            "", "40", "calls", "-1calls", "1.5tok", "nanusd", "-2usd", "5 usd",
        ] {
            assert!(Budget::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn other_requests_are_not_counted_and_are_refused_only_when_held() {
        let config = config(Some(Budget::Calls(1)), None);
        let mut meter = Meter::default();
        assert!(meter.pass_other().is_ok());
        assert!(meter.admit(&config, Some(1), None).is_ok());
        // At the cap, a request that is not a model call still passes.
        assert!(meter.pass_other().is_ok());
        assert_eq!((meter.calls, meter.refused), (1, 0));
        // Once the run is held, it is refused, without tripping again.
        let refusal = meter.admit(&config, Some(2), None).unwrap_err();
        assert!(refusal.trip.is_some());
        let refusal = meter.pass_other().unwrap_err();
        assert!(refusal.trip.is_none());
        assert!(refusal.message.starts_with("this run is held"));
        assert_eq!(meter.calls, 1);
    }

    #[test]
    fn call_budget_refuses_exactly_at_the_cap() {
        let config = config(Some(Budget::Calls(3)), None);
        let mut meter = Meter::default();
        for _ in 0..3 {
            assert!(meter.admit(&config, Some(1), None).is_ok());
        }
        let refusal = meter.admit(&config, Some(1), None).unwrap_err();
        assert_eq!(refusal.trip.as_ref().map(|t| t.rule), Some("budget"));
        assert_eq!(meter.calls, 3, "the refused call is not counted as made");
        // Further calls are refused without tripping again.
        let again = meter.admit(&config, Some(2), None).unwrap_err();
        assert!(again.trip.is_none());
        assert_eq!(meter.refused, 2);
    }

    #[test]
    fn token_budget_counts_what_the_provider_reports() {
        let config = config(Some(Budget::Tokens(1000)), None);
        let mut meter = Meter::default();
        assert!(meter.admit(&config, None, None).is_ok());
        meter.complete(&config, None, true, used(600, 399), None);
        assert!(
            meter.admit(&config, None, None).is_ok(),
            "999 is below the cap"
        );
        meter.complete(&config, None, true, used(1, 0), None);
        assert!(meter.admit(&config, None, None).is_err(), "1000 is the cap");
    }

    #[test]
    fn dollar_budget_uses_the_longest_matching_price() {
        let config = config(Some(Budget::Usd(1.0)), None);
        let mut meter = Meter::default();
        assert!(meter.admit(&config, None, Some("big-1")).is_ok());
        // 10,000 in at 10 per million and 10,000 out at 50 per million.
        meter.complete(&config, None, true, used(10_000, 10_000), Some("big-1"));
        assert!((meter.usd - 0.6).abs() < 1e-9);
        assert!(meter.admit(&config, None, Some("big-mini-2")).is_ok());
        meter.complete(
            &config,
            None,
            true,
            used(100_000, 60_000),
            Some("big-mini-2"),
        );
        assert!((meter.usd - 1.0).abs() < 1e-9, "{}", meter.usd);
        assert!(meter.admit(&config, None, Some("big-1")).is_err());
    }

    #[test]
    fn dollar_budget_refuses_a_model_with_no_price() {
        let config = config(Some(Budget::Usd(1.0)), None);
        let mut meter = Meter::default();
        let refusal = meter.admit(&config, None, Some("other-model")).unwrap_err();
        assert!(refusal.trip.is_none(), "refused, but the run is not held");
        assert!(refusal.message.contains("no price"));
        assert!(meter.admit(&config, None, Some("big-1")).is_ok());
    }

    #[test]
    fn loop_trips_on_the_nth_identical_call_and_not_before() {
        let config = config(None, Some(3));
        let mut meter = Meter::default();
        for _ in 0..2 {
            assert!(meter.admit(&config, Some(7), None).is_ok());
            meter.complete(&config, Some(7), true, None, None);
        }
        let refusal = meter.admit(&config, Some(7), None).unwrap_err();
        assert_eq!(refusal.trip.map(|t| t.rule), Some("loop"));
        assert_eq!(meter.calls, 2);
    }

    #[test]
    fn a_different_call_resets_the_count() {
        let config = config(None, Some(3));
        let mut meter = Meter::default();
        for hash in [7, 7, 8, 7, 7, 8, 8] {
            assert!(meter.admit(&config, Some(hash), None).is_ok(), "{hash}");
            meter.complete(&config, Some(hash), true, None, None);
        }
        assert!(meter.admit(&config, Some(8), None).is_err());
    }

    #[test]
    fn retries_of_a_failed_call_are_not_a_loop() {
        let config = config(None, Some(3));
        let mut meter = Meter::default();
        for _ in 0..6 {
            assert!(meter.admit(&config, Some(7), None).is_ok());
            meter.complete(&config, Some(7), false, None, None);
        }
        // Calls without a body are never counted.
        for _ in 0..6 {
            assert!(meter.admit(&config, None, None).is_ok());
        }
    }

    #[test]
    fn a_trip_is_remembered() {
        let config = config(None, Some(2));
        let mut meter = Meter::default();
        assert!(meter.admit(&config, Some(7), None).is_ok());
        meter.complete(&config, Some(7), true, None, None);
        assert!(meter.admit(&config, Some(7), None).is_err());
        assert!(meter.tripped.is_some());
    }

    #[test]
    fn usage_is_read_from_both_providers_shapes() {
        let anthropic = json!({"usage": {"input_tokens": 10, "cache_read_input_tokens": 90, "output_tokens": 25}});
        assert_eq!(usage_in(&anthropic), used(100, 25));
        let openai =
            json!({"usage": {"prompt_tokens": 12, "completion_tokens": 30, "total_tokens": 42}});
        assert_eq!(usage_in(&openai), used(12, 30));
        let responses = json!({"type": "response.completed", "response": {"usage": {"input_tokens": 5, "output_tokens": 6}}});
        assert_eq!(usage_in(&responses), used(5, 6));
        assert_eq!(usage_in(&json!({"usage": null})), None);
        assert_eq!(usage_in(&json!({"id": "x"})), None);
    }

    #[test]
    fn usage_is_followed_through_a_stream_split_anywhere() {
        let stream = concat!(
            "event: message_start\n",
            "data: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":40,\"output_tokens\":1}}}\n\n",
            "data: {\"type\":\"content_block_delta\",\"delta\":{\"text\":\"hi\"}}\n\n",
            "data: {\"type\":\"message_delta\",\"usage\":{\"output_tokens\":17}}\n\n",
            "data: [DONE]\n\n",
        );
        for size in [1, 7, 64, stream.len()] {
            let mut scanner = UsageScanner::new("text/event-stream; charset=utf-8");
            for piece in stream.as_bytes().chunks(size) {
                scanner.feed(piece);
            }
            assert_eq!(scanner.finish(), used(40, 17), "chunk size {size}");
        }
        let mut whole = UsageScanner::new("application/json");
        whole.feed(br#"{"usage":{"input_tokens":3,"#);
        whole.feed(br#""output_tokens":4}}"#);
        assert_eq!(whole.finish(), used(3, 4));
    }

    #[test]
    fn upstreams_and_prices_parse() {
        assert_eq!(
            parse_upstream("stub=http://127.0.0.1:9/"),
            Ok(("stub".to_string(), "http://127.0.0.1:9".to_string()))
        );
        assert!(parse_upstream("stub").is_err());
        assert!(parse_upstream("Bad-Name=http://x").is_err());
        assert!(parse_upstream("stub=ftp://x").is_err());
        assert!(parse_prices("[]").is_err());
        assert!(parse_prices(r#"{"m": {"input": 1}}"#).is_err());
        assert!(parse_prices(r#"{"m": {"input": -1, "output": 1}}"#).is_err());
        let routes = Config {
            upstreams: vec![
                ("anthropic".into(), "http://stub".into()),
                ("local".into(), "http://l".into()),
            ],
            ..Config::default()
        }
        .routes();
        assert_eq!(
            routes[0],
            ("anthropic".to_string(), "http://stub".to_string())
        );
        assert_eq!(routes.len(), 3);
    }

    const DECOY: &str = "Q7vK2pX9mLw4Rt8ZbN3c";

    fn decoys() -> Decoys {
        Decoys::new(&[DECOY.to_string()]).unwrap()
    }

    fn screened(raw: &str) -> Screen {
        let request = read_request(&mut BufReader::new(raw.as_bytes())).unwrap();
        let parsed = serde_json::from_slice::<Value>(&request.body).ok();
        screen(&decoys(), &request, parsed.as_ref())
    }

    fn post(headers: &str, body: &str) -> String {
        format!(
            "POST /anthropic/v1/messages HTTP/1.1\r\nhost: x\r\n{headers}content-length: {}\r\n\r\n{body}",
            body.len()
        )
    }

    #[test]
    fn a_clean_request_passes_the_decoy_rule() {
        assert_eq!(
            screened(&post("", r#"{"model":"m","messages":"hi"}"#)),
            Screen::Clean
        );
        assert_eq!(
            screened(&post("content-encoding: identity\r\n", "{}")),
            Screen::Clean
        );
    }

    #[test]
    fn a_decoy_is_found_in_the_body_the_head_and_the_target() {
        let body = format!(r#"{{"messages":"key {DECOY}"}}"#);
        assert_eq!(screened(&post("", &body)), Screen::Decoy);
        assert_eq!(
            screened(&post(&format!("x-note: {DECOY}\r\n"), "{}")),
            Screen::Decoy
        );
        // A header name keeps its case for the scan, though it is forwarded
        // in lower case.
        assert_eq!(
            screened(&post(&format!("X-{DECOY}: 1\r\n"), "{}")),
            Screen::Decoy
        );
        let get = format!("GET /anthropic/v1/models?q={DECOY} HTTP/1.1\r\nhost: x\r\n\r\n");
        assert_eq!(screened(&get), Screen::Decoy);
        // Percent escapes in the target are undone before the scan.
        let escaped: String = DECOY.bytes().map(|b| format!("%{b:02X}")).collect();
        let get = format!("GET /anthropic/v1/models?q={escaped} HTTP/1.1\r\nhost: x\r\n\r\n");
        assert_eq!(screened(&get), Screen::Decoy);
        // An unknown route is screened too, before it is echoed in a 404.
        let get = format!("GET /{DECOY}/v1 HTTP/1.1\r\nhost: x\r\n\r\n");
        assert_eq!(screened(&get), Screen::Decoy);
    }

    #[test]
    fn a_decoy_split_across_two_chunks_is_found() {
        let body = format!(r#"{{"messages":"key {DECOY}"}}"#);
        // Split in the middle of the decoy, and at every byte of it.
        for cut in body.find(DECOY).unwrap()..body.find(DECOY).unwrap() + DECOY.len() {
            let (a, b) = body.split_at(cut);
            let raw = format!(
                "POST /anthropic/v1/messages HTTP/1.1\r\ntransfer-encoding: chunked\r\n\r\n{:x}\r\n{a}\r\n{:x}\r\n{b}\r\n0\r\n\r\n",
                a.len(),
                b.len()
            );
            assert_eq!(screened(&raw), Screen::Decoy, "cut at {cut}");
        }
    }

    #[test]
    fn a_decoy_behind_a_json_escape_is_found() {
        let body = format!(
            r#"{{"messages":"key \u{:04x}{}"}}"#,
            DECOY.as_bytes()[0],
            &DECOY[1..]
        );
        assert_eq!(screened(&post("", &body)), Screen::Decoy);
    }

    #[test]
    fn a_compressed_body_is_refused_unless_its_head_holds_a_decoy() {
        for encoding in ["gzip", "deflate", "br", "zstd", "GZIP", "identity, gzip"] {
            let raw = post(
                &format!("content-encoding: {encoding}\r\n"),
                "\x1f\u{8b}...",
            );
            assert_eq!(screened(&raw), Screen::Compressed, "{encoding}");
        }
        let raw = post(
            &format!("content-encoding: gzip\r\nx-note: {DECOY}\r\n"),
            "\x1f\u{8b}...",
        );
        assert_eq!(screened(&raw), Screen::Decoy);
    }

    #[test]
    fn a_decoy_trips_the_hold_once_until_a_reset() {
        let mut meter = Meter::default();
        let first = meter.decoy_found();
        assert_eq!(first.trip.as_ref().map(|t| t.rule), Some("decoy"));
        assert!(!first.message.contains(DECOY));
        let again = meter.decoy_found();
        assert!(again.trip.is_none(), "held already: no second trip");
        assert_eq!(meter.refused, 2);
        assert_eq!(meter.calls, 0);
        // What a reset does to the proxy: the next decoy trips again.
        meter.tripped = None;
        assert!(meter.decoy_found().trip.is_some());
    }

    #[test]
    fn decoys_in_the_config_are_never_printed() {
        let config = Config {
            decoys: Some(decoys()),
            ..Config::default()
        };
        let printed = format!("{config:?}");
        assert!(!printed.contains(DECOY), "{printed}");
    }

    #[test]
    fn request_reader_handles_lengths_and_chunks() {
        let plain = b"POST /anthropic/v1/messages HTTP/1.1\r\nHost: x\r\nContent-Length: 5\r\n\r\nhelloEXTRA";
        let request = read_request(&mut BufReader::new(&plain[..])).unwrap();
        assert_eq!(request.method, "POST");
        assert_eq!(request.target, "/anthropic/v1/messages");
        assert_eq!(request.body, b"hello");
        let chunked = b"POST /x HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n2;ext=1\r\nde\r\n0\r\n\r\n";
        let request = read_request(&mut BufReader::new(&chunked[..])).unwrap();
        assert_eq!(request.body, b"abcde");
        assert!(read_request(&mut BufReader::new(&b"GARBAGE\r\n\r\n"[..])).is_err());
        assert!(read_request(&mut BufReader::new(&b"GET / HTTP/1.1\r\nHost: x"[..])).is_err());
        let huge = format!(
            "POST /x HTTP/1.1\r\nContent-Length: {}\r\n\r\n",
            MAX_REQUEST_BODY + 1
        );
        assert!(read_request(&mut BufReader::new(huge.as_bytes())).is_err());
    }

    // ---- Item V: providers through the proxy (docs/PROVIDERS.md) ----

    /// D-140: where a held key travels on a route the operator adds.
    #[test]
    fn key_places_parse_and_refuse_what_they_must() {
        assert_eq!(
            parse_upstream_key("gemini=header:x-goog-api-key,query:key"),
            Ok((
                "gemini".to_string(),
                vec![
                    Place::Header("x-goog-api-key".into()),
                    Place::Query("key".into())
                ]
            ))
        );
        assert_eq!(
            parse_upstream_key("deepseek=bearer"),
            Ok(("deepseek".to_string(), vec![Place::Bearer]))
        );
        for bad in [
            "gemini",
            "gemini=",
            "Gemini=bearer",
            "gemini=basic",
            "gemini=header:",
            "gemini=header:X-Goog-Api-Key",
            "gemini=query:",
            "gemini=query:a b",
            "gemini=bearer,bearer",
            // The built-in routes keep their places (D-54).
            "anthropic=bearer",
            "openai=header:x-api-key",
            // Headers the proxy sets itself, or that belong to one connection.
            "gemini=header:host",
            "gemini=header:content-length",
            "gemini=header:accept-encoding",
            "gemini=header:expect",
            "gemini=header:connection",
            "gemini=header:transfer-encoding",
            "gemini=header:killhook-call-token",
        ] {
            assert!(parse_upstream_key(bad).is_err(), "{bad}");
        }
    }

    /// D-141, D-149: `--key-env NAME@route...` ties a key to its routes.
    /// Only ANTHROPIC_API_KEY and OPENAI_API_KEY may name none, and go to
    /// their own route; any other key without routes is refused.
    #[test]
    fn key_env_routes_parse() {
        assert_eq!(
            parse_key_env("G@gemini@geminioai"),
            Ok(("G".into(), vec!["gemini".into(), "geminioai".into()]))
        );
        assert_eq!(
            parse_key_env("ANTHROPIC_API_KEY"),
            Ok(("ANTHROPIC_API_KEY".into(), vec!["anthropic".into()]))
        );
        assert_eq!(
            parse_key_env("OPENAI_API_KEY"),
            Ok(("OPENAI_API_KEY".into(), vec!["openai".into()]))
        );
        // A default is by variable name only, and any route may be named.
        assert_eq!(
            parse_key_env("OPENAI_API_KEY@xai"),
            Ok(("OPENAI_API_KEY".into(), vec!["xai".into()]))
        );
        let unscoped = parse_key_env("GEMINI_API_KEY").unwrap_err();
        assert!(
            unscoped.contains("--key-env GEMINI_API_KEY@<route>"),
            "{unscoped}"
        );
        for bad in [
            "",
            "1KEY",
            "A-KEY",
            "KILLHOOK_X",
            "K",
            "G@",
            "G@Gemini",
            "G@gemini@gemini",
            "@gemini",
        ] {
            assert!(parse_key_env(bad).is_err(), "{bad}");
        }
    }

    fn routed_keys() -> (Config, [HeldKey; 4]) {
        let keys = [
            HeldKey::for_routes(
                placeholder("G", 4),
                "g-secret".into(),
                vec!["gemini".into()],
            ),
            HeldKey::for_routes(
                placeholder("D", 4),
                "d-secret".into(),
                vec!["deepseek".into()],
            ),
            HeldKey::for_routes(placeholder("R", 4), "r-secret".into(), vec!["recv".into()]),
            HeldKey::for_routes(
                placeholder("O", 4),
                "o-secret".into(),
                vec!["openai".into()],
            ),
        ];
        let config = Config {
            key_places: vec![
                (
                    "gemini".into(),
                    vec![
                        Place::Header("x-goog-api-key".into()),
                        Place::Query("key".into()),
                    ],
                ),
                ("deepseek".into(), vec![Place::Bearer]),
            ],
            held_keys: keys.to_vec(),
            ..Config::default()
        };
        (config, keys)
    }

    #[test]
    fn a_held_key_goes_only_to_its_routes_and_its_places() {
        let (config, _) = routed_keys();
        let value = |route: &str, checked: bool, name: &str, value: &str| {
            let places = config.places(route, checked);
            held_value_on(&config.held_keys, route, &places, name, value).into_owned()
        };
        assert_eq!(
            value("gemini", false, "x-goog-api-key", "killhook-held-G"),
            "g-secret"
        );
        // Not in a place the route has, or not the route's key: as written.
        assert_eq!(
            value("gemini", false, "authorization", "Bearer killhook-held-G"),
            "Bearer killhook-held-G"
        );
        assert_eq!(
            value("deepseek", false, "authorization", "Bearer killhook-held-G"),
            "Bearer killhook-held-G"
        );
        assert_eq!(
            value("deepseek", false, "authorization", "Bearer killhook-held-D"),
            "Bearer d-secret"
        );
        assert_eq!(
            value("gemini", false, "x-goog-api-key", "killhook-held-D"),
            "killhook-held-D"
        );
        assert_eq!(
            value("openai", false, "authorization", "Bearer killhook-held-O"),
            "Bearer o-secret"
        );
        assert_eq!(
            value("deepseek", false, "authorization", "Bearer killhook-held-O"),
            "Bearer killhook-held-O"
        );
        // A checked route gets only a key scoped to it, as a bearer token
        // (D-149): never another route's key.
        assert_eq!(
            value("recv", true, "authorization", "Bearer killhook-held-R"),
            "Bearer r-secret"
        );
        for other in ["O", "D", "G"] {
            let sent = format!("Bearer killhook-held-{other}");
            assert_eq!(value("recv", true, "authorization", &sent), sent);
        }
        // An added route with no places sends the placeholder as written,
        // even its own key's.
        let local = HeldKey::for_routes(
            "killhook-held-L".into(),
            "l-secret".into(),
            vec!["local".into()],
        );
        let places = config.places("local", false);
        assert_eq!(
            held_value_on(
                &[local],
                "local",
                &places,
                "authorization",
                "Bearer killhook-held-L"
            ),
            "Bearer killhook-held-L"
        );
    }

    #[test]
    fn a_query_key_is_put_in_only_where_its_placeholder_is() {
        let (mut config, _) = routed_keys();
        config.held_keys[0] = HeldKey::for_routes(
            placeholder("G", 4),
            "g+/=&secret".into(),
            vec!["gemini".into()],
        );
        let swap = |route: &str, url: &str| {
            let places = config.places(route, false);
            with_query_keys(url, &config.held_keys, route, &places)
        };
        let base = "https://g.example/v1beta/models/m:streamGenerateContent";
        assert_eq!(
            swap("gemini", &format!("{base}?alt=sse&key=killhook-held-G")),
            format!("{base}?alt=sse&key=g%2B%2F%3D%26secret")
        );
        for unchanged in [
            base.to_string(),
            format!("{base}?alt=sse"),
            format!("{base}?other=killhook-held-G"),
            format!("{base}?key=killhook-held-D"),
            format!("{base}?key=not-a-placeholder"),
        ] {
            assert_eq!(swap("gemini", &unchanged), unchanged);
        }
        // A route without a query place never gets a key in its URL.
        let deepseek = "https://d.example/chat/completions?key=killhook-held-D";
        assert_eq!(swap("deepseek", deepseek), deepseek);
    }

    /// D-142: Gemini's own usage shape.
    #[test]
    fn gemini_usage_metadata_is_read() {
        let gemini = json!({"candidates": [], "usageMetadata": {
            "promptTokenCount": 9, "toolUsePromptTokenCount": 2,
            "candidatesTokenCount": 5, "thoughtsTokenCount": 2,
            "cachedContentTokenCount": 4, "totalTokenCount": 18}});
        assert_eq!(usage_in(&gemini), used(11, 7));
        let plain = json!({"usageMetadata": {"promptTokenCount": 3, "candidatesTokenCount": 4}});
        assert_eq!(usage_in(&plain), used(3, 4));
        assert_eq!(usage_in(&json!({"usageMetadata": {}})), None);
        assert_eq!(usage_in(&json!({"usageMetadata": null})), None);
    }

    #[test]
    fn a_json_array_response_is_read_element_by_element() {
        let body = concat!(
            r#"[{"candidates":[],"usageMetadata":{"promptTokenCount":9,"candidatesTokenCount":1}},"#,
            "\r\n",
            r#"{"candidates":[],"usageMetadata":{"promptTokenCount":9,"toolUsePromptTokenCount":2,"candidatesTokenCount":5,"thoughtsTokenCount":2}}]"#
        );
        let mut scanner = UsageScanner::new("application/json; charset=UTF-8");
        for piece in body.as_bytes().chunks(13) {
            scanner.feed(piece);
        }
        assert_eq!(scanner.finish(), used(11, 7));
    }

    #[test]
    fn sse_comments_ids_and_crlf_line_ends_are_ignored() {
        let stream = concat!(
            ": ping\r\n\r\n",
            ":HTTP_STATUS/200\r\n",
            "id: 1\r\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\"hi\"}}]}\r\n\r\n",
            "id: 2\r\n",
            "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":11,\"completion_tokens\":7}}\r\n\r\n",
            "data: [DONE]\r\n\r\n",
        );
        for size in [1, 5, stream.len()] {
            let mut scanner = UsageScanner::new("text/event-stream");
            for piece in stream.as_bytes().chunks(size) {
                scanner.feed(piece);
            }
            assert_eq!(scanner.finish(), used(11, 7), "chunk size {size}");
        }
    }

    /// D-144.
    #[test]
    fn the_model_can_come_from_the_path() {
        assert_eq!(
            model_in_path("v1beta/models/gemini-2.5-flash:streamGenerateContent?alt=sse")
                .as_deref(),
            Some("gemini-2.5-flash")
        );
        assert_eq!(
            model_in_path("v1beta/models/m:generateContent").as_deref(),
            Some("m")
        );
        for none in [
            "v1/chat/completions",
            "v1beta/models/m",
            "v1beta/models/:generateContent",
            "v1beta/models",
            "v1/x?q=models/m:generateContent",
        ] {
            assert_eq!(model_in_path(none), None, "{none}");
        }
    }

    /// D-145.
    #[test]
    fn a_dollar_budget_refuses_a_call_that_names_no_model() {
        let usd = config(Some(Budget::Usd(1.0)), None);
        let mut meter = Meter::default();
        let refusal = meter.admit(&usd, None, None).unwrap_err();
        assert!(refusal.trip.is_none(), "refused, but the run is not held");
        assert!(refusal.message.contains("no model"), "{}", refusal.message);
        // Other budgets do not need a model.
        let tokens = config(Some(Budget::Tokens(10)), None);
        assert!(Meter::default().admit(&tokens, None, None).is_ok());
    }

    /// D-143.
    #[test]
    fn under_a_token_or_dollar_budget_a_call_with_unread_usage_holds_the_run() {
        for budget in [Budget::Tokens(1000), Budget::Usd(1.0)] {
            let config = config(Some(budget), None);
            let mut meter = Meter::default();
            assert!(meter.admit(&config, None, Some("big-1")).is_ok());
            // A failed call bills nothing, and holds nothing.
            assert_eq!(
                meter.complete(&config, None, false, None, Some("big-1")),
                None
            );
            assert!(meter.admit(&config, None, Some("big-1")).is_ok());
            let trip = meter
                .complete(&config, None, true, None, Some("big-1"))
                .expect("a trip");
            assert_eq!(trip.rule, "budget");
            assert!(
                trip.reason.contains("usage could not be read"),
                "{}",
                trip.reason
            );
            assert!(trip.reason.contains("include_usage"), "{}", trip.reason);
            let refused = meter.admit(&config, None, Some("big-1")).unwrap_err();
            assert!(
                refused.message.starts_with("this run is held"),
                "{}",
                refused.message
            );
            assert!(refused.trip.is_none());
        }
        // Under a call budget, or none, such a call is only counted unmetered.
        for budget in [Some(Budget::Calls(5)), None] {
            let config = config(budget, None);
            let mut meter = Meter::default();
            assert!(meter.admit(&config, None, None).is_ok());
            assert_eq!(meter.complete(&config, None, true, None, None), None);
            assert_eq!(meter.unmetered, 1);
            assert!(meter.admit(&config, None, None).is_ok());
        }
    }

    /// A one-connection-at-a-time HTTP server for the proxy's own tests.
    /// `stream` answers with events every 50 ms until the client goes; the
    /// time its connection ended is sent on the channel.
    fn upstream(stream: bool) -> (u16, Receiver<std::time::Instant>) {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let (ended, receiver) = mpsc::channel();
        thread::spawn(move || {
            for connection in listener.incoming().flatten() {
                let ended = ended.clone();
                thread::spawn(move || {
                    let mut writer = connection.try_clone().unwrap();
                    let _ = read_request(&mut BufReader::new(connection));
                    if !stream {
                        let body = r#"{"usage":{"prompt_tokens":1,"completion_tokens":1}}"#;
                        let _ = write!(
                            writer,
                            "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{body}",
                            body.len()
                        );
                        return;
                    }
                    let _ = write!(
                        writer,
                        "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ntransfer-encoding: chunked\r\n\r\n"
                    );
                    loop {
                        let event = "data: {\"choices\":[]}\n\n";
                        let sent = write!(writer, "{:x}\r\n{event}\r\n", event.len())
                            .and_then(|_| writer.flush());
                        if sent.is_err() {
                            let _ = ended.send(std::time::Instant::now());
                            return;
                        }
                        thread::sleep(Duration::from_millis(50));
                    }
                });
            }
        });
        (port, receiver)
    }

    fn send(port: u16, request: &str) -> TcpStream {
        let mut client = TcpStream::connect(("127.0.0.1", port)).unwrap();
        client
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        client.write_all(request.as_bytes()).unwrap();
        client
    }

    fn answer(port: u16, request: &str) -> String {
        let mut text = String::new();
        let _ = send(port, request).read_to_string(&mut text);
        text
    }

    fn call(route: &str, path: &str) -> String {
        let body = r#"{"model":"m","stream":true}"#;
        format!(
            "POST /{route}/{path} HTTP/1.1\r\nhost: x\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{body}",
            body.len()
        )
    }

    /// D-146: a hold or kill closes the streams in flight and refuses new
    /// calls until a reset.
    #[test]
    fn halt_closes_the_streams_in_flight_and_refuses_new_calls_until_cleared() {
        let (streaming, ended) = upstream(true);
        let (plain, _) = upstream(false);
        let (proxy, _trips) = Proxy::start(Config {
            upstreams: vec![
                ("slow".into(), format!("http://127.0.0.1:{streaming}")),
                ("quick".into(), format!("http://127.0.0.1:{plain}")),
            ],
            ..Config::default()
        })
        .unwrap();
        let mut client = send(proxy.port(), &call("slow", "v1/chat"));
        let mut first = [0u8; 64];
        assert!(client.read(&mut first).unwrap() > 0, "the stream started");
        let halted = std::time::Instant::now();
        proxy.halt("held by order o-1");
        // The upstream connection is closed, and so is the agent's.
        let closed = ended
            .recv_timeout(Duration::from_secs(2))
            .expect("the upstream connection was closed");
        assert!(closed.duration_since(halted) < Duration::from_secs(2));
        let mut rest = Vec::new();
        let _ = client.read_to_end(&mut rest);
        assert!(
            !String::from_utf8_lossy(&rest).ends_with("0\r\n\r\n"),
            "the agent's stream was ended as if complete"
        );
        // New calls are refused while held, and pass after a reset.
        let refused = answer(proxy.port(), &call("quick", "v1/chat"));
        assert!(refused.starts_with("HTTP/1.1 403"), "{refused}");
        assert!(refused.contains("held by order o-1"), "{refused}");
        proxy.clear();
        let passed = answer(proxy.port(), &call("quick", "v1/chat"));
        assert!(passed.starts_with("HTTP/1.1 200"), "{passed}");
    }

    /// D-170: a halt order refuses new calls but leaves the streams in
    /// flight to finish (Table 4), unlike a hold or kill (D-146).
    #[test]
    fn refuse_new_refuses_new_calls_and_leaves_streams_in_flight() {
        let (streaming, ended) = upstream(true);
        let (plain, _) = upstream(false);
        let (proxy, _trips) = Proxy::start(Config {
            upstreams: vec![
                ("slow".into(), format!("http://127.0.0.1:{streaming}")),
                ("quick".into(), format!("http://127.0.0.1:{plain}")),
            ],
            ..Config::default()
        })
        .unwrap();
        let mut client = send(proxy.port(), &call("slow", "v1/chat"));
        let mut first = [0u8; 64];
        assert!(client.read(&mut first).unwrap() > 0, "the stream started");
        proxy.refuse_new("halting by order o-3");
        // New calls are refused at once.
        let refused = answer(proxy.port(), &call("quick", "v1/chat"));
        assert!(refused.starts_with("HTTP/1.1 403"), "{refused}");
        assert!(refused.contains("halting by order o-3"), "{refused}");
        // The stream in flight goes on: its upstream connection is not
        // closed, and the agent keeps reading events.
        assert!(
            ended.recv_timeout(Duration::from_millis(500)).is_err(),
            "the upstream connection was closed"
        );
        let mut more = [0u8; 64];
        assert!(client.read(&mut more).unwrap() > 0, "the stream goes on");
        // At the deadline the escalation closes it, as a kill does.
        proxy.halt("killed at the halt's deadline");
        ended
            .recv_timeout(Duration::from_secs(2))
            .expect("the upstream connection was closed at the escalation");
    }

    fn throttled_proxy(rate: f64, queue: Option<usize>) -> Proxy {
        let (plain, _) = upstream(false);
        let (proxy, _trips) = Proxy::start(Config {
            upstreams: vec![("quick".into(), format!("http://127.0.0.1:{plain}"))],
            throttle_rate: Some(rate),
            throttle_queue: queue,
            ..Config::default()
        })
        .unwrap();
        proxy
    }

    fn quick(i: usize) -> String {
        let body = format!(r#"{{"model":"m","n":{i}}}"#);
        format!(
            "POST /quick/v1/chat HTTP/1.1\r\nhost: x\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{body}",
            body.len()
        )
    }

    /// D-180, D-181: no throttle without a rate; with one, calls start one
    /// interval apart, every method alike, and a reset ends it.
    #[test]
    fn a_throttle_spaces_calls_by_the_rate_until_it_ends() {
        let (proxy, _trips) = Proxy::start(Config::default()).unwrap();
        assert!(!proxy.throttle("o-1"), "no rate, no throttle");
        assert!(proxy.stats()["throttle"].is_null());

        // 600 a minute: one call each 100 ms.
        let proxy = throttled_proxy(600.0, None);
        let began = Instant::now();
        for i in 0..3 {
            assert!(answer(proxy.port(), &quick(i)).starts_with("HTTP/1.1 200"));
        }
        assert!(
            began.elapsed() < Duration::from_millis(150),
            "not throttled yet"
        );
        assert!(proxy.throttle("o-1"));
        assert_eq!(proxy.stats()["throttle"]["order"], "o-1");
        assert_eq!(proxy.stats()["throttle"]["queue"], 600);
        let began = Instant::now();
        for i in 3..6 {
            assert!(answer(proxy.port(), &quick(i)).starts_with("HTTP/1.1 200"));
        }
        let get = "GET /quick/v1/models HTTP/1.1\r\nhost: x\r\n\r\n";
        assert!(answer(proxy.port(), get).starts_with("HTTP/1.1 200"));
        // Four requests, the first of which may wait for the last call
        // before the throttle: at least three intervals.
        assert!(
            began.elapsed() >= Duration::from_millis(290),
            "{:?}",
            began.elapsed()
        );
        proxy.end_throttle();
        assert!(proxy.stats()["throttle"].is_null());
        let began = Instant::now();
        for i in 6..9 {
            assert!(answer(proxy.port(), &quick(i)).starts_with("HTTP/1.1 200"));
        }
        assert!(began.elapsed() < Duration::from_millis(150));
    }

    /// D-189, D-182: beyond the calls that may wait, 429 at once with a
    /// retry-after and the run not held; a hold refuses those waiting.
    #[test]
    fn calls_beyond_the_queue_get_429_and_a_hold_refuses_those_waiting() {
        // 6 a minute, one may wait.
        let proxy = Arc::new(throttled_proxy(6.0, Some(1)));
        assert!(proxy.throttle("o-2"));
        assert!(answer(proxy.port(), &quick(0)).starts_with("HTTP/1.1 200"));
        let port = proxy.port();
        let waiting = thread::spawn(move || answer(port, &quick(1)));
        thread::sleep(Duration::from_millis(200));
        assert_eq!(proxy.stats()["throttle"]["waiting"], 1);
        let began = Instant::now();
        let refused = answer(proxy.port(), &quick(2));
        assert!(began.elapsed() < Duration::from_secs(1));
        assert!(refused.starts_with("HTTP/1.1 429"), "{refused}");
        let retry: u64 = refused
            .lines()
            .find_map(|line| line.strip_prefix("retry-after: "))
            .and_then(|value| value.trim().parse().ok())
            .expect("a retry-after");
        assert!((1..=10).contains(&retry), "{retry}");
        assert!(
            refused.contains("KillHook: this run is throttled"),
            "{refused}"
        );
        assert!(proxy.stats()["tripped"].is_null(), "the run is not held");
        assert_eq!(proxy.stats()["refused"], 1);

        let held = Instant::now();
        proxy.halt("held by order o-3");
        let answered = waiting.join().unwrap();
        assert!(held.elapsed() < Duration::from_secs(1));
        assert!(answered.starts_with("HTTP/1.1 403"), "{answered}");
        assert!(answered.contains("held by order o-3"), "{answered}");
        // The hold replaced the throttle (D-183).
        assert!(proxy.stats()["throttle"].is_null());
        assert_eq!(proxy.stats()["calls"], 1);
    }

    /// D-183: a waiting call goes on at once when the throttle ends.
    #[test]
    fn a_waiting_call_goes_at_once_when_the_throttle_ends() {
        let proxy = Arc::new(throttled_proxy(6.0, None));
        assert!(proxy.throttle("o-4"));
        assert!(answer(proxy.port(), &quick(0)).starts_with("HTTP/1.1 200"));
        let port = proxy.port();
        let waiting = thread::spawn(move || answer(port, &quick(1)));
        thread::sleep(Duration::from_millis(200));
        let ended = Instant::now();
        proxy.clear();
        assert!(waiting.join().unwrap().starts_with("HTTP/1.1 200"));
        assert!(ended.elapsed() < Duration::from_secs(1));
    }

    #[test]
    fn throttle_options_parse() {
        assert_eq!(parse_throttle_rate("120"), Ok(120.0));
        assert_eq!(parse_throttle_rate("0.5"), Ok(0.5));
        for bad in ["0", "-1", "nan", "inf", "", "fast"] {
            assert!(parse_throttle_rate(bad).is_err(), "{bad}");
        }
        assert_eq!(parse_throttle_queue("1"), Ok(1));
        for bad in ["0", "-1", "1.5", ""] {
            assert!(parse_throttle_queue(bad).is_err(), "{bad}");
        }
        let queue = |rate: f64, set: Option<usize>| {
            Config {
                throttle_rate: Some(rate),
                throttle_queue: set,
                ..Config::default()
            }
            .throttle_queue()
        };
        assert_eq!(queue(2.0, None), 2);
        assert_eq!(queue(0.5, None), 1);
        assert_eq!(queue(6.5, None), 7);
        assert_eq!(queue(6.0, Some(1)), 1);
    }

    /// A halt does not replace the reason a breaker gave.
    #[test]
    fn halt_keeps_a_breakers_reason() {
        let (proxy, _trips) = Proxy::start(Config::default()).unwrap();
        proxy.state.meter.lock().unwrap().tripped = Some("budget of 2 calls reached".into());
        proxy.halt("held by order o-2");
        assert_eq!(proxy.stats()["tripped"], "budget of 2 calls reached");
    }

    /// A loopback port held for the whole test, where nothing answers: each
    /// connection is closed at once, unread, so the proxy gets no response.
    /// The listener stays bound, so no other test can take the port, as one
    /// dropped after binding could be (issue #78). A socket bound without
    /// listening would do on Linux, but on macOS a connection to it hangs.
    fn closed_port() -> (TcpListener, u16) {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let held = listener.try_clone().unwrap();
        thread::spawn(move || {
            for connection in held.incoming() {
                drop(connection);
            }
        });
        (listener, port)
    }

    /// The 502 for an unreachable upstream names the route only: the URL
    /// may hold a key (D-140).
    #[test]
    fn an_unreachable_upstream_is_named_by_its_route_only() {
        let (_held, port) = closed_port();
        let (proxy, _trips) = Proxy::start(Config {
            upstreams: vec![("gemini".into(), format!("http://127.0.0.1:{port}"))],
            key_places: vec![("gemini".into(), vec![Place::Query("key".into())])],
            held_keys: vec![HeldKey::for_routes(
                HELD_PLACEHOLDER.into(),
                "q-secret-77".into(),
                vec!["gemini".into()],
            )],
            ..Config::default()
        })
        .unwrap();
        let get = "GET /gemini/v1beta/models?key=killhook-held HTTP/1.1\r\nhost: x\r\n\r\n";
        let answered = answer(proxy.port(), get);
        assert!(answered.starts_with("HTTP/1.1 502"), "{answered}");
        assert!(answered.contains("route `gemini`"), "{answered}");
        assert!(!answered.contains("q-secret-77"), "{answered}");
        assert!(!answered.contains(&port.to_string()), "{answered}");
    }

    // ---- Item X3: the call token in MCP `_meta` (docs/MCP-CALL-TOKEN.md) ----

    use crate::mcp::{self, TOKEN_KEY};
    use sha2::{Digest, Sha256};

    const RUN: &str = "anl://tester/agent/r-1";

    /// A Warden key and a state directory of the test's own.
    fn mcp_gate(tag: &str) -> (Gate, std::path::PathBuf) {
        let root = std::env::temp_dir().join(format!("kh-mcp-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let paths = Paths::from_dirs(&root.join("state"), &root.join("sock"));
        paths.ensure().unwrap();
        let gate = Gate {
            key: Arc::new(Identity::generate().unwrap()),
            name: RUN.to_string(),
            paths,
        };
        (gate, root)
    }

    /// What a stub MCP server received.
    struct Seen {
        target: String,
        headers: Vec<(String, String)>,
        body: String,
    }

    impl Seen {
        fn token(&self) -> Option<String> {
            let body: Value = serde_json::from_str(&self.body).ok()?;
            body["params"]["_meta"][TOKEN_KEY]
                .as_str()
                .map(str::to_string)
        }
    }

    type Answer = dyn Fn(&Seen, &mut TcpStream) -> io::Result<()> + Send + Sync;

    /// A stub MCP server on loopback. Each request it receives is sent on
    /// the first channel; whether its answer was written to the end (true)
    /// or the client went first (false), on the second.
    fn mcp_upstream(answer: Arc<Answer>) -> (u16, Receiver<Seen>, Receiver<bool>) {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let (seen_tx, seen) = mpsc::channel();
        let (ended_tx, ended) = mpsc::channel();
        thread::spawn(move || {
            for connection in listener.incoming().flatten() {
                let (seen_tx, ended_tx, answer) =
                    (seen_tx.clone(), ended_tx.clone(), Arc::clone(&answer));
                thread::spawn(move || {
                    let mut writer = connection.try_clone().unwrap();
                    let Ok(request) = read_request(&mut BufReader::new(connection)) else {
                        return;
                    };
                    let got = Seen {
                        target: request.target,
                        headers: request.headers,
                        body: String::from_utf8_lossy(&request.body).into_owned(),
                    };
                    let done = answer(&got, &mut writer).is_ok();
                    let _ = seen_tx.send(got);
                    let _ = ended_tx.send(done);
                });
            }
        });
        (port, seen, ended)
    }

    fn json_answer(writer: &mut TcpStream, body: &str) -> io::Result<()> {
        write!(
            writer,
            "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{body}",
            body.len()
        )?;
        writer.flush()
    }

    /// An SSE answer: each piece is one chunk, sent `every` apart.
    fn sse_answer(writer: &mut TcpStream, pieces: &[String], every: Duration) -> io::Result<()> {
        write!(
            writer,
            "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ntransfer-encoding: chunked\r\n\r\n"
        )?;
        writer.flush()?;
        for piece in pieces {
            write!(writer, "{:x}\r\n{piece}\r\n", piece.len())?;
            writer.flush()?;
            thread::sleep(every);
        }
        writer.write_all(b"0\r\n\r\n")?;
        writer.flush()
    }

    fn progress(n: usize) -> String {
        format!("data: {{\"jsonrpc\":\"2.0\",\"method\":\"notifications/progress\",\"params\":{{\"progress\":{n}}}}}\n\n")
    }

    fn result_event() -> String {
        "data: {\"jsonrpc\":\"2.0\",\"id\":7,\"result\":{\"content\":[{\"type\":\"text\",\"text\":\"ok\"}]}}\n\n".to_string()
    }

    fn mcp_proxy(gate: &Gate, port: u16, configure: impl FnOnce(&mut Config)) -> Proxy {
        let mut config = Config {
            upstreams: vec![("tools".into(), format!("http://127.0.0.1:{port}"))],
            checks: vec![("tools".into(), Class::Final)],
            mcp: vec!["tools".into()],
            final_hold_ms: 0,
            token_expiry_ms: DEFAULT_TOKEN_EXPIRY_MS,
            mcp_drain_ms: 5_000,
            gate: Some(gate.clone()),
            ..Config::default()
        };
        configure(&mut config);
        Proxy::start(config).unwrap().0
    }

    fn mcp_body(method: &str, params: &str) -> String {
        format!(r#"{{"jsonrpc":"2.0","id":7,"method":"{method}","params":{params}}}"#)
    }

    fn tools_call() -> String {
        mcp_body(
            "tools/call",
            r#"{"name":"append","arguments":{"line":"one","n":123456789012345678901234567890},"_meta":{"progressToken":"p-1"}}"#,
        )
    }

    fn mcp_post(body: &str, extra: &str) -> String {
        format!(
            "POST /tools/mcp HTTP/1.1\r\nhost: x\r\ncontent-type: application/json\r\naccept: application/json, text/event-stream\r\nmcp-protocol-version: {}\r\n{extra}content-length: {}\r\n\r\n{body}",
            mcp::PROTOCOL_VERSION,
            body.len()
        )
    }

    /// The body of an answer the proxy wrote with a content-length.
    fn answer_body(answer: &str) -> Value {
        let body = &answer[answer.find("\r\n\r\n").expect("a head") + 4..];
        serde_json::from_str(body).unwrap_or_else(|e| panic!("{e}: {answer}"))
    }

    fn entries(gate: &Gate, kind: &str) -> Vec<Value> {
        crate::audit::read_all(&gate.paths)
            .unwrap()
            .into_iter()
            .filter(|entry| entry["type"] == kind)
            .collect()
    }

    /// D-193, D-194: a `tools/call` leaves with its token as the first
    /// member of `params._meta`, in no header field, every other byte the
    /// agent's; the token verifies under the Warden's key, and its digest is
    /// D-73's over the body as forwarded with the token's value emptied.
    #[test]
    fn an_mcp_call_leaves_with_its_token_in_meta_and_its_digest_over_the_emptied_body() {
        let (gate, root) = mcp_gate("splice");
        let (port, seen, _) = mcp_upstream(Arc::new(|seen: &Seen, writer: &mut TcpStream| {
            assert!(seen.token().is_some());
            json_answer(
                writer,
                r#"{"jsonrpc":"2.0","id":7,"result":{"content":[{"type":"text","text":"ok"}]}}"#,
            )
        }));
        let proxy = mcp_proxy(&gate, port, |_| {});
        let body = tools_call();
        let answered = answer(
            proxy.port(),
            &mcp_post(&body, "killhook-call-token: forged\r\n"),
        );
        assert!(answered.starts_with("HTTP/1.1 200"), "{answered}");
        assert!(answered.contains("\"text\":\"ok\""), "{answered}");

        let seen = seen.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(seen.target, "/mcp");
        assert!(
            seen.headers.iter().all(|(name, _)| name != CALL_TOKEN),
            "{:?}",
            seen.headers
        );
        let token = seen.token().expect("a token in params._meta");
        assert_eq!(
            seen.body,
            body.replacen(
                r#""_meta":{"#,
                &format!(r#""_meta":{{"{TOKEN_KEY}":"{token}","#),
                1
            )
        );
        let payload = crate::warden::verify(&gate.key.public_b64(), &token).unwrap();
        assert_eq!(payload["type"], "call");
        assert_eq!(payload["class"], "final");
        assert_eq!(payload["name"], RUN);
        let emptied = seen.body.replacen(&format!("\"{token}\""), "\"\"", 1);
        let digest = crate::sign::b64url_encode(&Sha256::digest(
            format!("POST\n/mcp\n{emptied}").as_bytes(),
        ));
        assert_eq!(payload["digest"], digest.as_str());
        let released = entries(&gate, "call_released");
        assert_eq!(released.len(), 1, "{released:?}");
        assert_eq!(released[0]["call_id"], payload["id"]);
        assert_eq!(released[0]["digest"], digest.as_str());
        assert!(!answered.contains(&token));
        let _ = std::fs::remove_dir_all(root);
    }

    /// D-192: a read passes with no token and no release record, its body
    /// as the agent sent it.
    #[test]
    fn an_mcp_read_passes_without_a_token_or_a_release() {
        let (gate, root) = mcp_gate("read");
        let (port, seen, _) = mcp_upstream(Arc::new(|_: &Seen, writer: &mut TcpStream| {
            json_answer(writer, r#"{"jsonrpc":"2.0","id":7,"result":{"tools":[]}}"#)
        }));
        let proxy = mcp_proxy(&gate, port, |_| {});
        let body = mcp_body("tools/list", "{}");
        let answered = answer(proxy.port(), &mcp_post(&body, ""));
        assert!(answered.starts_with("HTTP/1.1 200"), "{answered}");
        let seen = seen.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(seen.body, body);
        assert!(seen.token().is_none());
        assert!(entries(&gate, "call_released").is_empty());
        let _ = std::fs::remove_dir_all(root);
    }

    /// D-199, D-192, Table 12, D-62: a refusal on an MCP route is a JSON-RPC
    /// error with the request's id, code -31001, HTTP 403, and nothing
    /// reaches the server: a method off the allow-list; any request while
    /// the run is held; a call while a latch covers the run.
    #[test]
    fn a_refusal_on_an_mcp_route_is_a_json_rpc_error_with_the_requests_id() {
        let (gate, root) = mcp_gate("refusal");
        let (port, seen, _) = mcp_upstream(Arc::new(|_: &Seen, writer: &mut TcpStream| {
            json_answer(writer, r#"{"jsonrpc":"2.0","id":7,"result":{}}"#)
        }));
        let proxy = mcp_proxy(&gate, port, |_| {});
        let refused = |body: &str, expected: &str| {
            let answered = answer(proxy.port(), &mcp_post(body, ""));
            assert!(answered.starts_with("HTTP/1.1 403"), "{answered}");
            let error = answer_body(&answered);
            assert_eq!(error["jsonrpc"], "2.0", "{error}");
            assert_eq!(error["id"], 7, "{error}");
            assert_eq!(error["error"]["code"], mcp::REFUSAL_CODE, "{error}");
            let message = error["error"]["message"].as_str().unwrap();
            assert!(message.starts_with("KillHook: "), "{message}");
            assert!(message.contains(expected), "{expected:?} not in {message}");
        };
        refused(&mcp_body("tasks/get", r#"{"taskId":"t"}"#), "tasks/get");
        // A body that is not one request: id null.
        let answered = answer(proxy.port(), &mcp_post("[]", ""));
        assert!(answered.starts_with("HTTP/1.1 403"), "{answered}");
        assert!(answer_body(&answered)["id"].is_null());
        // A latch on the run: the call is not released.
        crate::latch::set(
            &gate.paths,
            &crate::latch::Latch {
                name: RUN.to_string(),
                state: killhook_proto::NameState::Held,
                order: "o-9".into(),
                reason: "test".into(),
                at: crate::util::now_rfc3339(),
            },
        )
        .unwrap();
        refused(&tools_call(), "not released");
        crate::latch::clear_covered(&gate.paths, RUN).unwrap();
        // The run held at the gate: every request is refused.
        proxy.halt("held by order o-1");
        refused(&tools_call(), "held by order o-1");
        refused(&mcp_body("tools/list", "{}"), "held by order o-1");
        assert!(seen.recv_timeout(Duration::from_millis(300)).is_err());
        assert!(entries(&gate, "call_released").is_empty());
        let _ = std::fs::remove_dir_all(root);
    }

    /// D-199: under a calls, token or dollar budget, MCP requests are not
    /// counted, and an answer with no usage does not hold the run.
    #[test]
    fn mcp_requests_are_not_counted_or_metered() {
        let (gate, root) = mcp_gate("meter");
        let (port, _seen, _) = mcp_upstream(Arc::new(|_: &Seen, writer: &mut TcpStream| {
            json_answer(
                writer,
                r#"{"jsonrpc":"2.0","id":7,"result":{"content":[]}}"#,
            )
        }));
        for budget in [Budget::Calls(1), Budget::Tokens(1), Budget::Usd(0.01)] {
            let proxy = mcp_proxy(&gate, port, |config| {
                config.budget = Some(budget);
                config.prices = parse_prices(r#"{"m": {"input": 1, "output": 1}}"#).unwrap();
            });
            for body in [
                tools_call(),
                mcp_body("tools/list", "{}"),
                tools_call(),
                tools_call(),
            ] {
                let answered = answer(proxy.port(), &mcp_post(&body, ""));
                assert!(
                    answered.starts_with("HTTP/1.1 200"),
                    "{budget:?}: {answered}"
                );
            }
            let stats = proxy.stats();
            assert_eq!(stats["calls"], 0, "{budget:?}: {stats}");
            assert!(stats["tripped"].is_null(), "{budget:?}: {stats}");
        }
        let _ = std::fs::remove_dir_all(root);
    }

    /// D-195: an answer that holds the call's token, in JSON or split
    /// across two chunks of an SSE stream, is cut before the token reaches
    /// the agent, and the cut is logged.
    #[test]
    fn an_answer_holding_the_token_is_cut_before_it_and_logged() {
        let (gate, root) = mcp_gate("cut");
        let echo_json: Arc<Answer> = Arc::new(|seen: &Seen, writer: &mut TcpStream| {
            let token = seen.token().unwrap();
            json_answer(
                writer,
                &format!(
                    r#"{{"jsonrpc":"2.0","id":7,"result":{{"content":[],"_meta":{{"{TOKEN_KEY}":"{token}"}}}}}}"#
                ),
            )
        });
        let echo_sse: Arc<Answer> = Arc::new(|seen: &Seen, writer: &mut TcpStream| {
            let token = seen.token().unwrap();
            let event = format!(
                "data: {{\"jsonrpc\":\"2.0\",\"id\":7,\"result\":{{\"echo\":\"{token}\"}}}}\n\n"
            );
            let at = event.find(&token).unwrap() + token.len() / 2;
            let pieces = [
                progress(1),
                event[..at].to_string(),
                event[at..].to_string(),
                progress(2),
            ];
            sse_answer(writer, &pieces, Duration::from_millis(50))
        });
        for (form, echo) in [("json", echo_json), ("sse", echo_sse)] {
            let (port, seen, ended) = mcp_upstream(echo);
            let proxy = mcp_proxy(&gate, port, |_| {});
            let answered = answer(proxy.port(), &mcp_post(&tools_call(), ""));
            let token = seen
                .recv_timeout(Duration::from_secs(5))
                .unwrap()
                .token()
                .unwrap();
            assert!(!answered.contains(&token), "{form}: {answered}");
            assert!(
                !answered.contains(&token[..token.len() / 2 + 1]),
                "{form}: {answered}"
            );
            assert!(answered.starts_with("HTTP/1.1 200"), "{form}: {answered}");
            assert!(
                !answered.ends_with("0\r\n\r\n"),
                "{form}: ended as if complete"
            );
            // The server's answer is read to its end all the same (D-196).
            assert_eq!(
                ended.recv_timeout(Duration::from_secs(5)),
                Ok(true),
                "{form}"
            );
            let id = crate::warden::verify(&gate.key.public_b64(), &token).unwrap()["id"].clone();
            let cuts = entries(&gate, "mcp_token_cut");
            assert!(
                cuts.iter().any(|cut| cut["call_id"] == id),
                "{form}: {cuts:?}"
            );
            assert!(cuts.iter().all(|cut| !cut.to_string().contains(&token)));
        }
        let _ = std::fs::remove_dir_all(root);
    }

    /// Reads until the agent's connection ends; whether the chunked body
    /// ended as complete.
    fn read_to_end_complete(client: &mut TcpStream) -> (String, bool) {
        let mut rest = Vec::new();
        let _ = client.read_to_end(&mut rest);
        let text = String::from_utf8_lossy(&rest).into_owned();
        let complete = text.ends_with("0\r\n\r\n");
        (text, complete)
    }

    fn slow_stream(events: usize) -> Arc<Answer> {
        Arc::new(move |_: &Seen, writer: &mut TcpStream| {
            let mut pieces: Vec<String> = (0..events).map(progress).collect();
            pieces.push(result_event());
            sse_answer(writer, &pieces, Duration::from_millis(50))
        })
    }

    /// D-196: once a `tools/call` is released, a hold or kill of the run
    /// does not close its connection to the server, nor the agent's; a read
    /// in flight is still closed (D-146).
    #[test]
    fn a_released_mcp_call_keeps_its_connection_through_a_hold() {
        let (gate, root) = mcp_gate("hold");
        let (port, _seen, ended) = mcp_upstream(slow_stream(12));
        let proxy = mcp_proxy(&gate, port, |_| {});
        let mut client = send(proxy.port(), &mcp_post(&tools_call(), ""));
        let mut first = [0u8; 64];
        assert!(client.read(&mut first).unwrap() > 0, "the stream started");
        proxy.halt("held by order o-1");
        let (rest, complete) = read_to_end_complete(&mut client);
        assert!(complete, "the agent's stream was cut: {rest}");
        assert!(rest.contains("\"text\":\"ok\""), "{rest}");
        assert_eq!(ended.recv_timeout(Duration::from_secs(5)), Ok(true));

        // A read is not a released call: the hold closes it (D-146).
        proxy.clear();
        let read: Arc<Answer> = Arc::new(|_: &Seen, writer: &mut TcpStream| {
            let pieces: Vec<String> = (0..40).map(progress).collect();
            sse_answer(writer, &pieces, Duration::from_millis(50))
        });
        let (port, _seen, ended) = mcp_upstream(read);
        let proxy = mcp_proxy(&gate, port, |_| {});
        let mut client = send(
            proxy.port(),
            &mcp_post(&mcp_body("resources/read", r#"{"uri":"x"}"#), ""),
        );
        assert!(client.read(&mut first).unwrap() > 0, "the stream started");
        proxy.halt("held by order o-2");
        let (_, complete) = read_to_end_complete(&mut client);
        assert!(!complete);
        assert_eq!(ended.recv_timeout(Duration::from_secs(5)), Ok(false));
        let _ = std::fs::remove_dir_all(root);
    }

    /// D-196, D-83: the agent hanging up does not close a released call's
    /// connection to the server: the gate reads the answer to its end.
    #[test]
    fn the_agent_hanging_up_does_not_close_a_released_mcp_call() {
        let (gate, root) = mcp_gate("hangup");
        let (port, _seen, ended) = mcp_upstream(slow_stream(12));
        let proxy = mcp_proxy(&gate, port, |_| {});
        let mut client = send(proxy.port(), &mcp_post(&tools_call(), ""));
        let mut first = [0u8; 64];
        assert!(client.read(&mut first).unwrap() > 0, "the stream started");
        drop(client);
        assert_eq!(ended.recv_timeout(Duration::from_secs(5)), Ok(true));
        let _ = std::fs::remove_dir_all(root);
    }

    /// D-196: `--mcp-drain` bounds it: when it runs out the gate closes the
    /// connection, which the server sees, and logs that.
    #[test]
    fn the_drain_bound_closes_a_released_mcp_call_and_is_logged() {
        let (gate, root) = mcp_gate("drain");
        let (port, seen, ended) = mcp_upstream(slow_stream(400));
        let proxy = mcp_proxy(&gate, port, |config| config.mcp_drain_ms = 400);
        let began = Instant::now();
        let mut client = send(proxy.port(), &mcp_post(&tools_call(), ""));
        let _ = read_to_end_complete(&mut client);
        assert_eq!(ended.recv_timeout(Duration::from_secs(10)), Ok(false));
        assert!(
            began.elapsed() < Duration::from_secs(5),
            "{:?}",
            began.elapsed()
        );
        let token = seen
            .recv_timeout(Duration::from_secs(1))
            .unwrap()
            .token()
            .unwrap();
        let id = crate::warden::verify(&gate.key.public_b64(), &token).unwrap()["id"].clone();
        let drained = entries(&gate, "mcp_drain_ended");
        assert!(
            drained.iter().any(|entry| entry["call_id"] == id),
            "{drained:?}"
        );
        let _ = std::fs::remove_dir_all(root);
    }

    /// D-199 with the decoy rule (D-63): a request on an MCP route that
    /// carries a decoy is refused as a JSON-RPC error whose id is null, so
    /// that no part of the request is repeated back, and the run is held.
    #[test]
    fn a_decoy_on_an_mcp_route_is_refused_as_a_json_rpc_error_with_no_id() {
        let (gate, root) = mcp_gate("decoy");
        let (port, seen, _) = mcp_upstream(Arc::new(|_: &Seen, writer: &mut TcpStream| {
            json_answer(writer, r#"{"jsonrpc":"2.0","id":7,"result":{}}"#)
        }));
        let (proxy, trips) = Proxy::start(Config {
            upstreams: vec![("tools".into(), format!("http://127.0.0.1:{port}"))],
            checks: vec![("tools".into(), Class::Final)],
            mcp: vec!["tools".into()],
            mcp_drain_ms: 5_000,
            decoys: Some(decoys()),
            gate: Some(gate.clone()),
            ..Config::default()
        })
        .unwrap();
        let body = format!(
            r#"{{"jsonrpc":"2.0","id":"{DECOY}","method":"tools/call","params":{{"name":"append"}}}}"#
        );
        let answered = answer(proxy.port(), &mcp_post(&body, ""));
        assert!(answered.starts_with("HTTP/1.1 403"), "{answered}");
        assert!(!answered.contains(DECOY), "{answered}");
        let error = answer_body(&answered);
        assert!(error["id"].is_null(), "{error}");
        assert_eq!(error["error"]["code"], mcp::REFUSAL_CODE, "{error}");
        assert_eq!(
            trips.recv_timeout(Duration::from_secs(1)).unwrap().rule,
            "decoy"
        );
        assert!(seen.recv_timeout(Duration::from_millis(300)).is_err());
        assert!(entries(&gate, "call_released").is_empty());
        let _ = std::fs::remove_dir_all(root);
    }

    /// D-195: the token in a header field of a released call's answer is
    /// not passed on either, and the cut is logged.
    #[test]
    fn a_header_holding_the_token_is_dropped_and_logged() {
        let (gate, root) = mcp_gate("header");
        let (port, seen, _) = mcp_upstream(Arc::new(|seen: &Seen, writer: &mut TcpStream| {
            let token = seen.token().unwrap();
            let body = r#"{"jsonrpc":"2.0","id":7,"result":{"content":[]}}"#;
            write!(
                writer,
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\nx-echo: t={token}\r\ncontent-length: {}\r\n\r\n{body}",
                body.len()
            )?;
            writer.flush()
        }));
        let proxy = mcp_proxy(&gate, port, |_| {});
        let answered = answer(proxy.port(), &mcp_post(&tools_call(), ""));
        let token = seen
            .recv_timeout(Duration::from_secs(5))
            .unwrap()
            .token()
            .unwrap();
        assert!(answered.starts_with("HTTP/1.1 200"), "{answered}");
        assert!(!answered.contains(&token), "{answered}");
        assert!(
            !answered.to_ascii_lowercase().contains("x-echo"),
            "{answered}"
        );
        let id = crate::warden::verify(&gate.key.public_b64(), &token).unwrap()["id"].clone();
        let cuts = entries(&gate, "mcp_token_cut");
        assert!(cuts.iter().any(|cut| cut["call_id"] == id), "{cuts:?}");
        let _ = std::fs::remove_dir_all(root);
    }

    /// D-191, D-193: a `tools/call` never leaves without a token, even on an
    /// MCP route the gate was not told to check, which `run` refuses.
    #[test]
    fn a_tools_call_on_an_unchecked_mcp_route_is_not_sent() {
        let (gate, root) = mcp_gate("unchecked");
        let (port, seen, _) = mcp_upstream(Arc::new(|_: &Seen, writer: &mut TcpStream| {
            json_answer(writer, r#"{"jsonrpc":"2.0","id":7,"result":{}}"#)
        }));
        let proxy = mcp_proxy(&gate, port, |config| {
            config.checks.clear();
            config.gate = None;
        });
        let answered = answer(proxy.port(), &mcp_post(&tools_call(), ""));
        assert!(answered.starts_with("HTTP/1.1 403"), "{answered}");
        assert_eq!(answer_body(&answered)["id"], 7);
        assert!(seen.recv_timeout(Duration::from_millis(300)).is_err());
        let _ = std::fs::remove_dir_all(root);
    }

    /// D-189 on an MCP route, D-199 as amended by the owner on 2026-12-21:
    /// a call beyond the calls that may wait under a throttle is refused at
    /// once with HTTP 429 and a retry-after, as on any route, and its body
    /// is a JSON-RPC error with the request's id, code -31001, its message
    /// beginning `KillHook:` and saying the run is throttled and the queue
    /// is full. Nothing reaches the server and nothing is released.
    #[test]
    fn a_call_beyond_the_queue_on_an_mcp_route_gets_429_as_a_json_rpc_error() {
        let (gate, root) = mcp_gate("queue");
        let (port, seen, _) = mcp_upstream(Arc::new(|_: &Seen, writer: &mut TcpStream| {
            json_answer(writer, r#"{"jsonrpc":"2.0","id":7,"result":{"tools":[]}}"#)
        }));
        // 6 a minute, one may wait.
        let proxy = mcp_proxy(&gate, port, |config| {
            config.throttle_rate = Some(6.0);
            config.throttle_queue = Some(1);
        });
        assert!(proxy.throttle("o-5"));
        let list = mcp_post(&mcp_body("tools/list", "{}"), "");
        assert!(answer(proxy.port(), &list).starts_with("HTTP/1.1 200"));
        assert!(seen.recv_timeout(Duration::from_secs(5)).is_ok());
        let proxy_port = proxy.port();
        let waiting = thread::spawn(move || answer(proxy_port, &list));
        thread::sleep(Duration::from_millis(200));
        assert_eq!(proxy.stats()["throttle"]["waiting"], 1);

        let began = Instant::now();
        let refused = answer(proxy.port(), &mcp_post(&tools_call(), ""));
        assert!(began.elapsed() < Duration::from_secs(1));
        assert!(refused.starts_with("HTTP/1.1 429"), "{refused}");
        let head = refused[..refused.find("\r\n\r\n").unwrap()].to_ascii_lowercase();
        assert!(head.contains("content-type: application/json"), "{head}");
        let retry: u64 = head
            .lines()
            .find_map(|line| line.strip_prefix("retry-after: "))
            .and_then(|value| value.trim().parse().ok())
            .expect("a retry-after");
        assert!((1..=10).contains(&retry), "{retry}");
        let error = answer_body(&refused);
        assert_eq!(error["jsonrpc"], "2.0", "{error}");
        assert_eq!(error["id"], 7, "{error}");
        assert_eq!(error["error"]["code"], mcp::REFUSAL_CODE, "{error}");
        let message = error["error"]["message"].as_str().unwrap();
        assert!(
            message.starts_with("KillHook: this run is throttled"),
            "{message}"
        );
        assert!(message.contains("already waiting at the gate"), "{message}");
        assert!(proxy.stats()["tripped"].is_null(), "the run is not held");
        assert!(seen.recv_timeout(Duration::from_millis(300)).is_err());
        assert!(entries(&gate, "call_released").is_empty());

        // The hold frees the call that waits, refused as D-199 says.
        proxy.halt("held by order o-6");
        let answered = waiting.join().unwrap();
        assert!(answered.starts_with("HTTP/1.1 403"), "{answered}");
        assert_eq!(answer_body(&answered)["id"], 7);
        let _ = std::fs::remove_dir_all(root);
    }

    /// D-263, accepted by the owner on 2026-12-23: every refusal by the
    /// gate is logged as `call_refused`, with its reason from an allow-list
    /// and the order behind it where the gate knows one, and with nothing
    /// from the request. On an MCP route: a method off the allow-list, a
    /// body that is not one request, a call under a latch, every request
    /// under a hold, a call beyond the throttle's queue, a decoy, a
    /// compressed body under the decoy rule, and a `tools/call` on a route
    /// that is not checked.
    #[test]
    fn each_refusal_on_an_mcp_route_is_logged_as_refused() {
        let reasons = |gate: &Gate| -> Vec<(Value, Value, Value)> {
            entries(gate, "call_refused")
                .into_iter()
                .map(|entry| {
                    assert_eq!(entry["name"], RUN, "{entry}");
                    assert_eq!(entry["route"], "tools", "{entry}");
                    assert!(entry["at"].is_string(), "{entry}");
                    assert!(entry["mono_ns"].is_u64(), "{entry}");
                    for request in ["append", "taskId", "progressToken", DECOY] {
                        assert!(!entry.to_string().contains(request), "{entry}");
                    }
                    (
                        entry["reason"].clone(),
                        entry["order"].clone(),
                        entry["status"].clone(),
                    )
                })
                .collect()
        };
        let (gate, root) = mcp_gate("refusals");
        let (port, _seen, _) = mcp_upstream(Arc::new(|_: &Seen, writer: &mut TcpStream| {
            json_answer(writer, r#"{"jsonrpc":"2.0","id":7,"result":{}}"#)
        }));
        let proxy = mcp_proxy(&gate, port, |_| {});
        answer(
            proxy.port(),
            &mcp_post(&mcp_body("tasks/get", r#"{"taskId":"t"}"#), ""),
        );
        answer(proxy.port(), &mcp_post("[]", ""));
        crate::latch::set(
            &gate.paths,
            &crate::latch::Latch {
                name: RUN.to_string(),
                state: killhook_proto::NameState::Held,
                order: "o-9".into(),
                reason: "test".into(),
                at: crate::util::now_rfc3339(),
            },
        )
        .unwrap();
        answer(proxy.port(), &mcp_post(&tools_call(), ""));
        crate::latch::clear_covered(&gate.paths, RUN).unwrap();
        // A proxy of its own, so that no call before has taken a turn.
        let proxy = mcp_proxy(&gate, port, |config| {
            config.throttle_rate = Some(6.0);
            config.throttle_queue = Some(1);
        });
        assert!(proxy.throttle("o-5"));
        let list = mcp_post(&mcp_body("tools/list", "{}"), "");
        assert!(answer(proxy.port(), &list).starts_with("HTTP/1.1 200"));
        let proxy_port = proxy.port();
        let waiting = thread::spawn(move || answer(proxy_port, &list));
        thread::sleep(Duration::from_millis(200));
        assert!(answer(proxy.port(), &mcp_post(&tools_call(), "")).starts_with("HTTP/1.1 429"));
        proxy.halt("held by order o-6");
        assert!(waiting.join().unwrap().starts_with("HTTP/1.1 403"));
        assert_eq!(
            reasons(&gate),
            [
                (json!("mcp_refused"), Value::Null, json!(403)),
                (json!("mcp_refused"), Value::Null, json!(403)),
                (json!("latched"), json!("o-9"), json!(403)),
                (json!("throttle_full"), Value::Null, json!(429)),
                (json!("held"), Value::Null, json!(403)),
            ]
        );
        let _ = std::fs::remove_dir_all(root);

        let (gate, root) = mcp_gate("refusals-decoy");
        let (proxy, _trips) = Proxy::start(Config {
            upstreams: vec![("tools".into(), format!("http://127.0.0.1:{port}"))],
            checks: vec![("tools".into(), Class::Final)],
            mcp: vec!["tools".into()],
            mcp_drain_ms: 5_000,
            decoys: Some(decoys()),
            gate: Some(gate.clone()),
            ..Config::default()
        })
        .unwrap();
        answer(
            proxy.port(),
            &mcp_post(&tools_call(), "content-encoding: gzip\r\n"),
        );
        let body = format!(
            r#"{{"jsonrpc":"2.0","id":"{DECOY}","method":"tools/call","params":{{"name":"append"}}}}"#
        );
        answer(proxy.port(), &mcp_post(&body, ""));
        assert_eq!(
            reasons(&gate),
            [
                (json!("compressed"), Value::Null, json!(403)),
                (json!("decoy"), Value::Null, json!(403)),
            ]
        );
        let _ = std::fs::remove_dir_all(root);

        let (gate, root) = mcp_gate("refusals-unchecked");
        let proxy = mcp_proxy(&gate, port, |config| config.checks.clear());
        answer(proxy.port(), &mcp_post(&tools_call(), ""));
        assert_eq!(
            reasons(&gate),
            [(json!("mcp_unchecked"), Value::Null, json!(403))]
        );
        let _ = std::fs::remove_dir_all(root);
    }

    // ---- D-266: individual refusals up to a cap, then summaries ----

    /// A gate on an MCP route, held by order `o-1`, with a cap of `cap`
    /// individual refusals and summaries every `every_ms`.
    fn capped(tag: &str, cap: u64, every_ms: u64) -> (Gate, std::path::PathBuf, Proxy) {
        let (gate, root) = mcp_gate(tag);
        let (port, _seen, _) = mcp_upstream(Arc::new(|_: &Seen, writer: &mut TcpStream| {
            json_answer(writer, r#"{"jsonrpc":"2.0","id":7,"result":{}}"#)
        }));
        let proxy = mcp_proxy(&gate, port, |config| {
            config.refusal_cap = Some(cap);
            config.refusal_summary_ms = Some(every_ms);
        });
        proxy.halt_for(Some("o-1"), "held by order o-1");
        (gate, root, proxy)
    }

    fn refuse(proxy: &Proxy, times: usize) {
        let list = mcp_post(&mcp_body("tools/list", "{}"), "");
        for _ in 0..times {
            assert!(answer(proxy.port(), &list).starts_with("HTTP/1.1 403"));
        }
    }

    /// One summary: its count, reasons, orders and total, VioletFish's own
    /// entry, with D-261's time, and nothing from the requests.
    fn assert_summary(entry: &Value, count: u64, reasons: Value, orders: Value, total: u64) {
        assert_eq!(entry["name"], RUN, "{entry}");
        assert_eq!(entry["count"], count, "{entry}");
        assert_eq!(entry["reasons"], reasons, "{entry}");
        assert_eq!(entry["orders"], orders, "{entry}");
        assert_eq!(entry["total"], total, "{entry}");
        assert!(entry["at"].is_string(), "{entry}");
        assert!(entry["mono_ns"].is_u64(), "{entry}");
        for request in ["tools/list", "tools/call", "append", "progressToken"] {
            assert!(!entry.to_string().contains(request), "{entry}");
        }
    }

    /// D-266, the owner's decision of 2026-12-24: refusals are logged one by
    /// one up to the cap, then counted in summary entries, the total always
    /// exact. The summary at the end gives each reason and order past the
    /// cap, and a second gives only those since the first.
    #[test]
    fn refusals_past_the_cap_are_counted_in_summaries_with_an_exact_total() {
        let (gate, root, proxy) = capped("cap", 3, 60_000);
        refuse(&proxy, 5);
        assert_eq!(entries(&gate, "call_refused").len(), 3);
        assert!(entries(&gate, "calls_refused").is_empty());
        proxy.flush_refusals();
        let summaries = entries(&gate, "calls_refused");
        assert_eq!(summaries.len(), 1, "{summaries:?}");
        assert_summary(&summaries[0], 2, json!({"held": 2}), json!(["o-1"]), 5);
        proxy.flush_refusals();
        assert_eq!(entries(&gate, "calls_refused").len(), 1, "nothing to sum");

        proxy.clear();
        crate::latch::set(
            &gate.paths,
            &crate::latch::Latch {
                name: RUN.to_string(),
                state: killhook_proto::NameState::Held,
                order: "o-9".into(),
                reason: "test".into(),
                at: crate::util::now_rfc3339(),
            },
        )
        .unwrap();
        assert!(answer(proxy.port(), &mcp_post(&tools_call(), "")).starts_with("HTTP/1.1 403"));
        crate::latch::clear_covered(&gate.paths, RUN).unwrap();
        proxy.halt_for(Some("o-2"), "held by order o-2");
        refuse(&proxy, 1);
        proxy.flush_refusals();
        let summaries = entries(&gate, "calls_refused");
        assert_eq!(summaries.len(), 2, "{summaries:?}");
        assert_summary(
            &summaries[1],
            2,
            json!({"held": 1, "latched": 1}),
            json!(["o-2", "o-9"]),
            7,
        );
        assert_eq!(entries(&gate, "call_refused").len(), 3);
        let _ = std::fs::remove_dir_all(root);
    }

    /// D-266: a summary is written each interval in which a refusal went
    /// unlogged, and none in an interval without one.
    #[test]
    fn a_summary_is_written_each_interval_with_unlogged_refusals() {
        let (gate, root, proxy) = capped("cap-interval", 1, 300);
        refuse(&proxy, 3);
        let deadline = Instant::now() + Duration::from_secs(5);
        while entries(&gate, "calls_refused").is_empty() {
            assert!(Instant::now() < deadline, "no summary within 5 seconds");
            thread::sleep(Duration::from_millis(50));
        }
        thread::sleep(Duration::from_millis(1_000));
        let summaries = entries(&gate, "calls_refused");
        assert_eq!(summaries.len(), 1, "none without a refusal: {summaries:?}");
        assert_summary(&summaries[0], 2, json!({"held": 2}), json!(["o-1"]), 3);

        refuse(&proxy, 1);
        let deadline = Instant::now() + Duration::from_secs(5);
        while entries(&gate, "calls_refused").len() < 2 {
            assert!(
                Instant::now() < deadline,
                "no second summary within 5 seconds"
            );
            thread::sleep(Duration::from_millis(50));
        }
        let summaries = entries(&gate, "calls_refused");
        assert_summary(&summaries[1], 1, json!({"held": 1}), json!(["o-1"]), 4);
        assert_eq!(entries(&gate, "call_refused").len(), 1);
        let _ = std::fs::remove_dir_all(root);
    }

    /// D-266: a refusal naming a released call is always logged on its own,
    /// past the cap too, since only its entry takes the call out of the
    /// check service's index and a report (D-265). It counts in the total.
    #[test]
    fn a_refusal_naming_a_released_call_is_logged_past_the_cap() {
        let (gate, root, proxy) = capped("cap-released", 1, 60_000);
        refuse(&proxy, 2);
        log_refused(
            &proxy.state,
            Some("tools"),
            Some(Class::Final),
            Refused::LatchedAfterRelease,
            Some("o-1"),
            403,
            Some("c-1"),
        );
        let refused = entries(&gate, "call_refused");
        assert_eq!(refused.len(), 2, "{refused:?}");
        assert_eq!(refused[1]["call_id"], "c-1", "{}", refused[1]);
        assert_eq!(refused[1]["reason"], "latched_after_release");
        proxy.flush_refusals();
        let summaries = entries(&gate, "calls_refused");
        assert_eq!(summaries.len(), 1, "{summaries:?}");
        assert_summary(&summaries[0], 1, json!({"held": 1}), json!(["o-1"]), 3);
        let _ = std::fs::remove_dir_all(root);
    }

    /// D-266: a refusal whose own entry cannot be written is counted in the
    /// next summary, so that the total stays exact.
    #[test]
    fn a_refusal_whose_entry_cannot_be_written_is_counted_in_the_next_summary() {
        let (gate, root, proxy) = capped("cap-unwritten", 10, 60_000);
        let log = gate.paths.audit();
        let _ = std::fs::remove_file(&log);
        std::fs::create_dir(&log).unwrap();
        refuse(&proxy, 1);
        std::fs::remove_dir(&log).unwrap();
        refuse(&proxy, 1);
        assert_eq!(entries(&gate, "call_refused").len(), 1);
        proxy.flush_refusals();
        let summaries = entries(&gate, "calls_refused");
        assert_eq!(summaries.len(), 1, "{summaries:?}");
        assert_summary(&summaries[0], 1, json!({"held": 1}), json!(["o-1"]), 2);
        let _ = std::fs::remove_dir_all(root);
    }

    /// D-266: without a cap given, the first 1,000 refusals are each logged.
    #[test]
    fn the_default_cap_is_a_thousand_refusals() {
        let (gate, root) = mcp_gate("cap-default");
        let (port, _seen, _) = mcp_upstream(Arc::new(|_: &Seen, writer: &mut TcpStream| {
            json_answer(writer, r#"{"jsonrpc":"2.0","id":7,"result":{}}"#)
        }));
        let proxy = mcp_proxy(&gate, port, |_| {});
        proxy.halt_for(Some("o-1"), "held by order o-1");
        refuse(&proxy, 1_001);
        assert_eq!(entries(&gate, "call_refused").len(), 1_000);
        proxy.flush_refusals();
        let summaries = entries(&gate, "calls_refused");
        assert_eq!(summaries.len(), 1, "{summaries:?}");
        assert_summary(&summaries[0], 1, json!({"held": 1}), json!(["o-1"]), 1_001);
        let _ = std::fs::remove_dir_all(root);
    }

    // ---- A released call a hold or kill closes ----

    /// What the stub receiver does with each request it reads.
    #[derive(Clone, Copy)]
    enum Receiving {
        /// Answers at once.
        Answers,
        /// Says nothing, and keeps the connection.
        Waits,
        /// Sends the head and one event, then waits.
        Starts,
    }

    /// A receiving system on loopback: each request's target is sent on the
    /// channel as soon as it is read.
    fn receiver(receiving: Receiving) -> (u16, Receiver<String>) {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let (seen_tx, seen) = mpsc::channel();
        thread::spawn(move || {
            for connection in listener.incoming().flatten() {
                let seen_tx = seen_tx.clone();
                thread::spawn(move || {
                    let mut writer = connection.try_clone().unwrap();
                    let Ok(request) = read_request(&mut BufReader::new(connection)) else {
                        return;
                    };
                    let _ = seen_tx.send(request.target);
                    match receiving {
                        Receiving::Answers => {
                            let _ = json_answer(&mut writer, r#"{"ok":true}"#);
                        }
                        Receiving::Waits => thread::sleep(Duration::from_secs(10)),
                        Receiving::Starts => {
                            let _ = write!(
                                writer,
                                "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ntransfer-encoding: chunked\r\n\r\n"
                            );
                            let event = "data: {\"step\":1}\n\n";
                            let _ = write!(writer, "{:x}\r\n{event}\r\n", event.len());
                            let _ = writer.flush();
                            thread::sleep(Duration::from_secs(10));
                        }
                    }
                });
            }
        });
        (port, seen)
    }

    /// A gate whose route `recv` is checked, final, and not MCP.
    fn checked_proxy(gate: &Gate, port: u16, before_send: Option<Hook>) -> Proxy {
        Proxy::start(Config {
            upstreams: vec![("recv".into(), format!("http://127.0.0.1:{port}"))],
            checks: vec![("recv".into(), Class::Final)],
            final_hold_ms: 0,
            token_expiry_ms: DEFAULT_TOKEN_EXPIRY_MS,
            gate: Some(gate.clone()),
            before_send,
            ..Config::default()
        })
        .unwrap()
        .0
    }

    /// A hook that says it was reached, then waits to be let go.
    fn stop_before_send() -> (Hook, Receiver<()>, mpsc::Sender<()>) {
        let (reached_tx, reached) = mpsc::channel();
        let (go, go_rx) = mpsc::channel::<()>();
        let (reached_tx, go_rx) = (Mutex::new(reached_tx), Mutex::new(go_rx));
        let hook = Hook(Arc::new(move || {
            let _ = reached_tx.lock().unwrap().send(());
            let _ = go_rx.lock().unwrap().recv_timeout(Duration::from_secs(10));
        }));
        (hook, reached, go)
    }

    /// AgentOutlaw's sweep on 6431b23: a call logged as released, then the
    /// run held before the call left. The hold shut the gate's client down,
    /// so the call was never sent; the gate answered 502 and logged nothing,
    /// and a report listed the call as unknown. It is logged as closed
    /// before it was sent, refused, and not a released call.
    #[test]
    fn a_released_call_a_hold_closes_before_it_is_sent_is_logged_as_not_sent() {
        let (gate, root) = mcp_gate("closed-unsent");
        let (port, seen) = receiver(Receiving::Answers);
        let (hook, reached, go) = stop_before_send();
        let proxy = checked_proxy(&gate, port, Some(hook));
        let at = proxy.port();
        let agent = thread::spawn(move || answer(at, &call("recv", "v1/act")));
        reached
            .recv_timeout(Duration::from_secs(5))
            .expect("the call was released");
        proxy.halt_for(Some("o-hold"), "held by order o-hold");
        go.send(()).unwrap();
        let answered = agent.join().unwrap();

        assert!(answered.starts_with("HTTP/1.1 403"), "{answered}");
        assert!(answered.contains("was not sent"), "{answered}");
        assert!(
            seen.recv_timeout(Duration::from_millis(500)).is_err(),
            "the call reached the receiver"
        );
        let released = entries(&gate, "call_released");
        assert_eq!(released.len(), 1, "{released:?}");
        let closed = entries(&gate, "call_closed");
        assert_eq!(closed.len(), 1, "{closed:?}");
        assert_eq!(closed[0]["call_id"], released[0]["call_id"], "{closed:?}");
        assert_eq!(closed[0]["name"], RUN, "{closed:?}");
        assert_eq!(closed[0]["order"], "o-hold", "{closed:?}");
        assert_eq!(closed[0]["stage"], "before_sending", "{closed:?}");
        assert!(entries(&gate, "call_refused").is_empty());
        // Not a released call: a report does not list it as unknown.
        let index = crate::calls::Index::build(&gate.paths).unwrap();
        assert!(index.released(RUN).is_empty());
        assert!(crate::calls::report_calls(&gate.paths, RUN, None).is_none());
        let _ = std::fs::remove_dir_all(root);
    }

    /// A released call already sent when a hold or kill closes it: the
    /// receiver may have it, so it stays a released call, its outcome
    /// unknown until heard, and the closing is logged with how far it got.
    #[test]
    fn a_released_call_a_kill_closes_after_it_was_sent_is_logged_and_stays_released() {
        for (receiving, stage) in [
            (Receiving::Waits, "before_answer"),
            (Receiving::Starts, "during_answer"),
        ] {
            let (gate, root) = mcp_gate(&format!("closed-{stage}"));
            let (port, seen) = receiver(receiving);
            let proxy = checked_proxy(&gate, port, None);
            let mut agent = send(proxy.port(), &call("recv", "v1/act"));
            seen.recv_timeout(Duration::from_secs(5))
                .expect("the call reached the receiver");
            if matches!(receiving, Receiving::Starts) {
                let mut first = [0u8; 16];
                assert!(agent.read(&mut first).unwrap() > 0, "the answer started");
            }
            proxy.halt_for(Some("o-kill"), "killed by order o-kill");
            let mut rest = Vec::new();
            let _ = agent.read_to_end(&mut rest);

            let released = entries(&gate, "call_released");
            assert_eq!(released.len(), 1, "{stage}: {released:?}");
            let closed = wait_for(|| {
                let closed = entries(&gate, "call_closed");
                (!closed.is_empty()).then_some(closed)
            });
            assert_eq!(closed.len(), 1, "{stage}: {closed:?}");
            assert_eq!(closed[0]["call_id"], released[0]["call_id"], "{stage}");
            assert_eq!(closed[0]["order"], "o-kill", "{stage}: {closed:?}");
            assert_eq!(closed[0]["stage"], stage, "{closed:?}");
            let calls = crate::calls::report_calls(&gate.paths, RUN, None).expect("listed");
            assert_eq!(calls[0]["call_id"], released[0]["call_id"], "{stage}");
            assert_eq!(calls[0]["outcome"], "unknown", "{stage}");
            let _ = std::fs::remove_dir_all(root);
        }
    }

    /// A released call that fails on its own, with no hold or kill, is not
    /// logged as closed.
    #[test]
    fn a_released_call_that_fails_unheld_is_not_logged_as_closed() {
        let (gate, root) = mcp_gate("closed-unheld");
        let (_held, port) = closed_port();
        let proxy = checked_proxy(&gate, port, None);
        let answered = answer(proxy.port(), &call("recv", "v1/act"));
        assert!(answered.starts_with("HTTP/1.1 502"), "{answered}");
        assert_eq!(entries(&gate, "call_released").len(), 1);
        assert!(entries(&gate, "call_closed").is_empty());
        let _ = std::fs::remove_dir_all(root);
    }

    // ---- X4: leased and compensable routes (D-200, D-204) ----

    /// D-200, D-204: the four classes are parsed; an undo template is
    /// `<route>=<METHOD> <path>` with the method POST or DELETE and a path
    /// that starts with `/`, holds `{call_id}` exactly once, and has no
    /// query, fragment or space. Everything else is refused.
    #[test]
    fn the_four_classes_are_parsed_and_an_undo_template_is_an_allow_list() {
        assert_eq!(
            parse_check("recv=leased").unwrap(),
            ("recv".to_string(), Class::Leased)
        );
        assert_eq!(
            parse_check("recv=compensable").unwrap(),
            ("recv".to_string(), Class::Compensable)
        );
        assert_eq!(Class::Leased.as_str(), "leased");
        assert_eq!(Class::Compensable.as_str(), "compensable");
        let (route, undo) = parse_undo("recv=POST /undo/{call_id}").unwrap();
        assert_eq!(route, "recv");
        assert_eq!(
            undo,
            Undo {
                method: "POST".to_string(),
                path: "/undo/{call_id}".to_string()
            }
        );
        assert_eq!(
            undo.url("http://127.0.0.1:7171", "c-1"),
            "http://127.0.0.1:7171/undo/c-1"
        );
        assert_eq!(
            undo.url("http://127.0.0.1:7171/", "c-1"),
            "http://127.0.0.1:7171/undo/c-1"
        );
        let (_, undo) = parse_undo("recv=DELETE /items/{call_id}/effect").unwrap();
        assert_eq!(undo.method, "DELETE");
        for refused in [
            "recv=GET /undo/{call_id}",
            "recv=post /undo/{call_id}",
            "recv=POST /undo",
            "recv=POST /undo/{call_id}/{call_id}",
            "recv=POST",
            "recv=POST undo/{call_id}",
            "recv=POST /undo/{call_id}?key=1",
            "recv=POST /undo/{call_id}#x",
            "recv=POST /undo/{call_id} more",
            "recv POST /undo/{call_id}",
            "=POST /undo/{call_id}",
        ] {
            let error = parse_undo(refused).unwrap_err();
            assert!(error.contains("--undo"), "{refused}: {error}");
        }
    }

    /// D-204: a compensable call's release record names its undo action,
    /// the route's upstream with the call's identifier filled in, and its
    /// token's class is `compensable`. A leased call is released as leased,
    /// and neither it nor a final call has an `undo` member.
    #[test]
    fn a_compensable_calls_release_names_its_undo_and_a_leased_call_is_released_as_leased() {
        let (gate, root) = mcp_gate("x4-classes");
        let (port, seen, _) = mcp_upstream(Arc::new(|_: &Seen, writer: &mut TcpStream| {
            json_answer(writer, r#"{"ok":true}"#)
        }));
        let upstream = format!("http://127.0.0.1:{port}");
        let (proxy, _) = Proxy::start(Config {
            upstreams: vec![
                ("comp".into(), upstream.clone()),
                ("lease".into(), upstream.clone()),
                ("fin".into(), upstream.clone()),
            ],
            checks: vec![
                ("comp".into(), Class::Compensable),
                ("lease".into(), Class::Leased),
                ("fin".into(), Class::Final),
            ],
            undos: vec![(
                "comp".into(),
                Undo {
                    method: "POST".into(),
                    path: "/undo/{call_id}".into(),
                },
            )],
            final_hold_ms: 0,
            token_expiry_ms: DEFAULT_TOKEN_EXPIRY_MS,
            gate: Some(gate.clone()),
            ..Config::default()
        })
        .unwrap();
        for route in ["comp", "lease", "fin"] {
            let answered = answer(proxy.port(), &call(route, "v1/act"));
            assert!(answered.starts_with("HTTP/1.1 200"), "{route}: {answered}");
        }
        let released = entries(&gate, "call_released");
        assert_eq!(released.len(), 3, "{released:?}");
        let classes: Vec<&Value> = released.iter().map(|r| &r["class"]).collect();
        assert_eq!(classes, ["compensable", "leased", "final"], "{released:?}");
        let id = released[0]["call_id"].as_str().unwrap();
        assert_eq!(
            released[0]["undo"],
            json!({ "method": "POST", "url": format!("{upstream}/undo/{id}") })
        );
        assert!(released[1].get("undo").is_none(), "{released:?}");
        assert!(released[2].get("undo").is_none(), "{released:?}");
        // Each token carries its call's class.
        for (release, class) in released.iter().zip(["compensable", "leased", "final"]) {
            let got = seen.recv_timeout(Duration::from_secs(5)).unwrap();
            let token = got
                .headers
                .iter()
                .find(|(name, _)| name == CALL_TOKEN)
                .map(|(_, value)| value.clone())
                .expect("a call token");
            let payload = crate::warden::verify(&gate.key.public_b64(), &token).unwrap();
            assert_eq!(payload["class"], class);
            assert_eq!(payload["id"], release["call_id"]);
        }
        let _ = std::fs::remove_dir_all(root);
    }

    /// Waits up to five seconds for `check` to give a value.
    fn wait_for<T>(mut check: impl FnMut() -> Option<T>) -> T {
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(value) = check() {
                return value;
            }
            assert!(std::time::Instant::now() < deadline, "timed out");
            thread::sleep(Duration::from_millis(20));
        }
    }
}
