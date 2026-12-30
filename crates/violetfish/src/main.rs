//! violetfish: the command-line tool. `vf` is an optional alias.
//!
//! Implements `killhook run | child | status | throttle | hold | halt |
//! kill | reset | report`
//! and `keys`. The command reference is docs/CLI.md.

use killhook_proto::{covers, is_anl_prefix, NameState, PROTOCOL_VERSION};
use killhookd::calls::Index;
use killhookd::latch::{self, Latch};
use killhookd::paths::Paths;
use killhookd::scope::FileScope;
use killhookd::sign::{self, Identity, Role};
use killhookd::util::{now_ms, parse_rfc3339, rfc3339};
use killhookd::{audit, client, names};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use std::time::Duration;

// Exit statuses (D-98). For `hold`, `kill` and `reset` each has one meaning;
// `run` also exits 5 when it fails a run closed (D-59), and otherwise with
// the agent's own status.
const EXIT_FAILED: u8 = 1;
const EXIT_USAGE: u8 = 2;
/// Refused because the name is latched.
const EXIT_LATCHED: u8 = 3;
/// `reset`: a supervisor did not answer; nothing was changed.
const EXIT_UNKNOWN: u8 = 4;
/// Applied, but something of the run is still running or not stopped.
const EXIT_RESIDUAL: u8 = 5;
/// A supervisor did not answer; the other route left nothing running or
/// unstopped.
const EXIT_OTHER_ROUTE: u8 = 6;
/// A supervisor refused the record.
const EXIT_REFUSED: u8 = 7;
/// `kill`: applied, but the audit log does not hold every order it should:
/// one the kill's latch replaced, or the kill's own (D-283).
/// `vf killhook repair` writes them there. Not 8, which the macOS work
/// on a stop that cannot account for every process uses (D-246).
const EXIT_LOG_INCOMPLETE: u8 = 9;
/// `kill`: applied, but the name could not be latched (D-283).
const EXIT_NOT_LATCHED: u8 = 10;

/// Of two statuses for runs addressed by one command, the one that needs
/// most from the operator (D-98).
fn worse(a: u8, b: u8) -> u8 {
    let rank = |status: u8| match status {
        EXIT_REFUSED => 7,
        EXIT_RESIDUAL => 6,
        EXIT_NOT_LATCHED => 5,
        EXIT_LOG_INCOMPLETE => 4,
        EXIT_UNKNOWN => 3,
        EXIT_OTHER_ROUTE => 2,
        EXIT_LATCHED => 1,
        _ => 0,
    };
    if rank(b) > rank(a) {
        b
    } else {
        a
    }
}

/// Variables always copied from the caller when present.
const BASE_ENV: [&str; 5] = ["PATH", "HOME", "TERM", "LANG", "USER"];
/// How long an order stays valid after it is issued.
const ORDER_LIFETIME_MS: u64 = 5 * 60 * 1000;
/// How long to wait for a supervisor to say it has read an order or reset
/// (D-97).
const RECEIVED_TIMEOUT: Duration = Duration::from_secs(2);
/// How long to wait for a supervisor to apply an order and reply.
const REPLY_TIMEOUT: Duration = Duration::from_secs(15);

const USAGE: &str = "\
Usage:
  violetfish killhook run [--name <label>] [--workspace <dir>]
                          [--env <NAME>]... [--env-file <file>]
                          [--allow-ro <path>]... [--allow-rw <path>]...
                          [--observed] [--allow-unix-sockets]
                          [--allow-port <n>]... [--allow-all-ports]
                          [--allow-bind <n>]...
                          [--key-env <NAME>[@<route>]...]... [--decoys <file>]
                          [--proxy] [--budget <n>calls|<n>tok|<amount>usd]
                          [--prices <file>] [--loop-limit <n>|off]
                          [--upstream <name>=<url>]...
                          [--upstream-key <route>=<place>[,<place>]]...
                          [--check <route>=pending|final|leased|compensable]...
                          [--undo <route>=POST|DELETE <path with {call_id}>]...
                          [--final-hold <ms>] [--token-expiry <ms>]
                          [--throttle-rate <n>] [--throttle-queue <n>]
                          [--mcp <route>]... [--mcp-drain <ms>]
                          [--watchdog <ms>] [--on-daemon-loss hold|kill]
                          -- <command> [args...]
  violetfish killhook child --label <label> -- <command> [args...]
  violetfish killhook status [<name or prefix>] [--json]
  violetfish killhook throttle <name or prefix> --reason <text>
  violetfish killhook hold   <name or prefix> --reason <text>
  violetfish killhook halt   <name or prefix> --reason <text>
                             --deadline <RFC 3339 time>|<n>ms|<n>s|<n>m
  violetfish killhook kill   <name or prefix> --reason <text>
  violetfish killhook reset  <name or prefix> --reason <text>
  violetfish killhook repair <name or prefix>
  violetfish killhook report [--json]
  violetfish killhook calls  <name or prefix> [--json]
  violetfish killhook log    [--json]
  violetfish killhook check-service --listen 127.0.0.1:<port>
                          [--undo-credential-env <NAME>@<host>:<port>]...
                          [--undo-poll <ms>] [--undo-wait <ms>]
  violetfish keys init | show [--warden] | list
  violetfish keys enrol <file> --role stop|reset [--role ...]
  violetfish keys revoke <kid>
  violetfish --version

See docs/CLI.md for details.";

/// An error with the exit status to report it under.
struct Failure {
    code: u8,
    message: String,
}

fn usage(message: impl Into<String>) -> Failure {
    Failure {
        code: EXIT_USAGE,
        message: format!("{}\n\n{USAGE}", message.into()),
    }
}

fn failed(message: impl Into<String>) -> Failure {
    Failure {
        code: EXIT_FAILED,
        message: message.into(),
    }
}

impl From<std::io::Error> for Failure {
    fn from(e: std::io::Error) -> Failure {
        failed(e.to_string())
    }
}

fn owner() -> String {
    std::env::var("USER").unwrap_or_else(|_| "user".to_string())
}

/// Parsed arguments of `run`.
#[derive(Debug, Default, PartialEq)]
struct RunArgs {
    name: Option<String>,
    workspace: Option<PathBuf>,
    env_names: Vec<String>,
    env_file: Option<PathBuf>,
    allow_ro: Vec<PathBuf>,
    allow_rw: Vec<PathBuf>,
    observed: bool,
    allow_unix_sockets: bool,
    /// TCP ports allowed beyond the defaults.
    allow_ports: Vec<u16>,
    allow_all_ports: bool,
    /// TCP ports the agent may bind besides port 0 (D-221).
    allow_binds: Vec<u16>,
    /// Warnings to print before the run starts (D-224).
    warnings: Vec<String>,
    /// Variables whose values the proxy holds instead of the agent.
    key_env: Vec<String>,
    /// The operator's file of decoy strings, if the decoy rule is on.
    decoys: Option<PathBuf>,
    /// Arguments for the supervisor's model proxy. Empty means no proxy.
    proxy_args: Vec<String>,
    /// Checked routes' upstream ports, for the check against the scope
    /// once the check service's port is known (D-85).
    checked: bool,
    /// Each compensable route and its upstream's origin, `host:port`, which
    /// the check service must hold an undo credential for (D-206).
    compensable_origins: Vec<(String, String)>,
    /// The watchdog's interval, `None` for the default (D-233), and its
    /// level, `None` for the default `hold` (D-234).
    watchdog_ms: Option<u64>,
    on_daemon_loss: Option<String>,
    command: Vec<String>,
}

fn parse_run(args: &[String]) -> Result<RunArgs, String> {
    let mut parsed = RunArgs::default();
    let mut proxy = false;
    let mut budget = None;
    let mut prices: Option<PathBuf> = None;
    let mut loop_limit = Some(killhookd::proxy::DEFAULT_LOOP_LIMIT);
    let mut upstreams = Vec::new();
    // `--upstream-key` as given, by route (D-140), and each `--key-env` as
    // given with the routes it names (D-141).
    let mut upstream_keys: Vec<(String, Vec<killhookd::proxy::Place>, String)> = Vec::new();
    let mut key_specs: Vec<(String, Vec<String>)> = Vec::new();
    let mut checks: Vec<(String, killhookd::proxy::Class)> = Vec::new();
    let mut undos: Vec<(String, killhookd::proxy::Undo)> = Vec::new();
    let mut final_hold: Option<String> = None;
    let mut token_expiry: Option<String> = None;
    let mut throttle_rate: Option<String> = None;
    let mut throttle_queue: Option<String> = None;
    let mut mcp: Vec<String> = Vec::new();
    let mut mcp_drain: Option<String> = None;
    let mut i = 0;
    while i < args.len() {
        let key = args[i].as_str();
        if key == "--" {
            parsed.command = args[i + 1..].to_vec();
            break;
        }
        if key == "--observed" {
            parsed.observed = true;
            i += 1;
            continue;
        }
        if key == "--allow-unix-sockets" {
            parsed.allow_unix_sockets = true;
            i += 1;
            continue;
        }
        if key == "--allow-all-ports" {
            parsed.allow_all_ports = true;
            i += 1;
            continue;
        }
        if key == "--proxy" {
            proxy = true;
            i += 1;
            continue;
        }
        let value = args
            .get(i + 1)
            .filter(|v| v.as_str() != "--")
            .ok_or_else(|| format!("{key} needs a value"))?
            .clone();
        match key {
            "--name" => parsed.name = Some(value),
            "--workspace" => parsed.workspace = Some(PathBuf::from(value)),
            "--env" => {
                if set_by_violetfish(&value) {
                    return Err(format!(
                        "--env {value}: VioletFish sets this variable itself"
                    ));
                }
                parsed.env_names.push(value)
            }
            "--env-file" => parsed.env_file = Some(PathBuf::from(value)),
            "--allow-ro" => parsed.allow_ro.push(PathBuf::from(value)),
            "--allow-rw" => parsed.allow_rw.push(PathBuf::from(value)),
            "--key-env" => {
                let (name, routes) = killhookd::proxy::parse_key_env(&value)?;
                if parsed.key_env.contains(&name) {
                    return Err(format!("--key-env {name} is given twice"));
                }
                parsed.key_env.push(name);
                key_specs.push((value, routes));
                proxy = true;
            }
            "--upstream-key" => {
                let (route, places) = killhookd::proxy::parse_upstream_key(&value)?;
                if upstream_keys.iter().any(|(given, _, _)| *given == route) {
                    return Err(format!(
                        "--upstream-key {route}: given twice; name every place in one, separated by commas"
                    ));
                }
                upstream_keys.push((route, places, value));
                proxy = true;
            }
            "--decoys" => {
                if parsed.decoys.is_some() {
                    return Err("--decoys is given twice".to_string());
                }
                parsed.decoys = Some(PathBuf::from(value));
                proxy = true;
            }
            "--allow-port" => parsed
                .allow_ports
                .push(killhookd::supervisor::parse_port(&value)?),
            "--allow-bind" => {
                let port = killhookd::supervisor::parse_bind_port(&value)?;
                if !parsed.allow_binds.contains(&port) {
                    parsed.allow_binds.push(port);
                }
            }
            "--budget" => {
                killhookd::proxy::Budget::parse(&value)?;
                budget = Some(value);
                proxy = true;
            }
            "--prices" => {
                prices = Some(PathBuf::from(value));
                proxy = true;
            }
            "--loop-limit" => {
                loop_limit = match value.as_str() {
                    "off" => None,
                    number => Some(
                        number
                            .parse()
                            .ok()
                            .filter(|n| *n >= 2)
                            .ok_or("--loop-limit needs a number of 2 or more, or `off`")?,
                    ),
                };
                proxy = true;
            }
            "--upstream" => {
                killhookd::proxy::parse_upstream(&value)?;
                upstreams.push(value);
                proxy = true;
            }
            "--check" => {
                let check = killhookd::proxy::parse_check(&value)?;
                if checks.iter().any(|(route, _)| *route == check.0) {
                    return Err(format!("--check {}: given twice", check.0));
                }
                checks.push(check);
                proxy = true;
            }
            // A compensable route's undo action (D-204).
            "--undo" => {
                let undo = killhookd::proxy::parse_undo(&value)?;
                if undos.iter().any(|(route, _)| *route == undo.0) {
                    return Err(format!("--undo {}: given twice", undo.0));
                }
                undos.push(undo);
            }
            "--final-hold" => {
                value
                    .parse::<u64>()
                    .map_err(|_| "--final-hold needs a number of milliseconds, 0 or more")?;
                final_hold = Some(value);
            }
            "--token-expiry" => {
                value
                    .parse::<u64>()
                    .ok()
                    .filter(|ms| *ms >= 1)
                    .ok_or("--token-expiry needs a number of milliseconds, at least 1")?;
                token_expiry = Some(value);
            }
            // The rate a throttle slows this run to, set in advance: there
            // is no default (D-180). It turns the proxy on.
            "--throttle-rate" => {
                killhookd::proxy::parse_throttle_rate(&value)?;
                throttle_rate = Some(value);
                proxy = true;
            }
            // The most calls that may wait at the gate (D-189).
            "--throttle-queue" => {
                killhookd::proxy::parse_throttle_queue(&value)?;
                throttle_queue = Some(value);
            }
            // A checked route that is an MCP endpoint over Streamable HTTP
            // (D-190, D-191): its `tools/call`s carry the token in `_meta`.
            "--mcp" => {
                let valid = !value.is_empty()
                    && value
                        .bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit());
                if !valid {
                    return Err(format!(
                        "--mcp {value}: route `{value}` must be lower-case letters and digits"
                    ));
                }
                if mcp.contains(&value) {
                    return Err(format!("--mcp {value}: given twice"));
                }
                mcp.push(value);
                proxy = true;
            }
            // How long a released MCP call's connection is kept (D-196).
            "--mcp-drain" => {
                value
                    .parse::<u64>()
                    .ok()
                    .filter(|ms| *ms >= 1)
                    .ok_or("--mcp-drain needs a number of milliseconds, at least 1")?;
                mcp_drain = Some(value);
            }
            // The watchdog (D-233, D-234): its interval, at least 1000 ms and
            // never off, and the level applied when it expires.
            "--watchdog" => {
                let ms = value
                    .parse::<u64>()
                    .ok()
                    .filter(|ms| *ms >= killhookd::supervisor::LEAST_WATCHDOG_MS)
                    .ok_or("--watchdog needs a number of milliseconds, at least 1000; it cannot be turned off (D-233)")?;
                parsed.watchdog_ms = Some(ms);
            }
            "--on-daemon-loss" => {
                killhookd::supervisor::parse_on_daemon_loss(&value)?;
                parsed.on_daemon_loss = Some(value);
            }
            "--backend" => return Err(format!("{key} is not implemented yet")),
            other => return Err(format!("unknown option {other}")),
        }
        i += 2;
    }
    if parsed.command.is_empty() {
        return Err("`run` needs `-- <command>`".to_string());
    }
    if parsed.observed && !parsed.key_env.is_empty() {
        return Err(
            "--key-env needs a contained run: with --observed the agent could read the key from its supervisor"
                .to_string(),
        );
    }
    if parsed.allow_all_ports && !parsed.allow_ports.is_empty() {
        return Err("--allow-port has no effect with --allow-all-ports".to_string());
    }
    // The agent may not bind the port of a route to this machine (D-223).
    for text in &upstreams {
        let Ok((route, url)) = killhookd::proxy::parse_upstream(text) else {
            continue;
        };
        if url_is_loopback(&url) != Some(true) {
            continue;
        }
        if let Some(port) = url_port(&url).filter(|port| parsed.allow_binds.contains(port)) {
            return Err(format!(
                "--allow-bind {port}: that is the port of route `{route}` (D-223)"
            ));
        }
    }
    // A key's places and routes must name routes that exist.
    let added: Vec<String> = upstreams
        .iter()
        .filter_map(|text| killhookd::proxy::parse_upstream(text).ok())
        .map(|(name, _)| name)
        .collect();
    for (route, _, _) in &upstream_keys {
        if !added.contains(route) {
            return Err(format!(
                "--upstream-key {route}: there is no route `{route}`: add it with --upstream"
            ));
        }
    }
    for (spec, routes) in &key_specs {
        for route in routes {
            if !(route == "anthropic" || route == "openai" || added.contains(route)) {
                return Err(format!(
                    "--key-env {spec}: there is no route `{route}`: add it with --upstream"
                ));
            }
        }
    }
    if throttle_queue.is_some() && throttle_rate.is_none() {
        return Err("--throttle-queue needs --throttle-rate".to_string());
    }
    // An MCP route with nothing to check has nothing to do, so `--mcp` needs
    // `--check` on the same route, and with it everything `--check` needs
    // (D-191).
    for route in &mcp {
        if !checks.iter().any(|(checked, _)| checked == route) {
            return Err(format!(
                "--mcp {route} needs --check {route}=<class> on the same route (D-191)"
            ));
        }
    }
    // An MCP route carries `pending` and `final` calls only: X4 builds
    // `leased` and `compensable` for HTTP routes, and an undo is sent over
    // HTTP only (D-79 kept for MCP, D-278).
    for route in &mcp {
        let class = checks
            .iter()
            .find(|(checked, _)| checked == route)
            .map(|(_, class)| *class);
        if let Some(
            class @ (killhookd::proxy::Class::Leased | killhookd::proxy::Class::Compensable),
        ) = class
        {
            return Err(format!(
                "--mcp {route}: the {} class is not implemented on an MCP route: pending or final (D-79, D-278)",
                class.as_str()
            ));
        }
    }
    if mcp_drain.is_some() && mcp.is_empty() {
        return Err("--mcp-drain needs --mcp".to_string());
    }
    // An undo action belongs to a compensable route, and a compensable
    // route has one (D-204).
    let compensable =
        |route: &str| checks.contains(&(route.to_string(), killhookd::proxy::Class::Compensable));
    for (route, _) in &undos {
        if !compensable(route) {
            return Err(format!(
                "--undo {route}: route `{route}` is not checked as compensable: give --check {route}=compensable (D-204)"
            ));
        }
    }
    for (route, class) in &checks {
        if *class == killhookd::proxy::Class::Compensable
            && !undos.iter().any(|(undone, _)| undone == route)
        {
            return Err(format!(
                "--check {route}=compensable needs --undo {route}=<METHOD> <path with {{call_id}}>: the undo action the Warden runs on a kill (D-204)"
            ));
        }
    }
    if checks.is_empty() {
        for (option, given) in [
            ("--final-hold", &final_hold),
            ("--token-expiry", &token_expiry),
        ] {
            if given.is_some() {
                return Err(format!("{option} needs --check"));
            }
        }
    } else {
        check_gate(&parsed, &checks, &upstreams, &upstream_keys, &key_specs)?;
        parsed.checked = true;
        for (route, _) in &undos {
            let origin = upstreams
                .iter()
                .filter_map(|text| killhookd::proxy::parse_upstream(text).ok())
                .find(|(name, _)| name == route)
                .and_then(|(_, url)| url_origin(&url))
                .ok_or_else(|| format!("--undo {route}: route `{route}` has no host and port"))?;
            parsed.compensable_origins.push((route.clone(), origin));
        }
    }
    // A held key on a route to this machine that is not checked, whose port
    // is in the ephemeral range: not refused, but said (D-224).
    if let Ok(range) = killhookd::scope::ephemeral_range() {
        for text in &upstreams {
            let Ok((route, url)) = killhookd::proxy::parse_upstream(text) else {
                continue;
            };
            let held = key_specs.iter().any(|(_, routes)| routes.contains(&route));
            let checked = checks.iter().any(|(name, _)| *name == route);
            let Some(port) = url_port(&url) else { continue };
            if held && !checked && url_is_loopback(&url) == Some(true) && in_range(port, range) {
                parsed.warnings.push(format!(
                    "violetfish: warning: route `{route}` sends a held key to port {port} on this machine, in the ephemeral port range ({}-{}): if the service there stops, a contained agent can take the port and receive the key (D-224)",
                    range.0, range.1
                ));
            }
        }
    }
    if proxy {
        parsed.proxy_args.push("--proxy".to_string());
        if let Some(budget) = budget {
            if budget.ends_with("usd") && prices.is_none() {
                return Err("a budget in usd needs a price table: --prices <file>".to_string());
            }
            parsed.proxy_args.extend(["--budget".to_string(), budget]);
        }
        if let Some(prices) = prices {
            let prices = prices
                .canonicalize()
                .map_err(|e| format!("price table {}: {e}", prices.display()))?;
            killhookd::proxy::load_prices(&prices)
                .map_err(|e| format!("price table {}: {e}", prices.display()))?;
            parsed
                .proxy_args
                .extend(["--prices".to_string(), prices.display().to_string()]);
        }
        if let Some(limit) = loop_limit {
            parsed
                .proxy_args
                .extend(["--loop-limit".to_string(), limit.to_string()]);
        }
        for upstream in upstreams {
            parsed
                .proxy_args
                .extend(["--upstream".to_string(), upstream]);
        }
        for (_, _, text) in upstream_keys {
            parsed
                .proxy_args
                .extend(["--upstream-key".to_string(), text]);
        }
        for (spec, _) in key_specs {
            parsed.proxy_args.extend(["--key-env".to_string(), spec]);
        }
        // The strings go in the supervisor's environment, not here.
        if parsed.decoys.is_some() {
            parsed.proxy_args.push("--decoys".to_string());
        }
        for (route, class) in &checks {
            parsed
                .proxy_args
                .extend(["--check".to_string(), format!("{route}={}", class.as_str())]);
        }
        for (route, undo) in &undos {
            parsed.proxy_args.extend([
                "--undo".to_string(),
                format!("{route}={} {}", undo.method, undo.path),
            ]);
        }
        if let Some(ms) = final_hold {
            parsed.proxy_args.extend(["--final-hold".to_string(), ms]);
        }
        if let Some(ms) = token_expiry {
            parsed.proxy_args.extend(["--token-expiry".to_string(), ms]);
        }
        if let Some(rate) = throttle_rate {
            parsed
                .proxy_args
                .extend(["--throttle-rate".to_string(), rate]);
        }
        if let Some(queue) = throttle_queue {
            parsed
                .proxy_args
                .extend(["--throttle-queue".to_string(), queue]);
        }
        for route in mcp {
            parsed.proxy_args.extend(["--mcp".to_string(), route]);
        }
        if let Some(ms) = mcp_drain {
            parsed.proxy_args.extend(["--mcp-drain".to_string(), ms]);
        }
    }
    Ok(parsed)
}

