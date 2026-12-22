//! `kh-receiver`: see `README.md` beside this crate's `Cargo.toml`.
//!
//! Exit status: 2 for a usage error, 1 when it cannot start (no decoy
//! directory, no credential, a bad key, an address in the ephemeral port
//! range or on port 0 (D-222), an address it cannot bind) or stops with an
//! error. It otherwise runs until it is stopped.

use std::process::ExitCode;

use kh_receiver::config::{self, USAGE};
use kh_receiver::receiver::Receiver;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.len() == 1 && (args[0] == "--help" || args[0] == "-h") {
        println!("{USAGE}");
        return ExitCode::SUCCESS;
    }
    let options = match config::parse(&args) {
        Ok(options) => options,
        Err(error) => {
            eprintln!("kh-receiver: {error}\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    let receiver = match Receiver::start(options) {
        Ok(receiver) => receiver,
        Err(error) => {
            eprintln!("kh-receiver: {error}");
            return ExitCode::from(1);
        }
    };
    for addr in receiver.local_addrs() {
        println!("kh-receiver: listening on {addr}");
    }
    match receiver.serve() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("kh-receiver: {error}");
            ExitCode::from(1)
        }
    }
}
