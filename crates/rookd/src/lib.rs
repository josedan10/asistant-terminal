//! `rookd`: the Rook background daemon.
//!
//! The daemon owns all state (sessions, events, usage) and serves it to local clients (the desktop
//! app, the CLI) over a Unix socket speaking JSON-RPC 2.0, one message per line.

pub mod bus;
pub mod client;
pub mod daemon;
pub mod paths;
pub mod rpc;
pub mod server;
pub mod store;

/// Version of the IPC protocol spoken over the socket. Bumped on breaking changes.
pub const PROTOCOL_VERSION: u32 = 1;
