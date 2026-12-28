//! Command-line options. The registration (draft Section 8.7) is given at
//! start: the Warden's public key, the check address, and the name of the
//! environment variable that holds the one credential accepted, so that
//! the credential is never on the command line. Every time is an option
//! with the draft's default (D-112).

use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::PathBuf;

pub const USAGE: &str = "\
Usage:
  kh-receiver --listen 127.0.0.1:<port> --decoy-dir <dir> --warden-key <file>
              --check-address http://127.0.0.1:<port>[/<path>] --credential-env <NAME>
              [--plain-credential-env <NAME>] [--warden-credential-env <NAME>]
              [--address-file <file>] [--also-listen <IP>:<port>]... [--event-log <file>]
              [--go-validity <ms>] [--tries <n>] [--wait-limit <ms>]
              [--commit-delay <ms>] [--answer-timeout <ms>] [--recheck <ms>]
              [--lease-term <ms>] [--lease-renew <ms>] [--lease-duration <ms>]";

/// The times of the commit check, in milliseconds, and the number of tries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Times {
    /// How long a go stays valid: act only within this time of it, and
    /// refuse a verdict issued longer ago (draft Section 8.5; D-74).
    pub go_validity_ms: u64,
    /// Tries for a check that gets no answer, then abort, reason 24.
    pub tries: u32,
    /// From the first check for a call; then abort, reason 21.
    pub wait_limit_ms: u64,
    /// How long a `pending` call's line is held after the go at step 1
    /// (D-83). The owner's choice, not the draft's. 0 means none.
    pub commit_delay_ms: u64,
    /// How long to wait for an answer before a try counts as unanswered.
    pub answer_timeout_ms: u64,
    /// How long to wait after a wait before asking again.
    pub recheck_ms: u64,
}

impl Default for Times {
    fn default() -> Times {
        Times {
            go_validity_ms: 500,
            tries: 3,
            wait_limit_ms: 300_000,
            commit_delay_ms: 3_000,
            answer_timeout_ms: 1_000,
            recheck_ms: 250,
        }
    }
}

/// The times of a `leased` call, in milliseconds (D-202). The renewal
/// interval is shorter than the term.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LeaseTimes {
    /// How long a go keeps the effect: the watchdog's default interval.
    pub term_ms: u64,
    /// How often the receiver checks again to renew the lease.
    pub renew_ms: u64,
    /// The longest a lease lasts in all, from the go at step 1.
    pub duration_ms: u64,
}

impl Default for LeaseTimes {
    fn default() -> LeaseTimes {
        LeaseTimes {
            term_ms: 30_000,
            renew_ms: 10_000,
            duration_ms: 60_000,
        }
    }
}

/// Where checks and outcomes are sent (D-72): a loopback address and the
/// path of the request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckAddress {
    pub addr: SocketAddr,
    pub path: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Options {
    /// The loopback address, always listened on. Its port, like every
    /// `also_listen` port, must be below the ephemeral range, and not 0:
    /// refused at start, not here, since the range is read then (D-222).
    pub listen: SocketAddr,
    /// More addresses to listen on, each named, such as Docker's bridge
    /// address, so that a container can reach the receiver (D-156).
    pub also_listen: Vec<SocketAddr>,
    /// Where to write the event log, one JSON line per event (D-158).
    pub event_log: Option<PathBuf>,
    pub address_file: Option<PathBuf>,
    pub decoy_dir: PathBuf,
    pub warden_key_file: PathBuf,
    pub check_address: CheckAddress,
    pub credential_env: String,
    /// The variable holding a second, plain credential, accepted without a
    /// call token and never checked (D-150). None without the option.
    pub plain_credential_env: Option<String>,
    /// The variable holding the Warden's own credential, the only one
    /// accepted for an undo (D-209). None without the option: no undo.
    pub warden_credential_env: Option<String>,
    pub times: Times,
    pub lease: LeaseTimes,
}

