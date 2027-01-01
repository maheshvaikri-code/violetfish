//! Shared implementation for the `killhookd` supervisor and the `violetfish` CLI.
//!
//! Milestone M1, Observed mode: one supervisor process per run. See
//! docs/STATUS.md for what is and is not implemented.

/// The build this code comes from, compared by `violetfish` before it starts
/// a separate `killhookd` (D-55). Set by `build.rs`.
pub const BUILD_ID: &str = env!("KILLHOOK_BUILD_ID");

pub mod anchor;
pub mod audit;
pub mod calls;
pub mod check;
pub mod client;
pub mod clock;
pub mod decoy;
pub mod latch;
pub mod mcp;
pub mod names;
pub mod paths;
pub mod pause;
pub mod procs;
pub mod proxy;
#[cfg(target_os = "linux")]
pub mod register;
pub mod scope;
pub mod sign;
pub mod supervisor;
pub mod throttle;
pub mod track;
pub mod unanswered;
pub mod util;
pub mod warden;
pub mod watchdog;
