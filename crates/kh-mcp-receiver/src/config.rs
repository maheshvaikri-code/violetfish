//! Command-line options: `kh-receiver`'s, read by its own parser, and two
//! of this server's own.

pub const USAGE: &str = "\
Usage:
  kh-mcp-receiver --listen 127.0.0.1:<port> --decoy-dir <dir> --warden-key <file>
                  --check-address http://127.0.0.1:<port>[/<path>] --credential-env <NAME>
                  [--plain-credential-env <NAME>] [--address-file <file>]
                  [--also-listen <IP>:<port>]... [--event-log <file>]
                  [--respond-as json|sse] [--input-required]
                  [--go-validity <ms>] [--tries <n>] [--wait-limit <ms>]
                  [--commit-delay <ms>] [--answer-timeout <ms>] [--recheck <ms>]
No port may be 0 or in the system's ephemeral port range.";

/// How a `tools/call` is answered (D-198).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Respond {
    /// One JSON object.
    Json,
    /// An SSE stream: a progress notification, then the result.
    Sse,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Options {
    /// The options `kh-receiver` takes, read by its own parser, so that
    /// they mean the same here (D-240: `--plain-credential-env`,
    /// `--also-listen`, `--commit-delay`, `--event-log`).
    pub base: kh_receiver::config::Options,
    /// `--respond-as`: JSON by default.
    pub respond: Respond,
    /// `--input-required`: answer a `tools/call` that carries no
    /// `inputResponses` with `input_required` (D-197).
    pub input_required: bool,
}

/// The options of `kh-receiver` this server passes to its parser: an
/// allow-list. `kh-receiver`'s options for leased and compensable calls and
/// their undo (`--warden-credential-env`, `--lease-term`, `--lease-renew`,
/// `--lease-duration`) are not among them: this server does not carry out
/// those calls, so it refuses the options rather than take them in silence.
const PASSED: &[&str] = &[
    "--listen",
    "--address-file",
    "--decoy-dir",
    "--warden-key",
    "--check-address",
    "--credential-env",
    "--plain-credential-env",
    "--also-listen",
    "--event-log",
    "--go-validity",
    "--tries",
    "--wait-limit",
    "--commit-delay",
    "--answer-timeout",
    "--recheck",
];

/// Parses the arguments after the program name. An error is a usage error.
/// This server's own options are taken out; every other option of
/// `kh-receiver`'s that it passes (`PASSED`), with the value that follows
/// it, goes to `kh-receiver`'s parser, as every option of `kh-receiver`
/// takes one value. Another option of `kh-receiver`'s is refused by name.
pub fn parse(args: &[String]) -> Result<Options, String> {
    let mut respond = None;
    let mut input_required = false;
    let mut rest = Vec::new();
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--respond-as" => {
                let value = args.next().ok_or("--respond-as needs a value")?;
                let form = match value.as_str() {
                    "json" => Respond::Json,
                    "sse" => Respond::Sse,
                    other => return Err(format!("--respond-as takes json or sse, got {other:?}")),
                };
                if respond.replace(form).is_some() {
                    return Err("--respond-as is given more than once".into());
                }
            }
            "--input-required" => {
                if input_required {
                    return Err("--input-required is given more than once".into());
                }
                input_required = true;
            }
            option if kh_receiver::config::is_option(option) && !PASSED.contains(&option) => {
                return Err(format!(
                    "{option} is an option of kh-receiver that kh-mcp-receiver does not take: \
                     it carries out no leased or compensable call and no undo"
                ));
            }
            _ => {
                rest.push(arg.clone());
                if arg.starts_with("--") {
                    if let Some(value) = args.next() {
                        rest.push(value.clone());
                    }
                }
            }
        }
    }
    Ok(Options {
        base: kh_receiver::config::parse(&rest)?,
        respond: respond.unwrap_or(Respond::Json),
        input_required,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(extra: &[&str]) -> Vec<String> {
        let mut all = vec![
            "--listen",
            "127.0.0.1:20001",
            "--decoy-dir",
            "/tmp/d",
            "--warden-key",
            "/tmp/k.json",
            "--check-address",
            "http://127.0.0.1:7070/check",
            "--credential-env",
            "KHM_CRED",
        ];
        all.extend_from_slice(extra);
        all.into_iter().map(String::from).collect()
    }

    #[test]
    fn kh_receivers_options_are_read_by_its_parser() {
        let options = parse(&args(&[
            "--commit-delay",
            "0",
            "--plain-credential-env",
            "KHM_PLAIN",
            "--also-listen",
            "10.0.0.5:20002",
            "--event-log",
            "/tmp/e.jsonl",
        ]))
        .unwrap();
        assert_eq!(options.base.times.commit_delay_ms, 0);
        assert_eq!(
            options.base.plain_credential_env.as_deref(),
            Some("KHM_PLAIN")
        );
        assert_eq!(options.base.also_listen.len(), 1);
        assert_eq!(options.base.credential_env, "KHM_CRED");
        // The defaults are kh-receiver's: the commit delay 3000 ms (D-240).
        assert_eq!(parse(&args(&[])).unwrap().base.times.commit_delay_ms, 3000);
        assert!(parse(&args(&["--also-listen", "0.0.0.0:20003"])).is_err());
        assert!(parse(&args(&["--bogus", "1"])).is_err());
    }

    #[test]
    fn kh_receivers_lease_and_undo_options_are_refused_by_name() {
        for option in [
            "--warden-credential-env",
            "--lease-term",
            "--lease-renew",
            "--lease-duration",
        ] {
            let error = parse(&args(&[option, "1000"])).unwrap_err();
            assert!(error.contains(option), "{option}: {error}");
        }
        // Every option passed is one kh-receiver takes.
        assert!(PASSED.iter().all(|o| kh_receiver::config::is_option(o)));
    }

    #[test]
    fn the_answer_form_is_json_by_default_or_sse() {
        assert_eq!(parse(&args(&[])).unwrap().respond, Respond::Json);
        assert_eq!(
            parse(&args(&["--respond-as", "sse"])).unwrap().respond,
            Respond::Sse
        );
        assert_eq!(
            parse(&args(&["--respond-as", "json"])).unwrap().respond,
            Respond::Json
        );
        for bad in [vec!["--respond-as", "xml"], vec!["--respond-as"]] {
            assert!(parse(&args(&bad)).is_err(), "{bad:?}");
        }
        assert!(parse(&args(&["--respond-as", "sse", "--respond-as", "sse"])).is_err());
    }

    #[test]
    fn input_required_is_a_flag_off_by_default() {
        assert!(!parse(&args(&[])).unwrap().input_required);
        let options = parse(&args(&["--input-required", "--tries", "2"])).unwrap();
        assert!(options.input_required);
        assert_eq!(options.base.times.tries, 2);
        // A value of another option is never taken for the flag.
        let options = parse(&args(&["--event-log", "--input-required"])).unwrap();
        assert!(!options.input_required);
    }
}