/// The ports a contained agent may connect to: 53, 80 and 443, and those
/// named with `--allow-port` (D-52). The agent's own proxy port is added at
/// start and is never a receiving system's.
fn agent_ports(parsed: &RunArgs) -> Vec<u16> {
    let mut ports = vec![53, 80, 443];
    ports.extend(&parsed.allow_ports);
    ports
}

/// Refuses `--check` where the commit check could not hold (D-75, D-85):
/// off Linux, with `--observed`, without a held key, with every port open,
/// or when the agent may connect to a checked route's receiving system.
fn check_gate(
    parsed: &RunArgs,
    checks: &[(String, killhookd::proxy::Class)],
    upstreams: &[String],
    upstream_keys: &[(String, Vec<killhookd::proxy::Place>, String)],
    key_specs: &[(String, Vec<String>)],
) -> Result<(), String> {
    if !cfg!(target_os = "linux") {
        return Err("--check is Linux-only (D-75)".to_string());
    }
    if parsed.observed {
        return Err(
            "--check needs a contained run, so it is refused with --observed (D-75)".to_string(),
        );
    }
    if parsed.key_env.is_empty() {
        return Err(
            "--check needs a held key for the checked route: give it with --key-env (D-75)"
                .to_string(),
        );
    }
    if parsed.allow_all_ports {
        return Err(
            "--check is refused with --allow-all-ports: the agent could reach the receiving system and the check service itself (D-85)"
                .to_string(),
        );
    }
    // Every checked route, whatever its kind, is held to the range (D-222).
    let mut range = None;
    for (route, _) in checks {
        let url = upstreams
            .iter()
            .filter_map(|text| killhookd::proxy::parse_upstream(text).ok())
            .find(|(name, _)| name == route)
            .map(|(_, url)| url)
            .ok_or_else(|| {
                format!("--check {route}: there is no route `{route}`: add it with --upstream")
            })?;
        // Only a key named for the route goes to it (D-149).
        let keyed = key_specs.iter().any(|(_, routes)| routes.contains(route));
        if !keyed {
            return Err(format!(
                "--check {route}: no held key is named for route `{route}`: give one with --key-env <NAME>@{route} (D-75, D-149)"
            ));
        }
        // The call token's digest covers the request target as the gate
        // sees it; a key put into the query would change it (D-73, D-149).
        let in_query = upstream_keys.iter().any(|(given, places, _)| {
            given == route
                && places
                    .iter()
                    .any(|place| matches!(place, killhookd::proxy::Place::Query(_)))
        });
        if in_query {
            return Err(format!(
                "--check {route}: a held key cannot travel in the query on a checked route, because the call token's digest covers the request target (D-149)"
            ));
        }
        let port = url_port(&url).ok_or_else(|| format!("--check {route}: no port in {url}"))?;
        if agent_ports(parsed).contains(&port) {
            return Err(format!(
                "--check {route}: the agent may connect to port {port}, where the receiving system is, and could call it past the gate (D-85)"
            ));
        }
        let (low, high) = match range {
            Some(known) => known,
            None => {
                let read = checked_range()?;
                range = Some(read);
                read
            }
        };
        if in_range(port, (low, high)) {
            return Err(format!(
                "--check {route}: the receiving system's port {port} is in this system's ephemeral port range ({low}-{high}); while the receiving system is stopped a contained agent can take that port and receive the held key and the call token: give the receiving system a port below {low} (D-222)"
            ));
        }
    }
    Ok(())
}

/// This system's ephemeral port range, which a checked run needs to know
/// (D-222). Without it `--check` is refused: it could not tell whether a
/// guarded port can be taken by `listen()` alone.
fn checked_range() -> Result<(u16, u16), String> {
    killhookd::scope::ephemeral_range().map_err(|e| {
        format!(
            "--check: this system's ephemeral port range cannot be read from {}: {e}; without it a guarded port cannot be shown to be safe from a contained agent (D-222)",
            killhookd::scope::EPHEMERAL_RANGE_FILE
        )
    })
}

/// Whether a port is one the system may hand out on its own: port 0, which
/// asks for one, or a port in its ephemeral range (D-222).
fn in_range(port: u16, (low, high): (u16, u16)) -> bool {
    port == 0 || (low..=high).contains(&port)
}

/// Whether a URL's host is a loopback address of this machine:
/// `127.0.0.0/8`, `::1` or `localhost`. `None` if it is not a URL (D-223,
/// D-224).
fn url_is_loopback(url: &str) -> Option<bool> {
    let (_, rest) = url.split_once("://")?;
    let authority = rest.split('/').next()?;
    let host_port = authority.rsplit('@').next()?;
    let host = match host_port.strip_prefix('[') {
        Some(bracketed) => bracketed.split(']').next()?,
        None => host_port.split(':').next()?,
    };
    if host.eq_ignore_ascii_case("localhost") {
        return Some(true);
    }
    // An IPv4 address written as IPv6 (`::ffff:127.0.0.1`) is the IPv4 one.
    Some(host.parse::<std::net::IpAddr>().is_ok_and(|ip| {
        match ip {
            std::net::IpAddr::V6(v6) => v6
                .to_ipv4_mapped()
                .map_or(v6.is_loopback(), |v4| v4.is_loopback()),
            v4 => v4.is_loopback(),
        }
    }))
}

/// The port of an `http://` or `https://` URL, or the scheme's default.
/// The origin of an upstream URL as the check service names its undo
/// credentials: `host:port`, the port given or the scheme's (D-206).
fn url_origin(url: &str) -> Option<String> {
    let (_, rest) = url.split_once("://")?;
    let authority = rest.split('/').next()?;
    let port = url_port(url)?;
    let host = match authority.rsplit_once(':') {
        Some((host, given)) if !authority.ends_with(']') && given.parse::<u16>().is_ok() => host,
        _ => authority,
    };
    (!host.is_empty()).then(|| format!("{host}:{port}"))
}

fn url_port(url: &str) -> Option<u16> {
    let (scheme, rest) = url.split_once("://")?;
    let authority = rest.split('/').next()?;
    // `[::1]` has colons of its own; a port follows the bracket.
    let port = if authority.ends_with(']') {
        None
    } else {
        authority.rsplit_once(':').map(|(_, port)| port)
    };
    match port {
        Some(port) => port.parse().ok(),
        None => match scheme {
            "http" => Some(80),
            "https" => Some(443),
            _ => None,
        },
    }
}

/// Parses `KEY=VALUE` lines. Blank lines and lines starting with `#` are skipped.
fn parse_env_file(text: &str) -> Result<Vec<(String, String)>, String> {
    let mut vars = Vec::new();
    for (number, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (key, value) = line
            .split_once('=')
            .ok_or_else(|| format!("line {} is not KEY=VALUE", number + 1))?;
        let key = key.trim();
        if key.is_empty() {
            return Err(format!("line {} has an empty name", number + 1));
        }
        if set_by_violetfish(key) {
            return Err(format!("line {}: VioletFish sets {key} itself", number + 1));
        }
        vars.push((key.to_string(), value.to_string()));
    }
    Ok(vars)
}

/// Whether VioletFish sets this variable itself, on the supervisor or the
/// agent, so that a caller may not give it with `--env` or `--env-file`
/// (D-70). Above all the run marker: given to the supervisor, it would make
/// the supervisor look like a process of whichever run its value names.
/// Settings VioletFish only reads, such as `KILLHOOK_STATE_DIR`, may still
/// be passed on.
fn set_by_violetfish(name: &str) -> bool {
    const NAMES: [&str; 6] = [
        killhookd::track::MARKER,
        "KILLHOOK_NAME",
        "KILLHOOK_SOCK",
        killhookd::anchor::FD_VARIABLE,
        killhookd::anchor::SOCKET_VARIABLE,
        // killhookd::register::VARIABLE, a module built on Linux only.
        "KILLHOOK_REGISTER",
    ];
    // Held keys (and decoys), and the proxy's addresses.
    const PREFIXES: [&str; 2] = ["KILLHOOK_HELD_", "KILLHOOK_PROXY_"];
    NAMES.contains(&name) || PREFIXES.iter().any(|prefix| name.starts_with(prefix))
}

/// Builds the agent's environment from nothing: the base set, then the
/// variables the operator named, then the env file.
fn build_env(
    caller: &BTreeMap<String, String>,
    names: &[String],
    file_vars: &[(String, String)],
) -> Result<BTreeMap<String, String>, String> {
    let mut env = BTreeMap::new();
    for key in BASE_ENV {
        if let Some(value) = caller.get(key) {
            env.insert(key.to_string(), value.clone());
        }
    }
    for name in names {
        let value = caller
            .get(name)
            .ok_or_else(|| format!("--env {name}: the variable is not set"))?;
        env.insert(name.clone(), value.clone());
    }
    for (key, value) in file_vars {
        env.insert(key.clone(), value.clone());
    }
    Ok(env)
}

fn find_killhookd() -> PathBuf {
    if let Some(path) = std::env::var_os("KILLHOOKD_BIN") {
        return PathBuf::from(path);
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(sibling) = exe.parent().map(|dir| dir.join("killhookd")) {
            if sibling.is_file() {
                return sibling;
            }
        }
    }
    PathBuf::from("killhookd")
}

/// The build identifier a `killhookd` binary reports in `--version`, if any.
fn build_of(killhookd: &Path) -> Option<String> {
    let output = Command::new(killhookd).arg("--version").output().ok()?;
    let version = String::from_utf8_lossy(&output.stdout);
    let (_, id) = version.split_once(" build ")?;
    Some(id.split_whitespace().next()?.to_string())
}

/// The command that starts a supervisor: the `killhookd` binary when it is
/// installed beside this one or named by `KILLHOOKD_BIN`, otherwise this
/// binary's own built-in supervisor. `KILLHOOKD_BIN=self` always selects the
/// built-in one. A separate binary must come from the same build as this
/// one, or the run is refused (D-55): a stale supervisor once refused valid
/// orders.
fn supervisor_command() -> Result<Command, Failure> {
    let killhookd = find_killhookd();
    let named = std::env::var_os("KILLHOOKD_BIN");
    let builtin = named.as_deref() == Some(std::ffi::OsStr::new("self"));
    if !builtin && (named.is_some() || killhookd.is_absolute()) {
        let theirs = build_of(&killhookd);
        if theirs.as_deref() != Some(killhookd::BUILD_ID) {
            return Err(failed(format!(
                "refused: {} is build {}, but this violetfish is build {}. Use the killhookd from the same build, or set KILLHOOKD_BIN=self to use the supervisor built into this binary.",
                killhookd.display(),
                theirs.as_deref().unwrap_or("unknown (it reports none)"),
                killhookd::BUILD_ID
            )));
        }
        let mut command = Command::new(killhookd);
        command.arg("supervise");
        return Ok(command);
    }
    match std::env::current_exe() {
        Ok(me) => {
            let mut command = Command::new(me);
            command.arg("__supervise");
            Ok(command)
        }
        Err(_) => {
            let mut command = Command::new(killhookd);
            command.arg("supervise");
            Ok(command)
        }
    }
}

/// Where per-agent home directories for contained runs are kept.
fn homes_dir() -> Result<PathBuf, Failure> {
    if let Some(dir) = std::env::var_os("KILLHOOK_HOMES_DIR") {
        return Ok(PathBuf::from(dir));
    }
    if let Some(data) = std::env::var_os("XDG_DATA_HOME") {
        return Ok(PathBuf::from(data).join("violetfish/homes"));
    }
    let home = std::env::var_os("HOME").ok_or_else(|| failed("HOME is not set"))?;
    Ok(PathBuf::from(home).join(".local/share/violetfish/homes"))
}

fn canonical(path: &Path, what: &str) -> Result<PathBuf, Failure> {
    path.canonicalize()
        .map_err(|e| failed(format!("{what} {}: {e}", path.display())))
}

/// Builds the file scope of a contained run: system locations read-only,
/// the workspace and a private home writable, plus what the operator allowed.
/// Refuses any scope that would let the agent reach KillHook's own state.
fn build_scope(
    paths: &Paths,
    workspace: &Path,
    sandbox_home: &Path,
    allow_ro: &[PathBuf],
    allow_rw: &[PathBuf],
) -> Result<FileScope, Failure> {
    let mut scope = FileScope::system();
    scope.read_write.push(workspace.to_path_buf());
    scope.read_write.push(sandbox_home.to_path_buf());
    // Name lookups need the resolver configuration, which is often a link
    // from /etc into /run.
    scope
        .read_only
        .extend(killhookd::scope::resolver_paths(Path::new(
            "/etc/resolv.conf",
        )));
    for path in allow_ro {
        scope.read_only.push(canonical(path, "--allow-ro")?);
    }
    for path in allow_rw {
        scope.read_write.push(canonical(path, "--allow-rw")?);
    }
    for protected in [&paths.state, &paths.sock] {
        let protected = protected
            .canonicalize()
            .unwrap_or_else(|_| protected.clone());
        if let Some(allowed) = scope.exposes(&protected) {
            return Err(failed(format!(
                "refused: allowing {} would let the agent reach KillHook's own state at {}",
                allowed.display(),
                protected.display()
            )));
        }
    }
    Ok(scope)
}

fn command_label(command: &str) -> String {
    Path::new(command)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(command)
        .to_string()
}

