//! killhookd: the KillHook supervisor.
//!
//! In milestone M1 one `killhookd supervise` process owns one run. It is
//! started by `violetfish killhook run`, not by hand.

use killhookd::supervisor::{parse_args, supervise};
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("--version") | Some("-V") => {
            println!(
                "killhookd {} (KillHook protocol {}) build {}",
                env!("CARGO_PKG_VERSION"),
                killhook_proto::PROTOCOL_VERSION,
                killhookd::BUILD_ID
            );
            ExitCode::SUCCESS
        }
        Some("supervise") => {
            // The run's environment may come from the anchor (D-60), and the
            // arguments are read against it.
            killhookd::anchor::attach();
            match parse_args(&args[1..]) {
                Ok((paths, spec)) => ExitCode::from(supervise(paths, spec).clamp(0, 255) as u8),
                Err(message) => {
                    eprintln!("killhookd: {message}");
                    ExitCode::from(2)
                }
            }
        }
        _ => {
            eprintln!("killhookd: start runs with `violetfish killhook run -- <command>`.");
            ExitCode::from(2)
        }
    }
}
