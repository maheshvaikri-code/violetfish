//! `kh-mcp-receiver`: the reference receiving MCP server for the KillHook
//! call token in MCP `_meta` (draft Section 8.4; `docs/MCP-CALL-TOKEN.md`,
//! D-193, D-194, D-197, D-198, D-240).
//!
//! It depends on no KillHook crate (D-198, as D-82). The records, D-73's
//! digest, the HTTP reader, the check client and the options it shares
//! with `kh-receiver` are `kh-receiver`'s library, unchanged.

pub mod config;
pub mod json;
pub mod mcp;
pub mod ports;
pub mod server;