/// Whether `option` is one of `kh-receiver`'s options, each of which takes
/// one value.
pub fn is_option(option: &str) -> bool {
    KNOWN.contains(&option)
}

/// Every option, each taking one value.
const KNOWN: &[&str] = &[
    "--listen",
    "--address-file",
    "--decoy-dir",
    "--warden-key",
    "--check-address",
    "--credential-env",
    "--plain-credential-env",
    "--warden-credential-env",
    "--also-listen",
    "--event-log",
    "--go-validity",
    "--tries",
    "--wait-limit",
    "--commit-delay",
    "--answer-timeout",
    "--recheck",
    "--lease-term",
    "--lease-renew",
    "--lease-duration",
];

/// Parses the arguments after the program name. An error is a usage error.
pub fn parse(args: &[String]) -> Result<Options, String> {
    let mut given: HashMap<&str, &str> = HashMap::new();
    let mut also_listen = Vec::new();
    let mut rest = args.iter();
    while let Some(option) = rest.next() {
        let Some(&known) = KNOWN.iter().find(|k| **k == option.as_str()) else {
            return Err(format!("unknown argument: {option}"));
        };
        let value = rest
            .next()
            .ok_or_else(|| format!("{known} needs a value"))?;
        // The one option that may be given more than once (D-156).
        if known == "--also-listen" {
            let addr: SocketAddr = value
                .parse()
                .map_err(|_| format!("--also-listen takes <IP>:<port>, got {value:?}"))?;
            if addr.ip().is_unspecified() {
                return Err(format!(
                    "--also-listen {value}: name the address, such as the bridge's; \
                     an unspecified address would listen on every one"
                ));
            }
            also_listen.push(addr);
            continue;
        }
        if given.insert(known, value.as_str()).is_some() {
            return Err(format!("{known} is given more than once"));
        }
    }
    let required = |option: &str| {
        given
            .get(option)
            .copied()
            .ok_or_else(|| format!("{option} is required"))
    };
    let listen: SocketAddr = required("--listen")?
        .parse()
        .map_err(|_| "--listen takes <loopback IP>:<port>".to_string())?;
    if !listen.ip().is_loopback() {
        return Err("--listen must be a loopback address".into());
    }
    let defaults = Times::default();
    let time = |option: &str, default: u64, zero_allowed: bool| -> Result<u64, String> {
        let Some(text) = given.get(option) else {
            return Ok(default);
        };
        let value: u64 = text
            .parse()
            .map_err(|_| format!("{option} takes a whole number, got {text:?}"))?;
        if value == 0 && !zero_allowed {
            return Err(format!("{option} must be at least 1"));
        }
        Ok(value)
    };
    let tries = time("--tries", u64::from(defaults.tries), false)?;
    let times = Times {
        go_validity_ms: time("--go-validity", defaults.go_validity_ms, false)?,
        tries: u32::try_from(tries).map_err(|_| "--tries is too large".to_string())?,
        wait_limit_ms: time("--wait-limit", defaults.wait_limit_ms, false)?,
        commit_delay_ms: time("--commit-delay", defaults.commit_delay_ms, true)?,
        answer_timeout_ms: time("--answer-timeout", defaults.answer_timeout_ms, false)?,
        recheck_ms: time("--recheck", defaults.recheck_ms, false)?,
    };
    let lease_defaults = LeaseTimes::default();
    let lease = LeaseTimes {
        term_ms: time("--lease-term", lease_defaults.term_ms, false)?,
        renew_ms: time("--lease-renew", lease_defaults.renew_ms, false)?,
        duration_ms: time("--lease-duration", lease_defaults.duration_ms, false)?,
    };
    if lease.renew_ms >= lease.term_ms {
        return Err(format!(
            "--lease-renew ({} ms) must be shorter than --lease-term ({} ms)",
            lease.renew_ms, lease.term_ms
        ));
    }
    let credential_env = required("--credential-env")?;
    if credential_env.is_empty() || credential_env.contains('=') {
        return Err("--credential-env takes the name of an environment variable".into());
    }
    let plain_credential_env = match given.get("--plain-credential-env") {
        None => None,
        Some(name) if name.is_empty() || name.contains('=') => {
            return Err("--plain-credential-env takes the name of an environment variable".into())
        }
        Some(name) if *name == credential_env => {
            return Err(
                "--plain-credential-env must name another variable than --credential-env".into(),
            )
        }
        Some(name) => Some(name.to_string()),
    };
    let warden_credential_env = match given.get("--warden-credential-env") {
        None => None,
        Some(name) if name.is_empty() || name.contains('=') => {
            return Err("--warden-credential-env takes the name of an environment variable".into())
        }
        Some(name) if *name == credential_env || plain_credential_env.as_deref() == Some(*name) => {
            return Err("--warden-credential-env must name a variable of its own, \
                 not that of --credential-env or --plain-credential-env"
                .into())
        }
        Some(name) => Some(name.to_string()),
    };
    let event_log = match given.get("--event-log") {
        None => None,
        Some(&"") => return Err("--event-log takes a file".into()),
        Some(path) => Some(PathBuf::from(path)),
    };
    Ok(Options {
        listen,
        also_listen,
        event_log,
        address_file: given.get("--address-file").map(PathBuf::from),
        decoy_dir: PathBuf::from(required("--decoy-dir")?),
        warden_key_file: PathBuf::from(required("--warden-key")?),
        check_address: parse_check_address(required("--check-address")?)?,
        credential_env: credential_env.to_string(),
        plain_credential_env,
        warden_credential_env,
        times,
        lease,
    })
}