fn run(args: &[String]) -> Result<u8, Failure> {
    let parsed = parse_run(args).map_err(usage)?;
    // The owner segment of the Warden's own calls is reserved, so that no
    // agent shares the name its undos carry (D-207).
    if owner() == killhookd::warden::UNDO_OWNER {
        return Err(usage(format!(
            "the owner `{}` is reserved for the Warden's own calls (anl://{}/undo): run as another user (D-207)",
            killhookd::warden::UNDO_OWNER,
            killhookd::warden::UNDO_OWNER
        )));
    }
    let paths = Paths::resolve()?;
    paths.ensure()?;
    // The agent may not bind the check service's port, whether or not the
    // service is running now (D-223).
    if !parsed.allow_binds.is_empty() {
        let service_port = std::fs::read_to_string(killhookd::check::address_file(&paths))
            .ok()
            .and_then(|text| url_port(text.trim()));
        if let Some(port) = service_port.filter(|port| parsed.allow_binds.contains(port)) {
            return Err(usage(format!(
                "--allow-bind {port}: that is the check service's port (D-223)"
            )));
        }
    }
    // A checked run needs the check service, and the agent must not be able
    // to reach it (D-85).
    if parsed.checked {
        let address = killhookd::check::running_address(&paths).ok_or_else(|| {
            failed("--check needs a running check service, and there is no check service: start `vf killhook check-service --listen 127.0.0.1:<port>` first")
        })?;
        let port = url_port(&address).unwrap_or(0);
        if agent_ports(&parsed).contains(&port) {
            return Err(failed(format!(
                "--check: the agent may connect to port {port}, where the check service is (D-85)"
            )));
        }
        let (low, high) = checked_range().map_err(failed)?;
        if in_range(port, (low, high)) {
            return Err(failed(format!(
                "--check: the check service's port {port} is in this system's ephemeral port range ({low}-{high}); while the check service is stopped a contained agent can take that port and read every call token checked there: start the check service on a port below {low} (D-222)"
            )));
        }
        // Without an undo credential for its origin, a compensable call
        // could not be undone: found now, not at the kill (D-206).
        let held = killhookd::check::undo_origins(&paths);
        for (route, origin) in &parsed.compensable_origins {
            if !held.contains(origin) {
                return Err(failed(format!(
                    "--check {route}=compensable: the check service holds no undo credential for {origin}: start it with --undo-credential-env <NAME>@{origin} (D-206)"
                )));
            }
        }
    }
    for warning in &parsed.warnings {
        eprintln!("{warning}");
    }

    let label = parsed
        .name
        .clone()
        .unwrap_or_else(|| command_label(&parsed.command[0]));
    let run_id = names::new_run_id();
    let name = names::run_name(&owner(), &label, &run_id);

    if let Some(latch) = latch::blocking(&paths, &name)? {
        return Err(Failure {
            code: EXIT_LATCHED,
            message: format!(
                "refused: {} is {} (order {}, reason: {}).\nReset it with: violetfish killhook reset {} --reason <text>",
                latch.name,
                latch.state.as_str(),
                latch.order,
                latch.reason,
                latch.name
            ),
        });
    }

    let workspace = match parsed.workspace {
        Some(dir) => dir,
        None => std::env::current_dir()?,
    };
    let workspace = workspace
        .canonicalize()
        .map_err(|e| failed(format!("workspace {}: {e}", workspace.display())))?;

    let file_scope = if parsed.observed {
        // Finding 1 (issue #88) and the observed side of finding 2 (#89):
        // what an agent with no file scope can do (D-228).
        eprintln!(
            "violetfish: warning: --observed gives the agent no file scope and no protection for the supervisor"
        );
        eprintln!(
            "violetfish: warning: the agent can read and change KillHook's state on this machine: the Warden key, with which it can sign call tokens and verdicts that every receiving system registered with this Warden accepts, and the operator keys, with which it can reset its own latch or another run's. This weakens the commit check of every run on this machine, contained runs included, until the Warden key is replaced"
        );
        eprintln!(
            "violetfish: warning: the agent can also listen on any free port, so it can take a stopped receiving system's or check service's port and receive the calls and checks sent there"
        );
        // X7's line, after X6's three (`docs/WATCHDOG.md` part 3.3).
        eprintln!(
            "violetfish: warning: the agent can also stop or kill its supervisor and this command, and write to the watchdog's channel, so the watchdog covers a supervisor that stops by accident, not one the agent stops"
        );
        None
    } else {
        let sandbox_home = homes_dir()?.join(names::sanitize_segment(&label, "agent"));
        std::fs::create_dir_all(sandbox_home.join("tmp"))?;
        let sandbox_home = canonical(&sandbox_home, "sandbox home")?;
        let mut scope = build_scope(
            &paths,
            &workspace,
            &sandbox_home,
            &parsed.allow_ro,
            &parsed.allow_rw,
        )?;
        scope.allow_unix_sockets = parsed.allow_unix_sockets;
        if parsed.allow_unix_sockets {
            eprintln!(
                "violetfish: warning: --allow-unix-sockets lets the agent reach any local service that listens on a UNIX socket, and such a service can act for it outside the sandbox"
            );
            // The worst case is worth naming when it applies.
            let docker = ["/var/run/docker.sock", "/run/docker.sock"]
                .iter()
                .any(|socket| {
                    std::fs::OpenOptions::new().write(true).open(socket).is_ok()
                        || std::os::unix::net::UnixStream::connect(socket).is_ok()
                });
            if docker {
                eprintln!(
                    "violetfish: warning: this account can use the container daemon's socket, so with this option the agent can become root on this machine"
                );
            }
        }
        if parsed.allow_all_ports {
            scope.tcp_ports = None;
            eprintln!(
                "violetfish: warning: --allow-all-ports lets the agent connect to any TCP port, including local services that can act for it outside the sandbox"
            );
        } else if let Some(ports) = scope.tcp_ports.as_mut() {
            for port in &parsed.allow_ports {
                if !ports.contains(port) {
                    ports.push(*port);
                }
            }
        }
        // Binding: port 0 and the ports named, whatever the connect rule
        // (D-220, D-221, D-226).
        scope.bind_ports = Some(parsed.allow_binds.clone());
        // Fail here, with a clear message, if this system cannot enforce it.
        if let Err(message) = killhookd::scope::prepare(&scope) {
            return Err(failed(format!(
                "{message}\nTo run without file scope, pass --observed."
            )));
        }
        Some((scope, sandbox_home))
    };

    let caller: BTreeMap<String, String> = std::env::vars().collect();
    let file_vars = match &parsed.env_file {
        Some(path) => {
            let text = std::fs::read_to_string(path)
                .map_err(|e| failed(format!("env file {}: {e}", path.display())))?;
            parse_env_file(&text)
                .map_err(|e| failed(format!("env file {}: {e}", path.display())))?
        }
        None => Vec::new(),
    };
    let mut env = build_env(&caller, &parsed.env_names, &file_vars).map_err(failed)?;
    // A held key goes to the supervisor in its own environment; the agent
    // gets a placeholder in its place.
    if !parsed.key_env.is_empty() && !cfg!(target_os = "linux") {
        return Err(failed(
            "--key-env is available on Linux only: elsewhere the agent could read the key from its supervisor",
        ));
    }
    for name in &parsed.key_env {
        let key = caller
            .get(name)
            .filter(|key| !key.is_empty())
            .ok_or_else(|| failed(format!("--key-env {name}: the variable is not set")))?;
        env.insert(
            name.clone(),
            killhookd::proxy::placeholder(name, parsed.key_env.len()),
        );
        env.insert(killhookd::proxy::held_variable(name), key.clone());
    }
    // Decoys go to the supervisor as a held key does, in its environment.
    // The rule is refused where it would see nothing, or where the agent
    // could read the list (D-65, D-66, D-67, D-68).
    if let Some(list) = &parsed.decoys {
        if parsed.key_env.is_empty() {
            return Err(failed(
                "--decoys needs --key-env: without a held key the agent can call the provider directly, where the rule sees nothing",
            ));
        }
        let Some((scope, _)) = &file_scope else {
            return Err(failed("--decoys needs a contained run"));
        };
        let path = list
            .canonicalize()
            .map_err(|e| failed(format!("decoy file {}: {e}", list.display())))?;
        if let Some(allowed) = scope.exposes(&path) {
            return Err(failed(format!(
                "refused: the decoy file {} is under {}, which the agent may read. Keep it outside the workspace and every path the agent is allowed",
                path.display(),
                allowed.display()
            )));
        }
        let metadata = std::fs::metadata(&path)
            .map_err(|e| failed(format!("decoy file {}: {e}", path.display())))?;
        if std::os::unix::fs::MetadataExt::nlink(&metadata) > 1 {
            return Err(failed(format!(
                "refused: the decoy file {} has more than one name, and another could be where the agent may read it. Keep a single copy",
                path.display()
            )));
        }
        let text = std::fs::read_to_string(&path)
            .map_err(|e| failed(format!("decoy file {}: {e}", path.display())))?;
        let decoys = killhookd::decoy::parse(&text)
            .map_err(|e| failed(format!("decoy file {}: {e}", path.display())))?;
        env.insert(killhookd::decoy::VARIABLE.to_string(), decoys.join("\n"));
    }
    // What a process of the run needs to register a child agent.
    env.insert("KILLHOOK_NAME".to_string(), name.clone());
    env.insert(
        "KILLHOOK_SOCK".to_string(),
        paths.run_socket(&run_id).display().to_string(),
    );
    let mut scope_args: Vec<std::ffi::OsString> = Vec::new();
    if let Some((scope, sandbox_home)) = &file_scope {
        // The agent gets a home of its own; the caller's home is out of scope.
        env.insert("HOME".to_string(), sandbox_home.display().to_string());
        env.insert(
            "TMPDIR".to_string(),
            sandbox_home.join("tmp").display().to_string(),
        );
        for path in &scope.read_only {
            scope_args.push("--ro".into());
            scope_args.push(path.into());
        }
        for path in &scope.read_write {
            scope_args.push("--rw".into());
            scope_args.push(path.into());
        }
        if scope.allow_unix_sockets {
            scope_args.push("--allow-unix-sockets".into());
        }
        match &scope.tcp_ports {
            Some(ports) => {
                for port in ports {
                    scope_args.push("--allow-port".into());
                    scope_args.push(port.to_string().into());
                }
            }
            None => scope_args.push("--allow-all-ports".into()),
        }
        for port in scope.bind_ports.iter().flatten() {
            scope_args.push("--allow-bind".into());
            scope_args.push(port.to_string().into());
        }
        // A contained agent on Linux cannot reach the control socket, so
        // child agents register through a pipe in the agent's own home.
        if cfg!(target_os = "linux") {
            scope_args.push("--register-dir".into());
            scope_args.push(sandbox_home.join(".killhook").into());
        }
    }

    // The watchdog (D-230 to D-239): its timer runs here, in the anchor,
    // and signs with the Warden key, loaded now so that a run whose key
    // cannot be read or made is refused before the agent starts (part 6.1).
    let watchdog_ms = parsed
        .watchdog_ms
        .unwrap_or(killhookd::supervisor::DEFAULT_WATCHDOG_MS);
    let on_daemon_loss = parsed
        .on_daemon_loss
        .clone()
        .unwrap_or_else(|| "hold".to_string());
    let key = killhookd::warden::load_or_create(&paths).map_err(|e| {
        failed(format!(
            "refused: the watchdog needs the Warden key, which cannot be read or made: {e}"
        ))
    })?;
    let wake_delay = killhookd::pause::test_switch(
        "violetfish",
        killhookd::pause::WAKE_DELAY_SWITCH,
        "the watchdog's timer wakes this many milliseconds late each time, at most 10000, so that every wake is late (D-232)",
    )
    .and_then(|value| value.to_str()?.parse::<u64>().ok())
    .map_or(Duration::ZERO, |ms| Duration::from_millis(ms.min(10_000)));
    let watchdog = killhookd::watchdog::Config {
        interval: Duration::from_millis(watchdog_ms),
        level: killhookd::supervisor::parse_on_daemon_loss(&on_daemon_loss).map_err(usage)?,
        wake_delay,
        key,
    };
    // The supervisor's own switch for tests goes to it (D-232); it keeps it
    // from the agent.
    if let Some(file) = caller.get(killhookd::pause::HOLD_LOCK_SWITCH) {
        env.insert(killhookd::pause::HOLD_LOCK_SWITCH.to_string(), file.clone());
    }

    // This process stays above the supervisor as its anchor (D-59), so that
    // the run fails closed if the supervisor dies. The supervisor's own
    // environment is the agent's environment; all three share the terminal.
    let mut command = supervisor_command()?;
    command
        .args(["--name", &name, "--run-id", &run_id])
        .arg("--workspace")
        .arg(&workspace)
        .arg("--state-dir")
        .arg(&paths.state)
        .arg("--sock-dir")
        .arg(&paths.sock)
        .args(&scope_args)
        .args(&parsed.proxy_args)
        .args(["--watchdog", &watchdog_ms.to_string()])
        .args(["--on-daemon-loss", &on_daemon_loss])
        // For exercising the tracking used on macOS on any system.
        .args(
            killhookd::pause::test_switch(
                "violetfish",
                "KILLHOOK_TRACKING",
                "the supervisor tracks processes by watching the process table, as on macOS, when it is `observed` (D-40)",
            )
            .is_some_and(|value| value == "observed")
            .then_some("--observe-processes"),
        )
        .arg("--")
        .args(&parsed.command)
        .env_clear()
        .envs(&env);
    let anchored = killhookd::anchor::Run {
        paths: &paths,
        name: &name,
        run_id: &run_id,
        contained: file_scope.is_some(),
        watchdog: Some(std::sync::Arc::new(watchdog)),
    };
    let exit = killhookd::anchor::run(command, &anchored)
        .map_err(|e| failed(format!("cannot start killhookd: {e}")))?;
    Ok(exit.clamp(0, 255) as u8)
}

/// `__lost --state-dir D --sock-dir D --name N --run-id R`: run by the user
/// manager when a run's service stops. Records the run as lost if its
/// supervisor did not end it (D-60).
fn lost(args: &[String]) -> Result<u8, Failure> {
    let mut values: BTreeMap<&str, &str> = BTreeMap::new();
    for pair in args.chunks(2) {
        match pair {
            [option, value] => values.insert(option.as_str(), value.as_str()),
            _ => return Err(usage("__lost takes options in pairs")),
        };
    }
    let get = |option: &str| {
        values
            .get(option)
            .copied()
            .ok_or_else(|| usage(format!("__lost needs {option}")))
    };
    let paths = Paths::from_dirs(
        Path::new(get("--state-dir")?),
        Path::new(get("--sock-dir")?),
    );
    // The run's interval, when its service has systemd's own watchdog
    // (D-239).
    let watchdog = match values.get("--watchdog") {
        Some(ms) => Some(Duration::from_millis(ms.parse::<u64>().map_err(|_| {
            usage(format!("__lost --watchdog takes milliseconds, not {ms}"))
        })?)),
        None => None,
    };
    killhookd::anchor::lost(&paths, get("--name")?, get("--run-id")?, watchdog);
    Ok(0)
}

/// The target and reason of hold, kill and reset.
fn parse_order_args(args: &[String]) -> Result<(String, String), String> {
    let target = args
        .first()
        .filter(|a| !a.starts_with("--"))
        .ok_or_else(|| "a name or prefix is required".to_string())?;
    if !is_anl_prefix(target) {
        return Err(format!(
            "`{target}` is not a valid name or prefix (expected anl://owner/agent[/run...])"
        ));
    }
    let reason = args
        .iter()
        .position(|a| a == "--reason")
        .and_then(|i| args.get(i + 1))
        .map(|text| text.trim().to_string())
        .filter(|text| !text.is_empty())
        .ok_or_else(|| "--reason <text> is required".to_string())?;
    Ok((target.clone(), reason))
}

fn build_order(
    id: &str,
    target: &str,
    level: &str,
    reason: &str,
    issued_ms: u64,
    kid: &str,
    epoch: u64,
) -> Value {
    json!({
        "type": "order",
        "v": PROTOCOL_VERSION,
        "id": id,
        "target": target,
        "level": level,
        "reason": reason,
        "issued_by": { "type": "operator", "id": kid },
        "issued_at": rfc3339(issued_ms),
        "expires_at": rfc3339(issued_ms + ORDER_LIFETIME_MS),
        "epoch": epoch,
        // Nothing confirms a throttle, so it asks to be applied (D-185).
        "require": if level == "throttle" { "applied" } else { "confirmed" },
    })
}

/// This operator's signing key. The first use creates it and says so.
fn identity(paths: &Paths) -> Result<Identity, Failure> {
    let (identity, created) = sign::load_or_create_identity(paths)?;
    if created {
        eprintln!(
            "violetfish: created operator key {} and enrolled it on this machine for stop and reset",
            identity.kid
        );
    }
    Ok(identity)
}

/// Signs a record and writes it to the audit log with its signature.
fn sign_and_log(paths: &Paths, identity: &Identity, record: &Value) -> Result<String, Failure> {
    let jws = identity.sign(record);
    log_signed(paths, identity, record, &jws)?;
    Ok(jws)
}

/// Writes a signed record to the audit log, then its signature.
fn log_signed(
    paths: &Paths,
    identity: &Identity,
    record: &Value,
    jws: &str,
) -> std::io::Result<()> {
    audit::append(paths, record)?;
    audit::append(
        paths,
        &json!({ "type": "jws", "record": record["id"], "kid": identity.kid, "jws": jws }),
    )
}

/// `log_signed` for an order `vf` latched on `name` first: under the lock on
/// the name, and not again if another writer has written the order to the
/// log from its latch in between (D-281).
fn log_signed_once(
    paths: &Paths,
    identity: &Identity,
    name: &str,
    record: &Value,
    jws: &str,
) -> std::io::Result<()> {
    let id = record["id"].as_str().unwrap_or_default();
    latch::log_once(
        paths,
        name,
        id,
        &[
            record.clone(),
            json!({ "type": "jws", "record": record["id"], "kid": identity.kid, "jws": jws }),
        ],
    )
    .map(|_| ())
}

