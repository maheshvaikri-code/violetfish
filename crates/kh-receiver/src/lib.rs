//! `kh-receiver`: the reference receiving system for the KillHook commit
//! check (draft Section 8; `docs/COMMIT-CHECK.md`, part 5).
//!
//! It depends on no KillHook crate (D-82). It reads call tokens and
//! verdicts, and writes checks and outcomes, only as the draft and the
//! upstream schema describe them, with VioletFish's provisional wire
//! decisions D-72 to D-74, D-83 and D-84.

pub mod b64;
pub mod check;
pub mod config;
pub mod ephemeral;
pub mod http;
pub mod receiver;
pub mod time;
pub mod wire;

/// The protocol version this receiver speaks: every record's `v`.
pub const PROTOCOL_VERSION: &str = "0.1";
