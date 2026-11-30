//! `rookd`: the Rook background daemon.
//!
//! The daemon owns all state (sessions, events, usage) and serves it to local clients (the desktop
//! app, the CLI) over a Unix socket speaking JSON-RPC 2.0, one message per line.

pub mod awake;
pub mod b64;
pub mod bus;
pub mod client;
pub mod daemon;
pub mod env;
pub mod paths;
pub mod policy;
pub mod proctree;
pub mod pty;
pub mod ring;
pub mod rpc;
pub mod server;
pub mod sessions;
pub mod state;
pub mod store;

/// Version of the IPC protocol spoken over the socket. Bumped on breaking changes.
pub const PROTOCOL_VERSION: u32 = 1;