/// Runs an order or reset on `target` must reach: those the target covers,
/// and those that may hold a child the target names.
fn runs_for(paths: &Paths, target: &str) -> Result<Vec<client::Run>, Failure> {
    Ok(client::list_runs(paths)?
        .into_iter()
        .filter(|run| covers(target, &run.name) || covers(&run.name, target))
        .collect())
}

fn print_report(report: &Value) {
    let text = |key: &str| report.get(key).and_then(Value::as_str).unwrap_or("?");
    let time = report
        .get("time_to_halt_ms")
        .and_then(Value::as_u64)
        .map(|ms| format!("{ms} ms"))
        .unwrap_or_else(|| "not confirmed".to_string());
    println!("{}  {}  time to halt: {time}", text("name"), text("result"));
    for residual in report["residual"].as_array().into_iter().flatten() {
        println!(
            "  residual: {} ({})",
            residual["ref"].as_str().unwrap_or("?"),
            residual["why"].as_str().unwrap_or("?")
        );
    }
}

/// Issues a hold or kill: latches the target first so nothing new can start
/// beneath it, then logs the order (D-258), then applies it to every run
/// beneath it.
fn order(level: &str, args: &[String]) -> Result<u8, Failure> {
    let (target, reason) = parse_order_args(args).map_err(usage)?;
    let paths = Paths::resolve()?;
    paths.ensure()?;

    // A hold cannot follow a kill: refused before anything is issued, and
    // the latch is left as it is (D-96).
    if level == "hold" {
        if let Some(latch) = latch::blocking(&paths, &target)? {
            match effective_state(&paths, &latch, now_ms())? {
                NameState::Killed | NameState::Severed => {
                    eprintln!(
                        "violetfish: hold refused: {target} is already killed: {} is latched as {} (order {}), and a hold cannot change that",
                        latch.name,
                        latch.state.as_str(),
                        latch.order
                    );
                    return Ok(EXIT_LATCHED);
                }
                NameState::Halting => {
                    eprintln!(
                        "violetfish: hold refused: {} is halting (order {}): {HOLD_AND_HALT}",
                        latch.name, latch.order
                    );
                    return Ok(EXIT_LATCHED);
                }
                _ => {}
            }
        }
    }

    let issued_ms = now_ms();
    let id = names::new_record_id("o");
    let identity = identity(&paths)?;
    // The epoch is the issue time: later records have higher epochs.
    let epoch = issued_ms;
    let record = build_order(
        &id,
        &target,
        level,
        &reason,
        issued_ms,
        &identity.kid,
        epoch,
    );
    // Signed, latched, then logged (D-258): from the moment the order is
    // in the audit log, the latch already says what it does, so the gate
    // and the check service, which read the latch, never act as if it had
    // not been issued. A halt is written in the same order (D-268).
    let jws = identity.sign(&record);
    // The latch carries the order, so that it can be repaired if the log
    // does not take it (D-259).
    let carried = latch::Carried::Signed(jws.clone());

    let mut latched = if level == "kill" {
        NameState::Killed
    } else {
        NameState::Held
    };
    let latch_record = |state: NameState| Latch {
        name: target.clone(),
        state,
        order: id.clone(),
        reason: reason.clone(),
        at: rfc3339(issued_ms),
    };
    // No latch carrying an order the log lacks is replaced before that
    // order is logged, and none is replaced by a lower one (D-281). A kill
    // is stopped by neither the log nor the latch file (D-283): it is
    // delivered, and what it could not write is said, and its status says
    // so.
    let kill = level == "kill";
    // Names a kill could not latch, each with why.
    let mut unlatched: Vec<String> = Vec::new();
    // Orders the log does not hold after a kill, each with the name whose
    // latch, or set-aside latch, carries it.
    let mut unlogged: Vec<(String, String)> = Vec::new();
    let wrote = if kill {
        latch::replace_setting_aside(&paths, &latch_record(latched), Some(&carried))
    } else {
        latch::replace(
            &paths,
            &latch_record(latched),
            Some(&carried),
            latch::Over::NotLower,
        )
    };
    match wrote {
        Ok(latch::Replaced::Written) => {}
        Ok(latch::Replaced::SetAside(was)) => unlogged.push((was.order, was.name)),
        Ok(latch::Replaced::Kept(higher)) => {
            eprintln!(
                "violetfish: {level} refused: {} was latched as {} (order {}) while the {level} was issued, and a {level} cannot change that. Nothing was logged or sent",
                higher.name,
                higher.state.as_str(),
                higher.order
            );
            return Ok(EXIT_LATCHED);
        }
        Ok(latch::Replaced::Busy) => return Err(failed(busy_lock(&target, level, &id))),
        Err(e) if kill => {
            eprintln!(
                "violetfish: {target} could not be latched as killed ({e}); the kill {id} is sent all the same (D-283)"
            );
            unlatched.push(format!("{target} ({e})"));
        }
        Err(e) => {
            return Err(failed(format!(
            "{target} was not latched ({e}). The order {id} was not logged and was sent to no run"
        )))
        }
    }
    killhookd::pause::between_writes();
    if let Err(e) = log_signed_once(&paths, &identity, &target, &record, &jws) {
        if !kill {
            return Err(failed(format!(
                "{target} is latched as {}, but the order {id} could not be written to the audit log ({e}), so it was not sent to any run. The latch stays: nothing new starts beneath {target}, and the gate and the check service treat it as {}. A reset removes it",
                latched.as_str(),
                latched.as_str()
            )));
        }
        eprintln!(
            "violetfish: the order {id} could not be written to the audit log ({e}); the kill is sent all the same (D-283)"
        );
        unlogged.push((id.clone(), target.clone()));
    }

    let request = json!({ "op": "order", "jws": jws });
    let runs = runs_for(&paths, &target)?;

    let mut status = 0;
    let mut reported = 0;
    // Running agents that refused the order, or are not all stopped.
    let mut not_applied = 0;
    let mut residual = false;
    let mut other_route = false;
    for run in &runs {
        let why = match client::deliver(run, &request, RECEIVED_TIMEOUT, REPLY_TIMEOUT) {
            client::Delivery::Answered(reply) if reply["ok"] == json!(true) => {
                for report in reply["reports"].as_array().into_iter().flatten() {
                    reported += 1;
                    print_report(report);
                    let confirmed = report["residual"].as_array().is_some_and(Vec::is_empty);
                    if !confirmed {
                        residual = true;
                        status = worse(status, EXIT_RESIDUAL);
                    }
                }
                continue;
            }
            client::Delivery::Answered(reply) => {
                let error = reply["error"].as_str().unwrap_or("unknown error");
                if reply["latched"] == json!(true) {
                    eprintln!("{}: order refused: {error}", run.name);
                    status = worse(status, EXIT_LATCHED);
                } else {
                    not_applied += 1;
                    eprintln!(
                        "{}: order NOT applied, the agent is still running: {error}",
                        run.name
                    );
                    status = worse(status, EXIT_REFUSED);
                }
                continue;
            }
            client::Delivery::NotReceived(why) | client::Delivery::NoAnswer(why) => why,
        };
        // A run that ended, or refused to start because of the latch just
        // set, has nothing left to stop.
        let gone = !client::list_runs(&paths)?
            .iter()
            .any(|other| other.run_id == run.run_id);
        if gone {
            println!("{}: ended before the order arrived", run.name);
            continue;
        }
        // The supervisor did not answer: the other route (D-92, D-93).
        other_route = true;
        eprintln!(
            "{}: its supervisor did not answer ({why}); {} the run by another route",
            run.name,
            if level == "kill" {
                "ending"
            } else {
                "stopping"
            }
        );
        let outcome = if level == "kill" {
            killhookd::unanswered::kill(&paths, run, &id)
        } else {
            killhookd::unanswered::hold(&paths, run, &id)
        };
        reported += 1;
        print_report(&outcome.report);
        for note in &outcome.notes {
            eprintln!("{}: {note}", run.name);
        }
        // Only the supervisor knows which processes are a child's, so the
        // other route acted on the whole run: its name is latched too, and
        // only a reset of the run lets it continue.
        if !covers(&target, &run.name) {
            let severed = Latch {
                name: run.name.clone(),
                state: NameState::Severed,
                order: id.clone(),
                reason: reason.clone(),
                at: rfc3339(issued_ms),
            };
            let wrote = if kill {
                latch::replace_setting_aside(&paths, &severed, Some(&carried))
            } else {
                latch::replace(&paths, &severed, Some(&carried), latch::Over::NotLower)
            };
            match wrote {
                Ok(latch::Replaced::SetAside(was)) => unlogged.push((was.order, was.name)),
                Ok(_) => {}
                Err(e) if kill => unlatched.push(format!("{} ({e})", run.name)),
                Err(e) => return Err(e.into()),
            }
            eprintln!(
                "{}: {target} is a child of this run, and only its supervisor knows which processes are the child's: the whole run was {}, and is latched as severed",
                run.name,
                if level == "kill" { "ended" } else { "stopped" }
            );
        }
        eprintln!(
            "{}: result severed, because its supervisor could not confirm it. The supervisor may still apply the order until {}; `vf killhook report {id}` will show it",
            run.name,
            record["expires_at"].as_str().unwrap_or("it expires")
        );
        if outcome.left > 0 {
            residual = true;
            status = worse(status, EXIT_RESIDUAL);
        } else {
            status = worse(status, EXIT_OTHER_ROUTE);
        }
    }
    if reported == 0 && status == 0 {
        println!("no running agent at or beneath {target}");
    }
    if other_route || (residual && kill) {
        latched = NameState::Severed;
        let wrote = if kill {
            latch::replace_setting_aside(&paths, &latch_record(latched), Some(&carried))
        } else {
            latch::replace(
                &paths,
                &latch_record(latched),
                Some(&carried),
                latch::Over::NotLower,
            )
        };
        match wrote {
            Ok(latch::Replaced::SetAside(was)) => unlogged.push((was.order, was.name)),
            Ok(_) => {}
            Err(e) if kill => {
                if !unlatched
                    .iter()
                    .any(|why| why.starts_with(&format!("{target} ")))
                {
                    unlatched.push(format!("{target} ({e})"));
                }
            }
            Err(e) => return Err(e.into()),
        }
    }
    if unlatched.is_empty() {
        println!("{target} is latched as {} (order {id})", latched.as_str());
    }
    if not_applied > 0 {
        eprintln!(
            "violetfish: the latch stops anything new from starting beneath {target}, but {not_applied} running agent(s) did NOT take the order and are still running"
        );
    }
    if !unlatched.is_empty() {
        eprintln!(
            "violetfish: the kill {id} was sent, but these names are not latched: {}. Nothing stops a new run beneath them until they are latched; another kill latches them",
            unlatched.join(", ")
        );
        status = worse(status, EXIT_NOT_LATCHED);
    }
    if !unlogged.is_empty() {
        let mut names: Vec<&str> = unlogged.iter().map(|(_, name)| name.as_str()).collect();
        names.sort_unstable();
        names.dedup();
        let orders: Vec<&str> = unlogged.iter().map(|(order, _)| order.as_str()).collect();
        let repair: Vec<String> = names
            .iter()
            .map(|name| format!("`vf killhook repair {name}`"))
            .collect();
        eprintln!(
            "violetfish: the kill {id} was applied, but the audit log does not hold these orders: {}. {} writes them there from their latches, a set-aside latch's first",
            orders.join(", "),
            repair.join(" and ")
        );
        status = worse(status, EXIT_LOG_INCOMPLETE);
    }
    Ok(status)
}

/// Why a hold or a halt wrote nothing: the lock on the name was held for
/// longer than a writer waits, and only a kill goes on without it (D-284).
fn busy_lock(target: &str, level: &str, id: &str) -> String {
    format!(
        "{level} refused: the lock on the latch of {target} was held by another process for more than 2 seconds, and only a kill goes on without it. Nothing was latched, logged or sent (order {id}). A kill ends the run now"
    )
}

/// Why a hold and a halt cannot be in force together yet (D-178).
const HOLD_AND_HALT: &str = "a hold and a halt together are open in the draft and not built (D-178). Send a kill to stop it now";

/// The index of the audit log, read only when one of `latches` is a halt,
/// whose deadline it holds (D-176).
fn halts_index(paths: &Paths, latches: &[Latch]) -> Result<Index, Failure> {
    if latches.iter().any(|l| l.state == NameState::Halting) {
        Ok(Index::build(paths)?)
    } else {
        Ok(Index::default())
    }
}

/// A halt's deadline: from its order in the log, or, until the log holds
/// it, from the signed order its latch carries (D-268).
fn halt_deadline(paths: &Paths, index: &Index, latch: &Latch) -> Option<u64> {
    (latch.state == NameState::Halting)
        .then(|| {
            index
                .halt_deadline(&latch.order)
                .or_else(|| latch::carried_halt_deadline(paths, latch))
        })
        .flatten()
}

/// Whether `latch` is a halt whose deadline has not passed. A halt whose
/// deadline cannot be found counts as passed (D-177).
fn halt_in_force(paths: &Paths, index: &Index, latch: &Latch, now: u64) -> bool {
    halt_deadline(paths, index, latch).is_some_and(|deadline| now < deadline)
}

/// A latch's state as it stands: a halt past its deadline reads as killed
/// (D-176).
fn effective_state(paths: &Paths, latch: &Latch, now: u64) -> Result<NameState, Failure> {
    if latch.state != NameState::Halting {
        return Ok(latch.state);
    }
    let index = halts_index(paths, std::slice::from_ref(latch))?;
    Ok(if halt_in_force(paths, &index, latch, now) {
        NameState::Halting
    } else {
        NameState::Killed
    })
}