/// Parses `http://<loopback IP>:<port>[/<path>]`. The path defaults to `/`.
pub fn parse_check_address(text: &str) -> Result<CheckAddress, String> {
    let usage =
        || format!("--check-address takes http://<loopback IP>:<port>[/<path>], got {text:?}");
    let rest = text.strip_prefix("http://").ok_or_else(usage)?;
    let (authority, path) = match rest.find(['/', '?']) {
        Some(at) if rest[at..].starts_with('/') => (&rest[..at], &rest[at..]),
        Some(_) => return Err(usage()),
        None => (rest, "/"),
    };
    let addr: SocketAddr = authority.parse().map_err(|_| usage())?;
    if !addr.ip().is_loopback() {
        return Err("--check-address must be a loopback address".into());
    }
    Ok(CheckAddress {
        addr,
        path: path.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(extra: &[&str]) -> Vec<String> {
        let mut all = vec![
            "--listen",
            "127.0.0.1:0",
            "--decoy-dir",
            "/tmp/d",
            "--warden-key",
            "/tmp/k.json",
            "--check-address",
            "http://127.0.0.1:7070/check",
            "--credential-env",
            "KHR_CRED",
        ];
        all.extend_from_slice(extra);
        all.into_iter().map(String::from).collect()
    }

    #[test]
    fn defaults_are_the_drafts_and_the_commit_delay_the_owners() {
        let times = Times::default();
        assert_eq!(times.go_validity_ms, 500, "Section 8.5: about 500 ms");
        assert_eq!(times.tries, 3, "Section 8.5: three tries");
        assert_eq!(times.wait_limit_ms, 300_000, "Section 8.5: 5 minutes");
        assert_eq!(times.commit_delay_ms, 3_000, "D-83: the owner's 3 s");
        assert_eq!(times.answer_timeout_ms, 1_000, "D-112, proposed");
        assert_eq!(times.recheck_ms, 250, "D-112, proposed");
        assert_eq!(parse(&args(&[])).unwrap().times, times);
    }

    #[test]
    fn required_options_are_read() {
        let options = parse(&args(&["--address-file", "/tmp/a"])).unwrap();
        assert_eq!(options.listen, "127.0.0.1:0".parse().unwrap());
        assert_eq!(options.decoy_dir, PathBuf::from("/tmp/d"));
        assert_eq!(options.warden_key_file, PathBuf::from("/tmp/k.json"));
        assert_eq!(options.credential_env, "KHR_CRED");
        assert_eq!(options.address_file, Some(PathBuf::from("/tmp/a")));
        assert_eq!(
            options.check_address,
            CheckAddress {
                addr: "127.0.0.1:7070".parse().unwrap(),
                path: "/check".into()
            }
        );
        for missing in [
            "--listen",
            "--decoy-dir",
            "--warden-key",
            "--check-address",
            "--credential-env",
        ] {
            let mut without = args(&[]);
            let at = without.iter().position(|a| a == missing).unwrap();
            without.drain(at..at + 2);
            assert!(parse(&without).unwrap_err().contains(missing));
        }
    }

    #[test]
    fn each_time_option_is_read() {
        let options = parse(&args(&[
            "--go-validity",
            "11",
            "--tries",
            "5",
            "--wait-limit",
            "13",
            "--commit-delay",
            "0",
            "--answer-timeout",
            "17",
            "--recheck",
            "19",
        ]))
        .unwrap();
        assert_eq!(
            options.times,
            Times {
                go_validity_ms: 11,
                tries: 5,
                wait_limit_ms: 13,
                commit_delay_ms: 0,
                answer_timeout_ms: 17,
                recheck_ms: 19
            }
        );
    }

    #[test]
    fn zero_is_allowed_only_for_the_commit_delay() {
        for option in [
            "--go-validity",
            "--tries",
            "--wait-limit",
            "--answer-timeout",
            "--recheck",
        ] {
            let error = parse(&args(&[option, "0"])).unwrap_err();
            assert!(error.contains(option), "{option}: {error}");
            assert!(parse(&args(&[option, "1"])).is_ok());
            assert!(parse(&args(&[option, "-1"])).is_err());
            assert!(parse(&args(&[option, "x"])).is_err());
        }
        assert!(parse(&args(&["--commit-delay", "0"])).is_ok());
    }

    #[test]
    fn unknown_repeated_and_valueless_options_are_refused() {
        assert!(parse(&args(&["--bogus", "1"])).is_err());
        assert!(parse(&args(&["--tries", "2", "--tries", "3"])).is_err());
        assert!(parse(&args(&["--tries"])).is_err());
        assert!(parse(&args(&["stray"])).is_err());
    }

    #[test]
    fn listen_and_check_address_must_be_loopback() {
        let mut public = args(&[]);
        public[1] = "0.0.0.0:0".into();
        assert!(parse(&public).unwrap_err().contains("loopback"));
        let mut named = args(&[]);
        named[1] = "localhost:0".into();
        assert!(parse(&named).is_err());
        assert!(parse(&args(&[])).is_ok());
        let mut v6 = args(&[]);
        v6[1] = "[::1]:0".into();
        assert!(parse(&v6).is_ok());

        assert_eq!(
            parse_check_address("http://127.0.0.1:9").unwrap(),
            CheckAddress {
                addr: "127.0.0.1:9".parse().unwrap(),
                path: "/".into()
            }
        );
        assert_eq!(
            parse_check_address("http://[::1]:9/a/b?c=d").unwrap().path,
            "/a/b?c=d"
        );
        for bad in [
            "https://127.0.0.1:9/",
            "http://10.0.0.1:9/",
            "http://localhost:9/",
            "http://127.0.0.1/",
            "127.0.0.1:9",
            "http://127.0.0.1:9path",
        ] {
            assert!(parse_check_address(bad).is_err(), "{bad} accepted");
        }
    }

    #[test]
    fn a_plain_credential_variable_is_optional() {
        assert_eq!(parse(&args(&[])).unwrap().plain_credential_env, None);
        let options = parse(&args(&["--plain-credential-env", "KHR_PLAIN"])).unwrap();
        assert_eq!(options.plain_credential_env.as_deref(), Some("KHR_PLAIN"));
        for bad in ["", "A=B", "KHR_CRED"] {
            assert!(
                parse(&args(&["--plain-credential-env", bad])).is_err(),
                "{bad:?} accepted"
            );
        }
        assert!(parse(&args(&[
            "--plain-credential-env",
            "A",
            "--plain-credential-env",
            "B"
        ]))
        .is_err());
    }

    /// D-156: more addresses to listen on, named, beside the loopback one.
    #[test]
    fn also_listen_takes_named_addresses_and_may_be_repeated() {
        let options = parse(&args(&[
            "--also-listen",
            "172.17.0.1:7171",
            "--also-listen",
            "10.0.0.5:0",
        ]))
        .unwrap();
        assert_eq!(
            options.also_listen,
            vec![
                "172.17.0.1:7171".parse::<SocketAddr>().unwrap(),
                "10.0.0.5:0".parse().unwrap()
            ]
        );
        // By default, loopback only.
        assert!(parse(&args(&[])).unwrap().also_listen.is_empty());
        for bad in ["0.0.0.0:7171", "[::]:7171", "172.17.0.1", "bridge:7171", ""] {
            assert!(parse(&args(&["--also-listen", bad])).is_err(), "{bad}");
        }
        // --listen itself stays loopback only.
        let mut public = args(&[]);
        let at = public.iter().position(|a| a == "127.0.0.1:0").unwrap();
        public[at] = "172.17.0.1:7171".into();
        assert!(parse(&public).is_err());
    }

    /// D-202: the lease times and their defaults.
    #[test]
    fn the_lease_times_default_to_30_10_and_60_seconds() {
        let lease = LeaseTimes::default();
        assert_eq!(lease.term_ms, 30_000, "the watchdog's default interval");
        assert_eq!(lease.renew_ms, 10_000, "a third of the term");
        assert_eq!(lease.duration_ms, 60_000, "the longest a lease lasts");
        assert_eq!(parse(&args(&[])).unwrap().lease, lease);
        let options = parse(&args(&[
            "--lease-term",
            "2000",
            "--lease-renew",
            "500",
            "--lease-duration",
            "9000",
        ]))
        .unwrap();
        assert_eq!(
            options.lease,
            LeaseTimes {
                term_ms: 2000,
                renew_ms: 500,
                duration_ms: 9000
            }
        );
        for bad in [
            &["--lease-term", "0"][..],
            &["--lease-renew", "0"],
            &["--lease-duration", "0"],
            &["--lease-renew", "30000"],
            &["--lease-term", "500", "--lease-renew", "600"],
        ] {
            assert!(parse(&args(bad)).is_err(), "{bad:?}");
        }
    }

    /// D-209: the Warden's credential variable, optional and its own.
    #[test]
    fn a_warden_credential_variable_is_optional_and_its_own() {
        assert_eq!(parse(&args(&[])).unwrap().warden_credential_env, None);
        let options = parse(&args(&["--warden-credential-env", "KHR_WARDEN"])).unwrap();
        assert_eq!(options.warden_credential_env.as_deref(), Some("KHR_WARDEN"));
        for bad in ["", "A=B", "KHR_CRED"] {
            assert!(
                parse(&args(&["--warden-credential-env", bad])).is_err(),
                "{bad:?}"
            );
        }
        assert!(parse(&args(&[
            "--plain-credential-env",
            "KHR_PLAIN",
            "--warden-credential-env",
            "KHR_PLAIN"
        ]))
        .is_err());
    }

    /// D-158: an optional event log.
    #[test]
    fn the_event_log_is_an_optional_file() {
        assert_eq!(parse(&args(&[])).unwrap().event_log, None);
        let options = parse(&args(&["--event-log", "/tmp/events.jsonl"])).unwrap();
        assert_eq!(options.event_log, Some(PathBuf::from("/tmp/events.jsonl")));
        assert!(parse(&args(&["--event-log", ""])).is_err());
    }
}
