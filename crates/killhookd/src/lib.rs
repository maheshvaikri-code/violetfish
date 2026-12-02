//! Shared implementation for the `killhookd` supervisor and the `violetfish` CLI.
//!
//! Milestone M1, Observed mode: one supervisor process per run. See
//! docs/STATUS.md for what is and is not implemented.

pub mod audit;
pub mod client;
pub mod latch;
pub mod names;
pub mod paths;
pub mod procs;
pub mod proxy;
#[cfg(target_os = "linux")]
pub mod register;
pub mod scope;
pub mod sign;
pub mod supervisor;
pub mod track;
pub mod util;