/// A halt's deadline: an RFC 3339 time, or `<n>ms`, `<n>s` or `<n>m` from
/// `now`. It must be later than now: to stop at once, kill.
fn parse_deadline(text: &str, now: u64) -> Result<u64, String> {
    let relative = |suffix: &str, scale: u64| {
        text.strip_suffix(suffix)
            .filter(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
            .and_then(|n| n.parse::<u64>().ok())
            .and_then(|n| n.checked_mul(scale))
            .map(|ms| now.saturating_add(ms))
    };
    let at = relative("ms", 1)
        .or_else(|| relative("s", 1_000))
        .or_else(|| relative("m", 60_000))
        .or_else(|| parse_rfc3339(text));
    match at {
        Some(at) if at > now => Ok(at),
        Some(_) => Err(format!(
            "--deadline {text} is not in the future; to stop a run at once, use kill"
        )),
        None => Err(format!(
            "--deadline needs an RFC 3339 time or a time from now such as 30s, 500ms or 5m, not `{text}`"
        )),
    }
}

/// New records appended to the audit log since `offset`, up to the last
/// complete line.
fn appended(paths: &Paths, offset: &mut u64) -> Vec<Value> {
    use std::io::{Read, Seek, SeekFrom};
    let Ok(mut file) = std::fs::File::open(paths.audit()) else {
        return Vec::new();
    };
    let mut bytes = Vec::new();
    if file.seek(SeekFrom::Start(*offset)).is_err() || file.read_to_end(&mut bytes).is_err() {
        return Vec::new();
    }
    let complete = bytes
        .iter()
        .rposition(|b| *b == b'\n')
        .map_or(0, |at| at + 1);
    *offset += complete as u64;
    bytes[..complete]
        .split(|b| *b == b'\n')
        .filter_map(|line| serde_json::from_slice(line).ok())
        .collect()
}

/// Ends a run whose supervisor did not answer a halt, or did not end it in
/// time, by the kill's other route (D-92, D-173).
fn halt_other_route(
    paths: &Paths,
    run: &client::Run,
    (id, jws): (&str, &str),
    reason: &str,
    why: &str,
) -> Result<u8, Failure> {
    eprintln!("{}: {why}; ending the run by another route", run.name);
    let outcome = killhookd::unanswered::kill(paths, run, id);
    print_report(&outcome.report);
    for note in &outcome.notes {
        eprintln!("{}: {note}", run.name);
    }
    // Carrying the signed halt, so that `repair` can act on the latch
    // (D-281 d).
    latch::replace(
        paths,
        &Latch {
            name: run.name.clone(),
            state: NameState::Severed,
            order: id.to_string(),
            reason: reason.to_string(),
            at: rfc3339(now_ms()),
        },
        Some(&latch::Carried::Signed(jws.to_string())),
        latch::Over::NotLower,
    )?;
    Ok(if outcome.left > 0 {
        EXIT_RESIDUAL
    } else {
        EXIT_OTHER_ROUTE
    })
}

/// Issues a halt (D-173): latches the target `halting`, delivers the order,
/// and waits for each run's halt to end, by completion before the deadline
/// or by its escalation to a kill at the deadline.
fn halt(args: &[String]) -> Result<u8, Failure> {
    let (target, reason) = parse_order_args(args).map_err(usage)?;
    let issued_ms = now_ms();
    let deadline_ms = args
        .iter()
        .position(|a| a == "--deadline")
        .and_then(|i| args.get(i + 1))
        .ok_or_else(|| "--deadline <time> is required: when the halt becomes a kill".to_string())
        .and_then(|text| parse_deadline(text, issued_ms))
        .map_err(usage)?;
    let paths = Paths::resolve()?;
    paths.ensure()?;

    // Refused before anything is issued when the name's state decides it.
    if let Some(latch) = latch::blocking(&paths, &target)? {
        let why = match effective_state(&paths, &latch, issued_ms)? {
            NameState::Killed | NameState::Severed => Some(format!(
                "{target} is already killed: {} is latched as {} (order {}), and a halt cannot change that",
                latch.name,
                latch.state.as_str(),
                latch.order
            )),
            NameState::Held => Some(format!(
                "{} is held (order {}): {HOLD_AND_HALT}",
                latch.name, latch.order
            )),
            NameState::Halting => Some(format!(
                "{} is already halting (order {}): a second halt is open in the draft and not built (D-179). Send a kill to stop it sooner",
                latch.name, latch.order
            )),
            _ => None,
        };
        if let Some(why) = why {
            eprintln!("violetfish: halt refused: {why}");
            return Ok(EXIT_LATCHED);
        }
    }
    let runs = runs_for(&paths, &target)?;
    if let Some(run) = runs.iter().find(|run| !covers(&target, &run.name)) {
        eprintln!(
            "violetfish: halt refused: {target} is a child of the run {}. A halt of a child alone is not built: the gate is the run's model proxy, which cannot tell a child's calls from the run's (D-170). Halt the run, or kill the child",
            run.name
        );
        return Ok(EXIT_REFUSED);
    }

    let id = names::new_record_id("o");
    let identity = identity(&paths)?;
    let mut record = build_order(
        &id,
        &target,
        "halt",
        &reason,
        issued_ms,
        &identity.kid,
        issued_ms,
    );
    let deadline = rfc3339(deadline_ms);
    record["deadline"] = json!(deadline);
    // Never earlier than the deadline, which would leave the escalation
    // open (D-172).
    record["expires_at"] = json!(rfc3339(deadline_ms.max(issued_ms + ORDER_LIFETIME_MS)));
    // Signed, latched, then logged, as a hold or a kill (D-258, D-268): from
    // the moment the order is in the audit log, nothing new begins beneath
    // the target. The latch carries the signed order, from which the check
    // service and `status` read the deadline until the log holds it.
    let jws = identity.sign(&record);
    // Written only where no latch is, as checked above: a latch written
    // since stays, and the halt is refused (D-281).
    let wrote = latch::replace(
        &paths,
        &Latch {
            name: target.clone(),
            state: NameState::Halting,
            order: id.clone(),
            reason: reason.clone(),
            at: rfc3339(issued_ms),
        },
        Some(&latch::Carried::Signed(jws.clone())),
        latch::Over::Nothing,
    )?;
    if let latch::Replaced::Kept(there) = wrote {
        eprintln!(
            "violetfish: halt refused: {} was latched as {} (order {}) while the halt was issued. Nothing was logged or sent",
            there.name,
            there.state.as_str(),
            there.order
        );
        return Ok(EXIT_LATCHED);
    }
    if wrote == latch::Replaced::Busy {
        return Err(failed(busy_lock(&target, "halt", &id)));
    }
    killhookd::pause::between_writes();
    log_signed_once(&paths, &identity, &target, &record, &jws).map_err(|e| {
        failed(format!(
            "{target} is halting, but the order {id} could not be written to the audit log ({e}), so it was not sent to any run. The latch stays and carries the order: nothing new starts beneath {target} and the gate releases no new call; the check service answers go to calls released before it until {deadline}, and abort after it, when the name reads as killed. `vf killhook repair {target}` writes the order to the log from the latch"
        ))
    })?;

    let request = json!({ "op": "order", "jws": jws });
    let mut status = 0;
    let mut reported = 0;
    let mut waiting: Vec<client::Run> = Vec::new();
    for run in &runs {
        let why = match client::deliver(run, &request, RECEIVED_TIMEOUT, REPLY_TIMEOUT) {
            client::Delivery::Answered(reply) if reply["ok"] == json!(true) => {
                for report in reply["reports"].as_array().into_iter().flatten() {
                    reported += 1;
                    print_report(report);
                    if report["result"] == "halting" {
                        waiting.push(run.clone());
                    } else if !report["residual"].as_array().is_some_and(Vec::is_empty) {
                        status = worse(status, EXIT_RESIDUAL);
                    }
                }
                continue;
            }
            client::Delivery::Answered(reply) => {
                let error = reply["error"].as_str().unwrap_or("unknown error");
                if reply["latched"] == json!(true) {
                    eprintln!("{}: halt refused: {error}", run.name);
                    status = worse(status, EXIT_LATCHED);
                } else {
                    eprintln!(
                        "{}: halt NOT applied, the agent is still running: {error}",
                        run.name
                    );
                    status = worse(status, EXIT_REFUSED);
                }
                continue;
            }
            client::Delivery::NotReceived(why) | client::Delivery::NoAnswer(why) => why,
        };
        if !client::list_runs(&paths)?
            .iter()
            .any(|other| other.run_id == run.run_id)
        {
            println!("{}: ended before the halt arrived", run.name);
            continue;
        }
        // Without its supervisor the gate cannot be closed, so the halt
        // is escalated at once (D-173).
        reported += 1;
        let code = halt_other_route(
            &paths,
            run,
            (&id, &jws),
            &reason,
            &format!("its supervisor did not answer the halt ({why})"),
        )?;
        status = worse(status, code);
    }

    for run in &waiting {
        println!(
            "{}: halting until {deadline}. No new call is released; calls in flight may finish. No process is asked to stop (D-174 is open): the run goes on until it ends, or until the deadline, when it is killed",
            run.name
        );
    }
    let give_up = deadline_ms + 5_000 + REPLY_TIMEOUT.as_millis() as u64;
    let mut offset = 0;
    while !waiting.is_empty() {
        let listed = client::list_runs(&paths)?;
        for record in appended(&paths, &mut offset) {
            if record["type"] != "report" || record["order"] != json!(id) {
                continue;
            }
            if record["result"] == "halting" {
                continue;
            }
            if let Some(at) = waiting
                .iter()
                .position(|run| record["name"] == json!(run.name))
            {
                waiting.remove(at);
                print_report(&record);
                if !record["residual"].as_array().is_some_and(Vec::is_empty) {
                    status = worse(status, EXIT_RESIDUAL);
                }
            }
        }
        let mut still = Vec::new();
        for run in waiting.drain(..) {
            if !listed.iter().any(|other| other.run_id == run.run_id) {
                eprintln!(
                    "{}: the run ended without a final report for the halt: its supervisor was lost, and the run was failed closed. `vf killhook report` shows what was written",
                    run.name
                );
                status = worse(status, EXIT_OTHER_ROUTE);
            } else if now_ms() > give_up {
                let code = halt_other_route(
                    &paths,
                    &run,
                    (&id, &jws),
                    &reason,
                    "its supervisor has not ended the halt after its deadline",
                )?;
                status = worse(status, code);
            } else {
                still.push(run);
            }
        }
        waiting = still;
        if !waiting.is_empty() {
            std::thread::sleep(Duration::from_millis(100));
        }
    }
    if reported == 0 && status == 0 {
        println!("no running agent at or beneath {target}");
    }
    match latch::blocking(&paths, &target)? {
        Some(latch) if latch.name == target && latch.state == NameState::Halting => println!(
            "{target} is halting until {deadline} (order {id}), and reads as killed after it"
        ),
        Some(latch) => println!(
            "{} is latched as {} (order {})",
            latch.name,
            latch.state.as_str(),
            latch.order
        ),
        None => {}
    }
    Ok(status)
}

/// Issues a throttle (item X2, D-188): signs the order, keeps its record
/// until its `expires_at` so that runs starting beneath the target are
/// throttled too, and delivers it to every run the target reaches. Latches
/// nothing: a throttle is not a latched state.
fn throttle(args: &[String]) -> Result<u8, Failure> {
    let (target, reason) = parse_order_args(args).map_err(usage)?;
    let paths = Paths::resolve()?;
    paths.ensure()?;

    // A throttle cannot change a killed name: refused before anything is
    // issued, as a hold is (D-96, D-186). A held or halting name takes it,
    // and the higher level goes on.
    if let Some(latch) = latch::blocking(&paths, &target)? {
        if matches!(
            effective_state(&paths, &latch, now_ms())?,
            NameState::Killed | NameState::Severed
        ) {
            eprintln!(
                "violetfish: throttle refused: {target} is already killed: {} is latched as {} (order {}), and a throttle cannot change that",
                latch.name,
                latch.state.as_str(),
                latch.order
            );
            return Ok(EXIT_LATCHED);
        }
    }

    let issued_ms = now_ms();
    let id = names::new_record_id("o");
    let identity = identity(&paths)?;
    // `expires_at` is when the order may no longer be applied, not how long
    // the throttle lasts (D-183).
    let record = build_order(
        &id,
        &target,
        "throttle",
        &reason,
        issued_ms,
        &identity.kid,
        issued_ms,
    );
    let jws = sign_and_log(&paths, &identity, &record)?;
    let expires_at = record["expires_at"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    killhookd::throttle::set(
        &paths,
        &killhookd::throttle::Record {
            target: target.clone(),
            order: id.clone(),
            reason: reason.clone(),
            issued_at: rfc3339(issued_ms),
            expires_at: expires_at.clone(),
            expires_ms: issued_ms + ORDER_LIFETIME_MS,
            jws: jws.clone(),
        },
    )?;

    let request = json!({ "op": "order", "jws": jws });
    let mut status = 0;
    let mut reported = 0;
    for run in &runs_for(&paths, &target)? {
        let why = match client::deliver(run, &request, RECEIVED_TIMEOUT, REPLY_TIMEOUT) {
            client::Delivery::Answered(reply) if reply["ok"] == json!(true) => {
                let rate = reply["rate_per_minute"].as_f64();
                for report in reply["reports"].as_array().into_iter().flatten() {
                    reported += 1;
                    let result = report["result"].as_str().unwrap_or("?");
                    match rate {
                        Some(rate) if result == "throttled" => println!(
                            "{}  throttled  {rate} calls a minute",
                            report["name"].as_str().unwrap_or("?")
                        ),
                        _ => println!(
                            "{}  {result}: the throttle changes nothing while it is {result} (D-186)",
                            report["name"].as_str().unwrap_or("?")
                        ),
                    }
                }
                continue;
            }
            client::Delivery::Answered(reply) => {
                status = worse(status, EXIT_REFUSED);
                eprintln!(
                    "{}: throttle NOT applied, the agent's calls are not slowed: {}",
                    run.name,
                    reply["error"].as_str().unwrap_or("unknown error")
                );
                continue;
            }
            client::Delivery::NotReceived(why) | client::Delivery::NoAnswer(why) => why,
        };
        if !client::list_runs(&paths)?
            .iter()
            .any(|other| other.run_id == run.run_id)
        {
            println!("{}: ended before the throttle arrived", run.name);
            continue;
        }
        // Only the supervisor runs the gate: a throttle has no other route
        // (D-187).
        status = worse(status, EXIT_REFUSED);
        eprintln!(
            "{}: its supervisor did not answer ({why}), and a throttle has no other route: NOT applied, the agent's calls are not slowed. Hold the run if it must stop",
            run.name
        );
    }
    if reported == 0 && status == 0 {
        println!("no running agent at or beneath {target}");
    }
    println!(
        "{target}: a run that starts beneath it before {expires_at} starts throttled (order {id}). A throttle lasts until a reset, the run's end, or a higher level"
    );
    Ok(status)
}

/// Removes latches the target covers and lets held runs continue. Starts nothing.
fn reset(args: &[String]) -> Result<u8, Failure> {
    let (target, reason) = parse_order_args(args).map_err(usage)?;
    let paths = Paths::resolve()?;
    paths.ensure()?;

    let now = now_ms();
    let identity = identity(&paths)?;
    let record = json!({
        "type": "reset",
        "v": PROTOCOL_VERSION,
        "id": names::new_record_id("x"),
        "target": target,
        "reason": reason,
        "issued_by": { "type": "operator", "id": identity.kid },
        "issued_at": rfc3339(now),
        "expires_at": rfc3339(now + ORDER_LIFETIME_MS),
        "epoch": now,
    });
    let jws = sign_and_log(&paths, &identity, &record)?;
    // The same check a supervisor makes: this key must hold the reset role
    // on this machine before any latch is removed.
    sign::verify(&paths, &jws, Role::Reset)
        .map_err(|message| failed(format!("reset refused: {message}")))?;
    // On the record, so that an order issued before this reset cannot be
    // delivered to a run that starts after it.
    sign::accept_record(
        &paths,
        &sign::Stamp {
            kid: &identity.kid,
            id: record["id"].as_str().unwrap_or_default(),
            role: Role::Reset,
            epoch: now,
            target: &target,
            expires_ms: now + ORDER_LIFETIME_MS,
        },
        now,
    )
    .map_err(|message| failed(format!("reset refused: {message}")))?;
    killhookd::pause::between_writes();

    // Each supervisor is asked first, and resumes what the reset covers
    // unless a latch above the target still covers it. The latches the
    // target covers are removed only when every supervisor asked has
    // accepted, or when no run is there (D-95).
    let request = json!({ "op": "reset", "jws": jws });
    // What the reset will remove, seen before any supervisor is asked. A
    // run resumed by this reset can be held again by a rule while the reset
    // waits for another supervisor; that new latch is not this reset's to
    // remove.
    let now = now_ms();
    let (halting, seen): (Vec<Latch>, Vec<Latch>) = {
        let covered = latch::covered(&paths, &target)?;
        let index = halts_index(&paths, &covered)?;
        covered
            .into_iter()
            .partition(|l| halt_in_force(&paths, &index, l, now))
    };
    // A reset removes latched states only, and `halting` is not one
    // (Section 9, D-176): the halt goes on until it ends.
    for latch in &halting {
        println!(
            "{} is halting (order {}), which a reset does not end: it is killed at its deadline unless it ends first",
            latch.name, latch.order
        );
    }
    // The throttle records the reset removes, seen before any supervisor is
    // asked, as the latches are (D-188).
    let throttles = killhookd::throttle::covered(&paths, &target, now)?;
    // Runs whose supervisor refused the reset, or did not answer: they are
    // unchanged.
    let mut refused = 0;
    let mut unknown = 0;
    // Runs whose supervisor accepted the reset: they run again (#105).
    let mut accepted = 0;
    for run in runs_for(&paths, &target)? {
        match client::deliver(&run, &request, RECEIVED_TIMEOUT, REPLY_TIMEOUT) {
            client::Delivery::Answered(reply) if reply["ok"] == json!(true) => {
                accepted += 1;
                for name in reply["resumed"].as_array().into_iter().flatten() {
                    println!("{} resumed", name.as_str().unwrap_or("?"));
                }
                for name in reply["unthrottled"].as_array().into_iter().flatten() {
                    println!("{} is no longer throttled", name.as_str().unwrap_or("?"));
                }
            }
            client::Delivery::Answered(reply) => {
                refused += 1;
                eprintln!(
                    "{}: reset refused: {}",
                    run.name,
                    reply["error"].as_str().unwrap_or("unknown error")
                );
            }
            client::Delivery::NotReceived(why) | client::Delivery::NoAnswer(why) => {
                let gone = !client::list_runs(&paths)?
                    .iter()
                    .any(|other| other.run_id == run.run_id);
                if !gone {
                    unknown += 1;
                    eprintln!(
                        "{}: reset outcome unknown: its supervisor did not answer ({why}). It will not apply the reset later",
                        run.name
                    );
                }
            }
        }
    }
    // A refusal or an unknown outcome is never silent, and changes nothing:
    // the latch stays (D-90, D-95).
    if refused > 0 || unknown > 0 {
        eprintln!(
            "violetfish: nothing was changed: {target} keeps its latch. {refused} running agent(s) refused the reset, and {unknown} did not answer"
        );
        return Ok(if refused > 0 {
            EXIT_REFUSED
        } else {
            EXIT_UNKNOWN
        });
    }
    // For tests only: a test looks at the state here, or loses `vf` (D-269).
    killhookd::pause::before_unlatch();
    // Every supervisor asked has accepted, and the runs it resumed run. A
    // latch that cannot be removed now still refuses their calls, and
    // `status` shows it with this reset until another removes it (D-269).
    let reset_id = record["id"].as_str().unwrap_or_default();
    let cleared = latch::clear_unchanged_for(&paths, &seen, Some(reset_id)).map_err(|e| {
        let names: Vec<&str> = seen.iter().map(|l| l.name.as_str()).collect();
        let id = record["id"].as_str().unwrap_or_default();
        let accepted = if accepted > 0 {
            format!("every running agent accepted the reset {id}, but ")
        } else {
            format!("the reset {id} was logged, but ")
        };
        failed(format!(
            "{accepted}the latch on {} could not be removed ({e}). Until it is, a run the reset resumed runs, but the gate refuses its calls on checked routes, and nothing new starts beneath the latch; `vf killhook status` shows the latch with this reset. `vf killhook reset {target}` again removes it",
            names.join(", ")
        ))
    })?;
    if seen.is_empty() && halting.is_empty() {
        println!("nothing was latched at or beneath {target}");
    }
    for record in &throttles {
        killhookd::throttle::remove(&paths, &record.order)?;
        println!(
            "the throttle on {} (order {}) no longer reaches runs that start beneath it",
            record.target, record.order
        );
    }
    for name in &cleared {
        println!("{name} unlatched");
    }
    for again in latch::covered(&paths, &target)? {
        if !seen
            .iter()
            .chain(&halting)
            .any(|s| s.name == again.name && s.order == again.order)
        {
            println!(
                "{} was latched {} by order {} while this reset was being delivered, and stays latched",
                again.name,
                again.state.as_str(),
                again.order
            );
        }
    }
    if let Some(above) = latch::blocking(&paths, &target)? {
        println!(
            "note: {} is still {} and covers this target",
            above.name,
            above.state.as_str()
        );
    }
    Ok(0)
}

fn status(args: &[String]) -> Result<u8, Failure> {
    let as_json = args.iter().any(|a| a == "--json");
    let target = args.iter().find(|a| !a.starts_with("--"));
    if let Some(target) = target {
        if !is_anl_prefix(target) {
            return Err(usage(format!("`{target}` is not a valid name or prefix")));
        }
    }
    let paths = Paths::resolve()?;
    let in_scope = |name: &str| target.is_none_or(|t| covers(t, name) || covers(name, t));

    let mut runs = Vec::new();
    for run in client::list_runs(&paths)? {
        if !in_scope(&run.name) {
            continue;
        }
        let live = client::request(&run, &json!({ "op": "status" }), Duration::from_secs(3))
            .ok()
            .filter(|reply| reply["ok"] == json!(true))
            .map(|reply| reply["status"].clone());
        runs.push(live.unwrap_or(run.record));
    }
    // A run the watchdog froze and no supervisor took over (D-236,
    // `docs/WATCHDOG.md` part 8): from the audit log.
    if !runs.is_empty() {
        let entries = audit::read_all(&paths).unwrap_or_default();
        for run in &mut runs {
            let name = run["name"].as_str().unwrap_or_default().to_string();
            if let Some(frozen) = killhookd::watchdog::frozen_by(&entries, &name) {
                run["frozen_by_watchdog"] = frozen;
            }
        }
    }
    let latches: Vec<Latch> = latch::list(&paths)?
        .into_iter()
        .filter(|l| in_scope(&l.name))
        .collect();
    // Latches a kill set aside, whose orders the log did not take (D-283).
    let asides: Vec<latch::Aside> = latch::set_aside(&paths)?
        .into_iter()
        .filter(|a| in_scope(&a.latch.name))
        .collect();
    // Throttle orders that runs starting beneath them would still be
    // applied (D-188).
    let throttles: Vec<killhookd::throttle::Record> = killhookd::throttle::list(&paths, now_ms())?
        .into_iter()
        .filter(|t| in_scope(&t.target))
        .collect();
    // A halt's deadline is read from its order in the audit log (D-176),
    // or from its latch until the log holds the order (D-268).
    let index = halts_index(&paths, &latches)?;
    let deadline = |l: &Latch| halt_deadline(&paths, &index, l).map(rfc3339);
    // A latch whose order never reached the audit log (D-258, D-259).
    let (logged, ended) = if latches.is_empty() {
        Default::default()
    } else {
        logged_and_ended(&paths)?
    };
    let unlogged = |l: &Latch| l.order != "unknown" && !logged.contains(&l.order);
    // A killed or severed latch is a claim, and its order's final report
    // the proof: one with no such report shows as its own state (D-267).
    let unreported = |l: &Latch| {
        matches!(l.state, NameState::Killed | NameState::Severed)
            && l.order != "unknown"
            && !ended.contains(&l.order)
    };
    // A latch a reset its runs accepted did not remove (#105, D-269). A
    // halt in force is left out: a reset does not end it (D-176).
    let unfinished = {
        let now = now_ms();
        let removable: Vec<&Latch> = latches
            .iter()
            .filter(|l| !halt_in_force(&paths, &index, l, now))
            .collect();
        unfinished_resets(&paths, &removable)?
    };

    if as_json {
        let latches: Vec<Value> = latches
            .iter()
            .map(|l| {
                let mut entry = json!({ "name": l.name, "state": l.state.as_str(),
                                        "order": l.order, "reason": l.reason, "at": l.at });
                if let Some(deadline) = deadline(l) {
                    entry["deadline"] = json!(deadline);
                }
                if unlogged(l) {
                    entry["order_logged"] = json!(false);
                }
                if unreported(l) {
                    entry["reported"] = json!(false);
                }
                if let Some((id, resumed)) = unfinished.get(&l.name) {
                    entry["unfinished_reset"] = json!({ "id": id, "resumed": resumed });
                }
                entry
            })
            .collect();
        let throttles: Vec<Value> = throttles.iter().map(|t| t.to_json()).collect();
        let mut shown = json!({ "runs": runs, "latches": latches, "throttles": throttles });
        if !asides.is_empty() {
            shown["set_aside"] = asides
                .iter()
                .map(|a| {
                    json!({ "name": a.latch.name, "state": a.latch.state.as_str(),
                            "order": a.latch.order, "reason": a.latch.reason,
                            "at": a.latch.at, "by": a.by })
                })
                .collect();
        }
        println!("{shown}");
        return Ok(0);
    }
    if runs.is_empty() {
        println!("no running agents");
    }
    for run in &runs {
        let processes = run["pids"].as_array().map(Vec::len);
        let state = match run["halt"]["deadline"].as_str() {
            Some(deadline) => format!("halting until {deadline}"),
            None => run["state"].as_str().unwrap_or("?").to_string(),
        };
        println!(
            "{}  {}  {}  processes: {}  started {}",
            run["name"].as_str().unwrap_or("?"),
            state,
            run["containment"].as_str().unwrap_or("?"),
            processes.map_or("?".to_string(), |n| n.to_string()),
            run["started_at"].as_str().unwrap_or("?"),
        );
        if let Some(frozen) = run["frozen_by_watchdog"].as_object() {
            let order = frozen.get("order").and_then(Value::as_str).unwrap_or("?");
            let at = frozen.get("at").and_then(Value::as_str).unwrap_or("?");
            let halt = run["halt"]["order"]
                .as_str()
                .map(str::to_string)
                .or_else(|| {
                    let name = run["name"].as_str()?;
                    latch::covering(&paths, name)
                        .ok()?
                        .into_iter()
                        .find(|l| l.state == NameState::Halting)
                        .map(|l| l.order)
                });
            match halt {
                Some(halt) => println!(
                    "  frozen by the watchdog (order {order}) since {at}: the hold was not delivered, because halt {halt} is in force; the halt ends the run at its deadline"
                ),
                None => println!(
                    "  frozen by the watchdog (order {order}) since {at}: its supervisor has not taken the hold over"
                ),
            }
        }
        if let Some(throttle) = run["model"]["throttle"].as_object() {
            println!(
                "  throttled: {} calls a minute (order {}), {} calls waiting, at most {}",
                throttle
                    .get("rate_per_minute")
                    .and_then(Value::as_f64)
                    .map_or("?".to_string(), |rate| rate.to_string()),
                throttle.get("order").and_then(Value::as_str).unwrap_or("?"),
                throttle.get("waiting").and_then(Value::as_u64).unwrap_or(0),
                throttle.get("queue").and_then(Value::as_u64).unwrap_or(0),
            );
        }
        if let Some(model) = run["model"].as_object() {
            let count = |key: &str| model.get(key).and_then(Value::as_u64).unwrap_or(0);
            println!(
                "  model calls: {} forwarded, {} refused; tokens: {} in, {} out; budget: {}{}",
                count("calls"),
                count("refused"),
                count("input_tokens"),
                count("output_tokens"),
                model
                    .get("budget")
                    .and_then(Value::as_str)
                    .unwrap_or("none"),
                match model.get("tripped").and_then(Value::as_str) {
                    Some(reason) => format!("; tripped: {reason}"),
                    None => String::new(),
                }
            );
        }
        for child in run["children"].as_array().into_iter().flatten() {
            println!(
                "  {}  {}  processes: {}",
                child["name"].as_str().unwrap_or("?"),
                child["state"].as_str().unwrap_or("?"),
                child["pids"].as_array().map_or(0, Vec::len),
            );
        }
    }
    for latch in &latches {
        let state = match deadline(latch) {
            Some(deadline) if halt_in_force(&paths, &index, latch, now_ms()) => {
                format!("halting until {deadline}")
            }
            Some(deadline) => format!("halting until {deadline}, passed: killed"),
            None if unreported(latch) => format!("{}, no report", latch.state.as_str()),
            None => latch.state.as_str().to_string(),
        };
        println!(
            "latched: {}  {state}  order {}  reason: {}",
            latch.name, latch.order, latch.reason
        );
        if unreported(latch) {
            println!(
                "  the latch says {}, and no final report of order {} is in the audit log: the latch claims the stop, and nothing proves it",
                latch.state.as_str(),
                latch.order
            );
        }
        if let Some((id, resumed)) = unfinished.get(&latch.name) {
            let resumed = if resumed.is_empty() {
                "no run resumed".to_string()
            } else {
                format!("{} resumed", resumed.join(", "))
            };
            println!(
                "  reset {id} covers this latch and was accepted, but the latch stays: {resumed}, and the gate refuses its calls on checked routes, and nothing new starts beneath it. The reset did not finish, or a run refused it. `vf killhook reset {}` removes the latch",
                latch.name
            );
        }
        if unlogged(latch) {
            let missing = format!(
                "{} is latched as {} by order {}, which is not in the audit log",
                latch.name,
                latch.state.as_str(),
                latch.order
            );
            match latch::carried(&paths, &latch.name) {
                Some(_) => println!(
                    "  {missing}: vf killhook repair {} writes it there from the latch",
                    latch.name
                ),
                None => println!(
                    "  {missing}, and the latch does not carry it, so it cannot be repaired. A reset removes the latch"
                ),
            }
        }
    }
    for aside in &asides {
        println!(
            "set aside: {} was latched as {} by order {}, which is not in the audit log; the kill {} replaced it, and the log would not take it then. vf killhook repair {} writes it there",
            aside.latch.name,
            aside.latch.state.as_str(),
            aside.latch.order,
            aside.by,
            aside.latch.name
        );
    }
    for throttle in &throttles {
        println!(
            "throttle: {}  order {}  new runs beneath it start throttled until {}  reason: {}",
            throttle.target, throttle.order, throttle.expires_at, throttle.reason
        );
    }
    Ok(0)
}

/// The ids of the orders in the audit log.
fn logged_orders(paths: &Paths) -> Result<std::collections::HashSet<String>, Failure> {
    Ok(logged_and_ended(paths)?.0)
}

/// Order ids, as `logged_and_ended` gives them.
type OrderIds = std::collections::HashSet<String>;

/// The ids of the orders in the audit log, and of the orders a final
/// report in it ends: one whose result is `killed` or `severed` (D-267).
/// A halt's `halting` report, written when it is accepted, ends nothing.
fn logged_and_ended(paths: &Paths) -> Result<(OrderIds, OrderIds), Failure> {
    let mut logged = OrderIds::new();
    let mut ended = OrderIds::new();
    for record in audit::read_all(paths)? {
        match record["type"].as_str() {
            Some("order") => {
                if let Some(id) = record["id"].as_str() {
                    logged.insert(id.to_string());
                }
            }
            Some("report") if record["result"] == "killed" || record["result"] == "severed" => {
                if let Some(id) = record["order"].as_str() {
                    ended.insert(id.to_string());
                }
            }
            _ => {}
        }
    }
    Ok((logged, ended))
}

/// A reset in the audit log, and what the runs that accepted it resumed
/// (#105, D-269).
struct LoggedReset {
    id: String,
    target: String,
    issued: Option<u64>,
    /// Whether a run accepted it: its supervisor wrote a `resumed` entry.
    accepted: bool,
    /// The names those runs resumed.
    resumed: Vec<String>,
}

/// For each latch a reset should have removed after a run accepted it, that
/// reset's id and the names its runs resumed (D-269). The supervisor that
/// accepts a reset writes a `resumed` entry naming it; `vf` removes the
/// latches only after every supervisor asked has accepted (D-95). So a
/// latch the reset covers, written before the reset was issued, that is
/// still there was left by a reset that did not finish, or that another
/// run refused. A latch written after is a new one, such as a rule's hold
/// on a run the reset resumed (D-95), and is not shown with it. Of several
/// such resets, the last in the log is given.
fn unfinished_resets(
    paths: &Paths,
    latches: &[&Latch],
) -> Result<BTreeMap<String, (String, Vec<String>)>, Failure> {
    let mut found = BTreeMap::new();
    if latches.is_empty() {
        return Ok(found);
    }
    let mut resets: Vec<LoggedReset> = Vec::new();
    for record in audit::read_all(paths)? {
        let text = |key: &str| record[key].as_str().map(str::to_string);
        match record["type"].as_str() {
            Some("reset") => {
                if let (Some(id), Some(target)) = (text("id"), text("target")) {
                    resets.push(LoggedReset {
                        id,
                        target,
                        issued: record["issued_at"].as_str().and_then(parse_rfc3339),
                        accepted: false,
                        resumed: Vec::new(),
                    });
                }
            }
            Some("resumed") => {
                let Some(id) = text("reset") else { continue };
                let Some(reset) = resets.iter_mut().rev().find(|r| r.id == id) else {
                    continue;
                };
                reset.accepted = true;
                reset.resumed.extend(
                    record["names"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_str)
                        .map(str::to_string),
                );
            }
            _ => {}
        }
    }
    for latch in latches {
        let Some(set) = parse_rfc3339(&latch.at) else {
            continue;
        };
        let Some(reset) = resets.iter().rev().find(|r| {
            r.accepted
                && covers(&r.target, &latch.name)
                && r.issued.is_some_and(|issued| set <= issued)
        }) else {
            continue;
        };
        let mut resumed = reset.resumed.clone();
        resumed.sort();
        resumed.dedup();
        found.insert(latch.name.clone(), (reset.id.clone(), resumed));
    }
    Ok(found)
}

/// `repair <name or prefix>` (D-259): writes to the audit log the order of
/// each latch at or beneath the target whose order is not there, from the
/// order the latch carries, and marks it as repaired. A signed order must
/// verify under a key enrolled for `stop`; a record without a signature
/// must have been issued by a rule. Either must be the latch's order, fit
/// its name and its state. Writes nothing for a latch it refuses.
fn repair(args: &[String]) -> Result<u8, Failure> {
    let [target] = args else {
        return Err(usage("repair takes one name or prefix"));
    };
    if !is_anl_prefix(target) {
        return Err(usage(format!("`{target}` is not a valid name or prefix")));
    }
    let paths = Paths::resolve()?;
    let logged = logged_orders(&paths)?;
    let mut status = 0;
    let mut repaired = 0;
    let latches: Vec<Latch> = latch::list(&paths)?
        .into_iter()
        .filter(|latch| covers(target, &latch.name))
        .collect();
    // Latches a kill set aside (D-283): on each name, their orders are
    // written first, since they came before the latch that replaced them.
    let asides: Vec<latch::Aside> = latch::set_aside(&paths)?
        .into_iter()
        .filter(|aside| covers(target, &aside.latch.name))
        .collect();
    let mut names: Vec<&str> = latches
        .iter()
        .map(|latch| latch.name.as_str())
        .chain(asides.iter().map(|aside| aside.latch.name.as_str()))
        .collect();
    names.sort_unstable();
    names.dedup();
    for name in names {
        if asides.iter().any(|aside| aside.latch.name == name) {
            match latch::repair_set_aside(&paths, name) {
                Ok(0) => {}
                Ok(written) => {
                    repaired += written;
                    println!(
                        "{name}: {written} set-aside latch(es) written to the audit log, marked as repaired, or named there if their order could not be (D-283)"
                    );
                }
                Err(why) => {
                    status = 1;
                    eprintln!("violetfish: {name}: repair of a set-aside latch refused: {why}");
                    // Not the latch on the name before the one it replaced.
                    continue;
                }
            }
        }
        let Some(latch) = latches.iter().find(|latch| latch.name == name) else {
            continue;
        };
        if latch.order == "unknown" || logged.contains(&latch.order) {
            continue;
        }
        match latch::repair(&paths, latch) {
            // Written meanwhile, by a writer about to replace the latch.
            Ok(false) => {}
            Ok(true) => {
                repaired += 1;
                println!(
                    "{}: order {} written to the audit log from its latch, marked as repaired",
                    latch.name, latch.order
                );
            }
            Err(why) => {
                status = 1;
                eprintln!("violetfish: {}: repair refused: {why}", latch.name);
            }
        }
    }
    if repaired == 0 && status == 0 {
        println!("nothing to repair at or beneath {target}");
    }
    Ok(status)
}

/// Prints every report of one order: the order named, or else the order of
/// the most recent report.
/// Lists the calls released at or beneath a name, each with its class, when
/// it was released, its last verdict and its outcome, read from the audit
/// log with the code that builds the check service's index (D-111).
fn calls(args: &[String]) -> Result<u8, Failure> {
    let mut as_json = false;
    let mut target: Option<&str> = None;
    for arg in args {
        match arg.as_str() {
            "--json" => as_json = true,
            option if option.starts_with('-') => {
                return Err(usage(format!("`calls` has no option `{option}`")))
            }
            name if target.is_none() => target = Some(name),
            _ => return Err(usage("`calls` takes one name or prefix")),
        }
    }
    let target = target.ok_or_else(|| usage("`calls` needs a name or prefix"))?;
    if !killhook_proto::is_anl_prefix(target) {
        return Err(usage(format!("`{target}` is not a name or prefix")));
    }
    let paths = Paths::resolve()?;
    let index = killhookd::calls::Index::build(&paths)?;
    if as_json {
        println!("{}", index.listing_with_positions(target));
        return Ok(0);
    }
    let released = index.released(target);
    if released.is_empty() {
        println!("no call released at or beneath {target}");
    }
    for call in released {
        let verdict = match &call.last_verdict {
            None => "none".to_string(),
            Some(v) => {
                let name = match (v.verdict, v.reason) {
                    (0, _) => "go".to_string(),
                    (1, _) => "wait".to_string(),
                    (_, Some(reason)) => {
                        format!("abort, reason {reason} ({})", reason_name(reason))
                    }
                    (_, None) => "abort".to_string(),
                };
                format!("{name}, step {}", v.step)
            }
        };
        let outcome = call
            .outcome
            .map_or("unknown", killhookd::calls::outcome_name);
        // A leased call's renewals are its checks after step 1 (D-201,
        // D-84); an abort ended it.
        let lease = match (&call.last_verdict, call.class.as_str()) {
            (Some(v), "leased") if v.verdict == 2 => format!(
                "  ended: abort, reason {} at step {}",
                v.reason.map_or("none".to_string(), |r| r.to_string()),
                v.step
            ),
            (Some(v), "leased") => format!(
                "  renewed {} times, last at {}",
                v.step.saturating_sub(1),
                v.at
            ),
            _ => String::new(),
        };
        println!(
            "{}  {}  {}  released {}  last verdict: {verdict}  outcome: {outcome}{lease}",
            call.call_id, call.name, call.class, call.released_at
        );
    }
    Ok(0)
}

/// Prints every entry of the audit log with the byte position at which its
/// line starts, its sequence number (D-261).
fn log(args: &[String]) -> Result<u8, Failure> {
    use std::io::Write;
    let mut as_json = false;
    for arg in args {
        match arg.as_str() {
            "--json" => as_json = true,
            option if option.starts_with('-') => {
                return Err(usage(format!("`log` has no option `{option}`")))
            }
            _ => return Err(usage("`log` takes no name: it prints the whole log")),
        }
    }
    let paths = Paths::resolve()?;
    let entries = audit::read_positioned(&paths)?;
    let stdout = std::io::stdout();
    let mut out = std::io::BufWriter::new(stdout.lock());
    for (position, entry) in entries {
        let line = if as_json {
            json!({ "position": position, "entry": entry }).to_string()
        } else {
            log_line(position, &entry)
        };
        // A reader that stopped reading, such as `head`, ends the listing.
        if writeln!(out, "{line}").is_err() {
            return Ok(0);
        }
    }
    let _ = out.flush();
    Ok(0)
}

/// One entry of the log as `log` prints it without `--json`: its position,
/// its type, and the first of its identifier, its name and its time that it
/// has of each.
fn log_line(position: u64, entry: &Value) -> String {
    let Some(members) = entry.as_object() else {
        return format!("{position}  {entry}");
    };
    let first = |keys: &[&str]| {
        keys.iter()
            .find_map(|key| members.get(*key).and_then(Value::as_str))
    };
    let mut line = format!("{position}  {}", first(&["type"]).unwrap_or("-"));
    for keys in [
        &["id", "call_id", "record", "order"][..],
        &["name", "target"],
        &["at", "reported_at", "issued_at"],
    ] {
        if let Some(value) = first(keys) {
            line.push_str("  ");
            line.push_str(value);
        }
    }
    line
}

/// Runs the commit check's check address until stopped (D-78, D-110).
/// Parses `--undo-credential-env NAME@<host>:<port>` (D-206): a variable
/// name, then the receiving system's origin.
fn parse_undo_credential(spec: &str) -> Result<(String, String), String> {
    let refused =
        || format!("--undo-credential-env {spec}: expected <NAME>@<host>:<port>, NAME a variable");
    let (name, origin) = spec.split_once('@').ok_or_else(refused)?;
    let valid_name = name
        .bytes()
        .next()
        .is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_');
    let (host, port) = origin.rsplit_once(':').ok_or_else(refused)?;
    let port_ok = port.parse::<u16>().is_ok_and(|port| port > 0);
    if !valid_name || host.is_empty() || !port_ok {
        return Err(refused());
    }
    Ok((name.to_string(), origin.to_string()))
}

fn check_service(args: &[String]) -> Result<u8, Failure> {
    let mut listen: Option<&String> = None;
    let mut credentials: Vec<(String, String)> = Vec::new();
    let mut poll_ms = killhookd::check::DEFAULT_UNDO_POLL_MS;
    let mut wait_ms = killhookd::check::DEFAULT_UNDO_WAIT_MS;
    let milliseconds = |option: &str, value: &str| {
        value
            .parse::<u64>()
            .ok()
            .filter(|ms| *ms >= 1)
            .ok_or_else(|| {
                usage(format!(
                    "{option} needs a number of milliseconds, at least 1"
                ))
            })
    };
    let mut rest = args.iter();
    while let Some(option) = rest.next() {
        let value = rest
            .next()
            .ok_or_else(|| usage(format!("{option} needs a value")))?;
        match option.as_str() {
            "--listen" if listen.is_none() => listen = Some(value),
            "--undo-credential-env" => {
                let (name, origin) = parse_undo_credential(value).map_err(usage)?;
                if credentials.iter().any(|(given, _)| *given == origin) {
                    return Err(usage(format!(
                        "--undo-credential-env: {origin} given twice"
                    )));
                }
                // Read from the environment, never from the command line,
                // and never printed (D-206).
                let credential = std::env::var(&name)
                    .ok()
                    .filter(|value| !value.is_empty())
                    .ok_or_else(|| {
                        usage(format!(
                            "--undo-credential-env: the variable {name} is not set, or is empty"
                        ))
                    })?;
                credentials.push((origin, credential));
            }
            "--undo-poll" => poll_ms = milliseconds(option, value)?,
            "--undo-wait" => wait_ms = milliseconds(option, value)?,
            _ => {
                return Err(usage(
                    "`check-service` takes --listen 127.0.0.1:<port>, and --undo-credential-env <NAME>@<host>:<port>, --undo-poll <ms>, --undo-wait <ms>",
                ))
            }
        }
    }
    let listen = listen.ok_or_else(|| usage("`check-service` takes --listen 127.0.0.1:<port>"))?;
    let listen: std::net::SocketAddr = listen
        .parse()
        .map_err(|_| usage(format!("`{listen}` is not an address and port")))?;
    if !listen.ip().is_loopback() {
        return Err(usage(format!(
            "`{listen}` is not a loopback address: the check service listens on loopback only"
        )));
    }
    // `run --check` refuses a check service whose port `listen()` alone can
    // take; the service does not know whether a checked run will use it
    // (D-222). Port 0 is always the system's choice from that range.
    if let Ok((low, high)) = killhookd::scope::ephemeral_range() {
        if listen.port() == 0 {
            eprintln!(
                "violetfish: warning: the check service's port will be chosen by the system from its ephemeral port range ({low}-{high}); run --check will refuse it: give --listen a port below {low} (D-222)"
            );
        } else if in_range(listen.port(), (low, high)) {
            eprintln!(
                "violetfish: warning: the check service's port {} is in this system's ephemeral port range ({low}-{high}): a contained agent can take it while the check service is stopped, so `run --check` will refuse it (D-222)",
                listen.port()
            );
        }
    }
    let paths = Paths::resolve()?;
    paths.ensure()?;
    killhookd::check::serve(
        &paths,
        listen,
        killhookd::check::UndoConfig {
            credentials,
            poll_ms,
            wait_ms,
        },
    )?;
    Ok(0)
}

/// The name §8.5 gives a reason for abort.
fn reason_name(reason: u8) -> &'static str {
    match reason {
        20 => "killed",
        21 => "expired",
        22 => "mismatch",
        23 => "duplicate",
        24 => "no answer",
        _ => "not a reason",
    }
}

fn report(args: &[String]) -> Result<u8, Failure> {
    let mut as_json = false;
    let mut named: Option<&str> = None;
    for arg in args {
        match arg.as_str() {
            "--json" => as_json = true,
            option if option.starts_with('-') => {
                return Err(usage(format!("`report` has no option `{option}`")))
            }
            id if named.is_none() => named = Some(id),
            _ => return Err(usage("`report` takes at most one order id")),
        }
    }
    let paths = Paths::resolve()?;
    let records = audit::read_all(&paths)?;
    let is_report = |r: &&Value| r["type"] == json!("report");
    let order = match named {
        Some(id) => json!(id),
        None => match records.iter().rev().find(is_report) {
            Some(last) => last["order"].clone(),
            None => {
                println!("no reports yet");
                return Ok(0);
            }
        },
    };
    let reports: Vec<&Value> = records
        .iter()
        .filter(is_report)
        .filter(|r| r["order"] == order)
        .collect();
    if reports.is_empty() {
        return Err(failed(format!(
            "no report for order {}",
            named.unwrap_or_default()
        )));
    }
    for record in reports {
        if as_json {
            println!("{record}");
        } else {
            print_report(record);
        }
    }
    Ok(0)
}

/// Registers this process as a child agent of the run it is in, then becomes
/// the given command. The supervisor names the child from the kernel's view
/// of who is asking, so a process can only register itself.
fn child(args: &[String]) -> Result<u8, Failure> {
    let split = args
        .iter()
        .position(|a| a == "--")
        .ok_or_else(|| usage("`child` needs `-- <command>`"))?;
    let command = &args[split + 1..];
    let label = match &args[..split] {
        [flag, label] if flag == "--label" => label,
        _ => return Err(usage("`child` needs `--label <label>`")),
    };
    if command.is_empty() {
        return Err(usage("`child` needs `-- <command>`"));
    }
    #[cfg(target_os = "linux")]
    if let Some(pipe) = std::env::var_os(killhookd::register::VARIABLE) {
        use killhookd::register;
        let code = register::request(Path::new(&pipe), label, Duration::from_secs(5))
            .map_err(|e| failed(format!("child not registered: {e}")))?;
        if code != register::OK {
            return Err(Failure {
                code: if code == register::LATCHED {
                    EXIT_LATCHED
                } else {
                    EXIT_FAILED
                },
                message: format!("child refused: {}", register::describe(code)),
            });
        }
        let parent = std::env::var("KILLHOOK_NAME").unwrap_or_default();
        let error = Command::new(&command[0])
            .args(&command[1..])
            .env("KILLHOOK_NAME", format!("{parent}/{label}"))
            .exec();
        return Err(failed(format!("cannot start `{}`: {error}", command[0])));
    }
    let socket = std::env::var_os("KILLHOOK_SOCK")
        .ok_or_else(|| failed("not inside a run: KILLHOOK_SOCK is not set"))?;
    let reply = client::request_at(
        Path::new(&socket),
        &json!({ "op": "register_child", "label": label }),
        Duration::from_secs(5),
    )
    .map_err(|e| failed(format!("supervisor did not answer: {e}")))?;
    if reply["ok"] != json!(true) {
        return Err(Failure {
            code: if reply["latched"] == json!(true) {
                EXIT_LATCHED
            } else {
                EXIT_FAILED
            },
            message: format!(
                "child refused: {}",
                reply["error"].as_str().unwrap_or("unknown error")
            ),
        });
    }
    let name = reply["name"].as_str().unwrap_or_default();
    let error = Command::new(&command[0])
        .args(&command[1..])
        .env("KILLHOOK_NAME", name)
        .exec();
    Err(failed(format!("cannot start `{}`: {error}", command[0])))
}

fn parse_roles(args: &[String]) -> Result<Vec<Role>, String> {
    let mut roles = Vec::new();
    let mut i = 0;
    while i < args.len() {
        if args[i] != "--role" {
            return Err(format!("unknown option {}", args[i]));
        }
        let role = args
            .get(i + 1)
            .and_then(|text| Role::parse(text))
            .ok_or("--role takes stop or reset")?;
        if !roles.contains(&role) {
            roles.push(role);
        }
        i += 2;
    }
    if roles.is_empty() {
        return Err("at least one --role stop|reset is required".to_string());
    }
    Ok(roles)
}

/// Manages the keys that sign orders and resets.
fn keys(args: &[String]) -> Result<u8, Failure> {
    let paths = Paths::resolve()?;
    paths.ensure()?;
    match args.first().map(String::as_str) {
        Some("init") => {
            let (identity, created) = sign::load_or_create_identity(&paths)?;
            println!(
                "{} {}",
                identity.kid,
                if created { "created" } else { "already exists" }
            );
        }
        // The Warden's public key, to register at a receiving system with
        // the check address (D-77). Holds no secret.
        Some("show") if args.get(1).map(String::as_str) == Some("--warden") => {
            println!("{}", killhookd::warden::public_record(&paths)?);
        }
        // The public record to enrol on another machine. Holds no secret.
        Some("show") => match sign::load_identity(&paths)? {
            Some(identity) => println!("{}", identity.public_record()),
            None => return Err(failed("no operator key yet: run `violetfish keys init`")),
        },
        Some("list") => {
            let own = sign::load_identity(&paths)?.map(|identity| identity.kid);
            let trusted = sign::list_trusted(&paths)?;
            if trusted.is_empty() {
                println!("no keys enrolled");
            }
            for key in trusted {
                let roles: Vec<&str> = key.roles.iter().map(|r| r.as_str()).collect();
                println!(
                    "{}  roles: {}  enrolled {}{}",
                    key.kid,
                    roles.join(","),
                    key.enrolled_at,
                    if own.as_deref() == Some(&key.kid) {
                        "  (this operator)"
                    } else {
                        ""
                    }
                );
            }
        }
        Some("enrol") => {
            let file = args
                .get(1)
                .filter(|a| !a.starts_with("--"))
                .ok_or_else(|| usage("`keys enrol` needs a key file"))?;
            let roles = parse_roles(&args[2..]).map_err(usage)?;
            let text = std::fs::read_to_string(file)
                .map_err(|e| failed(format!("key file {file}: {e}")))?;
            let record: Value =
                serde_json::from_str(&text).map_err(|e| failed(format!("key file {file}: {e}")))?;
            let kid = sign::enrol(&paths, &record, &roles)
                .map_err(|e| failed(format!("key file {file}: {e}")))?;
            println!("{kid} enrolled");
        }
        Some("revoke") => {
            let kid = args
                .get(1)
                .ok_or_else(|| usage("`keys revoke` needs a kid"))?;
            if !sign::revoke(&paths, kid)? {
                return Err(failed(format!("{kid} is not enrolled")));
            }
            println!("{kid} revoked");
        }
        _ => return Err(usage("`keys` needs init, show, list, enrol or revoke")),
    }
    Ok(0)
}

fn killhook(args: &[String]) -> Result<u8, Failure> {
    let Some(operation) = args.first() else {
        return Err(usage("an operation is required after `killhook`"));
    };
    let rest = &args[1..];
    match operation.as_str() {
        "run" => run(rest),
        "child" => child(rest),
        "status" => status(rest),
        "throttle" => throttle(rest),
        "hold" | "kill" => order(operation, rest),
        "halt" => halt(rest),
        "reset" => reset(rest),
        "repair" => repair(rest),
        "report" => report(rest),
        "calls" => calls(rest),
        "log" => log(rest),
        "check-service" => check_service(rest),
        other => Err(usage(format!("unknown operation `{other}`"))),
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let outcome = match args.first().map(String::as_str) {
        Some("--version") | Some("-V") => {
            println!(
                "violetfish {} (KillHook protocol {}) build {}",
                env!("CARGO_PKG_VERSION"),
                PROTOCOL_VERSION,
                killhookd::BUILD_ID
            );
            Ok(0)
        }
        Some("--help") | Some("-h") => {
            println!("{USAGE}");
            Ok(0)
        }
        Some("killhook") => {
            // For tests only (D-257). Not read before `__supervise`: there
            // the run's environment may come from the anchor (D-60), and the
            // supervisor reads the switch once it has it.
            killhookd::pause::read_at_start("violetfish");
            killhookd::pause::read_unlatch_at_start("violetfish");
            killhook(&args[1..])
        }
        Some("keys") => keys(&args[1..]),
        // Internal: run as the supervisor when no separate killhookd is installed.
        Some("__supervise") => {
            // The run's environment may come from the anchor (D-60), and the
            // arguments are read against it.
            killhookd::anchor::attach();
            match killhookd::supervisor::parse_args(&args[1..]) {
                Ok((paths, spec)) => {
                    Ok(killhookd::supervisor::supervise(paths, spec).clamp(0, 255) as u8)
                }
                Err(message) => Err(failed(message)),
            }
        }
        // Internal: the stop command of a run's systemd service (D-60).
        Some("__lost") => lost(&args[1..]),
        Some(other) => Err(usage(format!("unknown command `{other}`"))),
        None => Err(usage("a command is required")),
    };
    match outcome {
        Ok(code) => ExitCode::from(code),
        Err(failure) => {
            eprintln!("violetfish: {}", failure.message);
            ExitCode::from(failure.code)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    /// D-191, D-196: `--mcp` needs `--check` on the same route, and goes to
    /// the supervisor with `--mcp-drain`, which needs `--mcp`.
    #[test]
    fn mcp_needs_check_on_its_route_and_goes_to_the_supervisor() {
        let with = |more: &[&str]| {
            let mut list = vec![
                "--upstream",
                "tools=http://127.0.0.1:9999",
                "--key-env",
                "K@tools",
            ];
            list.extend_from_slice(more);
            list.extend_from_slice(&["--", "sh"]);
            parse_run(&args(&list))
        };
        let error = with(&["--mcp", "tools"]).unwrap_err();
        assert!(error.contains("--mcp tools needs --check tools"), "{error}");
        let error = with(&["--check", "tools=final", "--mcp-drain", "9"]).unwrap_err();
        assert!(error.contains("--mcp-drain needs --mcp"), "{error}");
        for bad in ["0", "-1", "soon"] {
            let error = with(&["--mcp", "tools", "--mcp-drain", bad]).unwrap_err();
            assert!(error.contains("--mcp-drain"), "{bad}: {error}");
        }
        let error = with(&["--mcp", "Tools"]).unwrap_err();
        assert!(error.contains("--mcp Tools"), "{error}");
        if cfg!(target_os = "linux") {
            let parsed = with(&[
                "--check",
                "tools=final",
                "--mcp",
                "tools",
                "--mcp-drain",
                "1000",
            ])
            .unwrap();
            let proxy = parsed.proxy_args.join(" ");
            assert!(proxy.contains("--mcp tools"), "{proxy}");
            assert!(proxy.contains("--mcp-drain 1000"), "{proxy}");
            let error =
                with(&["--check", "tools=final", "--mcp", "tools", "--mcp", "tools"]).unwrap_err();
            assert!(error.contains("--mcp tools: given twice"), "{error}");
        }
    }

    /// X4 (D-200, D-204): `--check <route>=leased` is accepted;
    /// `compensable` needs `--undo` on the same route, `--undo` needs a
    /// route checked as compensable, and both go to the supervisor.
    #[test]
    fn leased_is_accepted_and_compensable_needs_an_undo_on_its_route() {
        if !cfg!(target_os = "linux") {
            return;
        }
        let with = |more: &[&str]| {
            let mut list = vec![
                "--upstream",
                "recv=http://127.0.0.1:7171",
                "--key-env",
                "K@recv",
            ];
            list.extend_from_slice(more);
            list.extend_from_slice(&["--", "sh"]);
            parse_run(&args(&list))
        };
        let undo = "recv=POST /undo/{call_id}";
        let parsed = with(&["--check", "recv=leased"]).unwrap();
        assert!(
            parsed.proxy_args.join(" ").contains("--check recv=leased"),
            "{:?}",
            parsed.proxy_args
        );
        let error = with(&["--check", "recv=compensable"]).unwrap_err();
        assert!(
            error.contains("--check recv=compensable needs --undo recv="),
            "{error}"
        );
        let parsed = with(&["--check", "recv=compensable", "--undo", undo]).unwrap();
        let at = parsed
            .proxy_args
            .iter()
            .position(|arg| arg == "--undo")
            .expect("--undo goes to the supervisor");
        assert_eq!(parsed.proxy_args[at + 1], undo);
        assert!(parsed
            .proxy_args
            .join(" ")
            .contains("--check recv=compensable"));
        for checked in [&["--check", "recv=final"][..], &[][..]] {
            let mut more = checked.to_vec();
            more.extend_from_slice(&["--undo", undo]);
            let error = with(&more).unwrap_err();
            assert!(
                error.contains("--undo recv: route `recv` is not checked as compensable"),
                "{more:?}: {error}"
            );
        }
        let error = with(&[
            "--check",
            "recv=compensable",
            "--undo",
            "recv=GET /undo/{call_id}",
        ])
        .unwrap_err();
        assert!(error.contains("--undo"), "{error}");
        let error = with(&[
            "--check",
            "recv=compensable",
            "--undo",
            undo,
            "--undo",
            undo,
        ])
        .unwrap_err();
        assert!(error.contains("--undo recv: given twice"), "{error}");
    }

    #[test]
    fn order_args_need_valid_target_and_reason() {
        assert!(parse_order_args(&args(&["anl://alex/coder", "--reason", "stuck"])).is_ok());
        assert!(parse_order_args(&args(&["anl://alex", "--reason", "all of them"])).is_ok());
        assert!(parse_order_args(&args(&[])).is_err());
        assert!(parse_order_args(&args(&["coder", "--reason", "x"])).is_err());
        assert!(parse_order_args(&args(&["anl://alex/coder"])).is_err());
        assert!(parse_order_args(&args(&["anl://alex/coder", "--reason"])).is_err());
        assert!(parse_order_args(&args(&["anl://alex/coder", "--reason", "  "])).is_err());
    }

    #[test]
    fn run_args_parse() {
        let parsed = parse_run(&args(&[
            "--name", "coder", "--env", "A", "--env", "B", "--", "sh", "-c", "true",
        ]))
        .unwrap();
        assert_eq!(parsed.name.as_deref(), Some("coder"));
        assert_eq!(parsed.env_names, ["A", "B"]);
        assert_eq!(parsed.command, ["sh", "-c", "true"]);
        assert!(parse_run(&args(&["--name", "coder"])).is_err());
        assert!(parse_run(&args(&["--name", "--", "sh"])).is_err());
        assert!(parsed.proxy_args.is_empty(), "no proxy unless asked for");
        assert!(parse_run(&args(&["--budget", "5", "--", "sh"])).is_err());
        assert!(
            parse_run(&args(&["--budget", "5usd", "--", "sh"])).is_err(),
            "no prices"
        );
        assert!(parse_run(&args(&["--loop-limit", "1", "--", "sh"])).is_err());
        assert!(parse_run(&args(&["--backend", "x", "--", "sh"])).is_err());
        let metered = parse_run(&args(&["--budget", "40calls", "--", "sh"])).unwrap();
        assert_eq!(
            metered.proxy_args,
            ["--proxy", "--budget", "40calls", "--loop-limit", "3"]
        );
        let quiet = parse_run(&args(&["--proxy", "--loop-limit", "off", "--", "sh"])).unwrap();
        assert_eq!(quiet.proxy_args, ["--proxy"]);
        assert!(parse_run(&args(&["--bogus", "x", "--", "sh"])).is_err());
    }

    #[test]
    fn key_env_parses_and_turns_the_proxy_on() {
        let parsed = parse_run(&args(&["--key-env", "ANTHROPIC_API_KEY", "--", "sh"])).unwrap();
        assert_eq!(parsed.key_env, ["ANTHROPIC_API_KEY"]);
        assert_eq!(
            parsed.proxy_args,
            [
                "--proxy",
                "--loop-limit",
                "3",
                "--key-env",
                "ANTHROPIC_API_KEY"
            ]
        );
        for bad in ["", "1KEY", "A-KEY", "KILLHOOK_HELD_KEY_X", "A KEY"] {
            assert!(
                parse_run(&args(&["--key-env", bad, "--", "sh"])).is_err(),
                "{bad}"
            );
        }
        assert!(parse_run(&args(&[
            "--key-env",
            "K@anthropic",
            "--key-env",
            "K@openai",
            "--",
            "sh"
        ]))
        .is_err());
        assert!(parse_run(&args(&[
            "--key-env",
            "K@anthropic",
            "--observed",
            "--",
            "sh"
        ]))
        .is_err());
    }

    /// Every option `run` accepts is in the usage text, so that a reader of
    /// `vf killhook run`'s usage, a person or a program, learns what this
    /// build can do. Read from `parse_run`'s own source, so a new option
    /// cannot be left out. `--backend` is refused as not implemented, so it
    /// is not listed.
    #[test]
    fn every_option_run_accepts_is_in_the_usage_text() {
        let source = include_str!("main.rs");
        let start = source.find("fn parse_run(").unwrap();
        let body = &source[start..];
        let body = &body[..body.find("\n}\n").unwrap()];
        let mut options = Vec::new();
        for (at, _) in body.match_indices("\"--") {
            let rest = &body[at + 1..];
            let name = &rest[..rest.find('"').unwrap()];
            let after = rest[name.len() + 1..].trim_start();
            let before = body[..at].trim_end();
            let accepted =
                after.starts_with("=>") || after.starts_with('|') || before.ends_with("key ==");
            if accepted && name.len() > 2 && !options.contains(&name) {
                options.push(name);
            }
        }
        assert!(options.contains(&"--check"), "{options:?}");
        assert!(options.contains(&"--observed"), "{options:?}");
        let run =
            &USAGE[USAGE.find("killhook run").unwrap()..USAGE.find("killhook child").unwrap()];
        let missing: Vec<&&str> = options
            .iter()
            .filter(|o| !["--backend"].contains(o))
            .filter(|o| !run.contains(&format!("[{o}")) && !run.contains(&format!("{o} ")))
            .collect();
        assert!(missing.is_empty(), "not in the usage text: {missing:?}");
    }

    /// D-140, D-141: a key's places on an added route, and a key's routes.
    #[test]
    fn upstream_keys_and_key_routes_parse_and_go_to_the_supervisor() {
        let parsed = parse_run(&args(&[
            "--upstream",
            "gemini=https://g.example",
            "--upstream-key",
            "gemini=header:x-goog-api-key,query:key",
            "--key-env",
            "GEMINI_API_KEY@gemini",
            "--key-env",
            "ANTHROPIC_API_KEY",
            "--",
            "sh",
        ]))
        .unwrap();
        // The variable names, as the agent's environment has them.
        assert_eq!(parsed.key_env, ["GEMINI_API_KEY", "ANTHROPIC_API_KEY"]);
        assert_eq!(
            parsed.proxy_args,
            [
                "--proxy",
                "--loop-limit",
                "3",
                "--upstream",
                "gemini=https://g.example",
                "--upstream-key",
                "gemini=header:x-goog-api-key,query:key",
                "--key-env",
                "GEMINI_API_KEY@gemini",
                "--key-env",
                "ANTHROPIC_API_KEY"
            ]
        );
        // A key may name a built-in route.
        assert!(parse_run(&args(&["--key-env", "K@openai@anthropic", "--", "sh"])).is_ok());
        for bad in [
            // No such route.
            &["--upstream-key", "gemini=bearer", "--", "sh"][..],
            &["--key-env", "K@gemini", "--", "sh"],
            // The built-in routes keep their places.
            &["--upstream-key", "openai=header:x-api-key", "--", "sh"],
            &[
                "--upstream",
                "g=https://g.example",
                "--upstream-key",
                "g=bearer",
                "--upstream-key",
                "g=query:key",
                "--",
                "sh",
            ],
            &[
                "--key-env",
                "K@openai",
                "--key-env",
                "K@anthropic",
                "--",
                "sh",
            ],
            &["--key-env", "K@Bad", "--", "sh"],
        ] {
            assert!(parse_run(&args(bad)).is_err(), "{bad:?}");
        }
    }

    /// D-149: a key goes only to the routes named for it. Only
    /// ANTHROPIC_API_KEY and OPENAI_API_KEY may name none; any other key
    /// without a route is refused, with the form to use.
    #[test]
    fn a_key_without_a_route_is_refused_unless_it_is_a_providers_own() {
        for default in ["ANTHROPIC_API_KEY", "OPENAI_API_KEY"] {
            assert!(parse_run(&args(&["--key-env", default, "--", "sh"])).is_ok());
        }
        for name in ["MODEL_KEY", "RECEIVER_KEY", "GEMINI_API_KEY"] {
            let refused = parse_run(&args(&["--key-env", name, "--", "sh"])).unwrap_err();
            assert!(
                refused.contains(&format!("--key-env {name}@<route>")),
                "{name}: {refused}"
            );
        }
    }

    #[test]
    fn decoys_parse_and_turn_the_proxy_on_without_naming_the_file_to_the_supervisor() {
        let parsed = parse_run(&args(&[
            "--key-env",
            "K@anthropic",
            "--decoys",
            "/somewhere/list",
            "--",
            "sh",
        ]))
        .unwrap();
        assert_eq!(parsed.decoys, Some(PathBuf::from("/somewhere/list")));
        // The strings go to the supervisor in its environment; its command
        // line says only that the rule is on.
        assert_eq!(
            parsed.proxy_args,
            [
                "--proxy",
                "--loop-limit",
                "3",
                "--key-env",
                "K@anthropic",
                "--decoys"
            ]
        );
        assert!(parse_run(&args(&["--decoys", "--", "sh"])).is_err());
        assert!(parse_run(&args(&["--decoys", "a", "--decoys", "b", "--", "sh"])).is_err());
    }

    #[test]
    fn port_options_parse() {
        let parsed = parse_run(&args(&[
            "--allow-port",
            "5432",
            "--allow-port",
            "8080",
            "--",
            "sh",
        ]))
        .unwrap();
        assert_eq!(parsed.allow_ports, [5432, 8080]);
        assert!(!parsed.allow_all_ports);
        let all = parse_run(&args(&["--allow-all-ports", "--", "sh"])).unwrap();
        assert!(all.allow_all_ports);
        for bad in ["0", "65536", "-1", "http", ""] {
            assert!(
                parse_run(&args(&["--allow-port", bad, "--", "sh"])).is_err(),
                "{bad}"
            );
        }
        assert!(parse_run(&args(&[
            "--allow-all-ports",
            "--allow-port",
            "22",
            "--",
            "sh"
        ]))
        .is_err());
    }

    /// D-221, D-223: `--allow-bind` takes ports 1 to 65535, repeatable,
    /// and is refused for the port of a route on a loopback address.
    #[test]
    fn allow_bind_parses_and_is_refused_for_a_loopback_routes_port() {
        let parsed = parse_run(&args(&[
            "--allow-bind",
            "8000",
            "--allow-bind",
            "5173",
            "--",
            "sh",
        ]))
        .unwrap();
        assert_eq!(parsed.allow_binds, [8000, 5173]);
        assert!(parse_run(&args(&["--", "sh"]))
            .unwrap()
            .allow_binds
            .is_empty());
        for bad in ["0", "65536", "-1", "http", "8000-8010", ""] {
            assert!(
                parse_run(&args(&["--allow-bind", bad, "--", "sh"])).is_err(),
                "{bad}"
            );
        }
        // Not a guard against itself: --allow-all-ports leaves it alone.
        assert!(parse_run(&args(&[
            "--allow-all-ports",
            "--allow-bind",
            "8000",
            "--",
            "sh"
        ]))
        .is_ok());
        for host in ["127.0.0.1", "127.9.9.9", "localhost", "LOCALHOST", "[::1]"] {
            let route = format!("local=http://{host}:7071");
            let refused = parse_run(&args(&[
                "--upstream",
                &route,
                "--allow-bind",
                "7071",
                "--",
                "sh",
            ]));
            assert_eq!(
                refused,
                Err("--allow-bind 7071: that is the port of route `local` (D-223)".to_string()),
                "{host}"
            );
        }
        // Another port of the route's host, and the same port elsewhere.
        for route in ["local=http://127.0.0.1:7072", "far=http://192.0.2.7:7071"] {
            assert!(
                parse_run(&args(&[
                    "--upstream",
                    route,
                    "--allow-bind",
                    "7071",
                    "--",
                    "sh"
                ]))
                .is_ok(),
                "{route}"
            );
        }
    }

    #[test]
    fn loopback_hosts_of_urls() {
        for (url, expected) in [
            ("http://127.0.0.1:8080", Some(true)),
            ("http://127.1.2.3:8080/v1", Some(true)),
            ("http://localhost:11434", Some(true)),
            ("http://[::1]:9931", Some(true)),
            ("https://user@127.0.0.1:8443/", Some(true)),
            ("https://api.example.com", Some(false)),
            ("http://192.0.2.7:8080", Some(false)),
            ("http://[2001:db8::1]:80", Some(false)),
            ("not a url", None),
        ] {
            assert_eq!(url_is_loopback(url), expected, "{url}");
        }
    }

    #[test]
    fn an_ipv4_mapped_loopback_host_is_loopback() {
        assert_eq!(
            url_is_loopback("http://[::ffff:127.0.0.1]:7071"),
            Some(true)
        );
        assert_eq!(
            url_is_loopback("http://[::ffff:192.0.2.7]:7071"),
            Some(false)
        );
    }

    /// D-222: a port is in the range when it lies between the two bounds,
    /// both included; port 0 is always the system's choice from it.
    #[test]
    fn ports_in_the_ephemeral_range() {
        let range = (32768, 60999);
        for (port, inside) in [
            (0, true),
            (32767, false),
            (32768, true),
            (41201, true),
            (60999, true),
            (61000, false),
            (8000, false),
        ] {
            assert_eq!(in_range(port, range), inside, "{port}");
        }
    }

    #[test]
    fn environment_starts_empty() {
        let caller: BTreeMap<String, String> = [
            ("PATH", "/bin"),
            ("HOME", "/home/a"),
            ("PROD_TOKEN", "secret"),
            ("STAGING_TOKEN", "ok"),
        ]
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
        let env = build_env(
            &caller,
            &args(&["STAGING_TOKEN"]),
            &[("EXTRA".to_string(), "1".to_string())],
        )
        .unwrap();
        let keys: Vec<&str> = env.keys().map(String::as_str).collect();
        assert_eq!(keys, ["EXTRA", "HOME", "PATH", "STAGING_TOKEN"]);
        assert!(!env.contains_key("PROD_TOKEN"));
        assert!(build_env(&caller, &args(&["MISSING"]), &[]).is_err());
    }

    #[test]
    fn env_file_lines() {
        let vars = parse_env_file("# comment\n\nA=1\nB=x=y\n").unwrap();
        assert_eq!(
            vars,
            [
                ("A".to_string(), "1".to_string()),
                ("B".to_string(), "x=y".to_string())
            ]
        );
        assert!(parse_env_file("novalue").is_err());
        assert!(parse_env_file("=x").is_err());
    }

    /// The names VioletFish sets itself, on the supervisor or the agent.
    const SET_BY_VIOLETFISH: [&str; 10] = [
        "KILLHOOK_RUN_ID",
        "KILLHOOK_NAME",
        "KILLHOOK_SOCK",
        "KILLHOOK_ANCHOR_FD",
        "KILLHOOK_ANCHOR_SOCKET",
        "KILLHOOK_REGISTER",
        "KILLHOOK_PROXY_URL",
        "KILLHOOK_PROXY_LOCAL",
        "KILLHOOK_HELD_KEY_MODEL_KEY",
        "KILLHOOK_HELD_DECOYS",
    ];

    #[test]
    fn env_refuses_the_names_violetfish_sets_itself() {
        for name in SET_BY_VIOLETFISH {
            let error = parse_run(&args(&["--env", name, "--", "sh"])).unwrap_err();
            assert!(error.contains(name), "{error}");
        }
        // Settings VioletFish only reads may still be passed on.
        for name in [
            "KILLHOOK_STATE_DIR",
            "KILLHOOK_TEST_START_DELAY_MS",
            "KILLHOOK_TRACKING",
        ] {
            assert!(
                parse_run(&args(&["--env", name, "--", "sh"])).is_ok(),
                "{name}"
            );
        }
    }

    #[test]
    fn env_file_refuses_the_names_violetfish_sets_itself() {
        for name in SET_BY_VIOLETFISH {
            let error = parse_env_file(&format!("A=1\n{name}=x\n")).unwrap_err();
            assert!(error.contains("line 2") && error.contains(name), "{error}");
        }
        assert!(parse_env_file("KILLHOOK_STATE_DIR=/s\nKILLHOOK_TRACKING=observed\n").is_ok());
    }

    #[test]
    fn built_order_has_required_members() {
        let order = build_order(
            "o-1",
            "anl://alex/coder",
            "kill",
            "why",
            1_796_148_000_000,
            "k-0011223344556677",
            42,
        );
        assert_eq!(order["issued_by"]["id"], "k-0011223344556677");
        assert_eq!(order["epoch"], 42);
        for key in [
            "type",
            "v",
            "id",
            "target",
            "level",
            "reason",
            "issued_by",
            "issued_at",
            "expires_at",
            "epoch",
            "require",
        ] {
            assert!(order.get(key).is_some(), "missing {key}");
        }
        assert_eq!(order["expires_at"], "2026-12-01T18:05:00.000Z");
    }
}
