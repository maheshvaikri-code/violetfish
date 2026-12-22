//! `kh-mcp-receiver`: see `README.md` beside this crate's `Cargo.toml`.
//!
//! Exit status: 2 for a usage error, 1 when it cannot start (no decoy
//! directory, no credential, a plain credential variable that is unset,
//! empty or holds the registered credential, a bad key, a port in the
//! system's ephemeral range or one it cannot bind) or stops with an error.
//! It otherwise runs until it is stopped.

use std::process::ExitCode;

use kh_mcp_receiver::config::{self, USAGE};
use kh_mcp_receiver::server::Server;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.len() == 1 && (args[0] == "--help" || args[0] == "-h") {
        println!("{USAGE}");
        return ExitCode::SUCCESS;
    }
    let options = match config::parse(&args) {
        Ok(options) => options,
        Err(error) => {
            eprintln!("kh-mcp-receiver: {error}\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    let server = match Server::start(options) {
        Ok(server) => server,
        Err(error) => {
            eprintln!("kh-mcp-receiver: {error}");
            return ExitCode::from(1);
        }
    };
    for addr in server.local_addrs() {
        println!("kh-mcp-receiver: listening on {addr}");
    }
    match server.serve() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("kh-mcp-receiver: {error}");
            ExitCode::from(1)
        }
    }
}
