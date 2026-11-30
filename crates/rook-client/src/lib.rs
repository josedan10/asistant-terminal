//! Client side of the rookd IPC: where the Rook home and socket live, and a small blocking
//! JSON-RPC client. Shared by `rookd` (its CLI and tests), the desktop app and the benchmark,
//! so none of them pull in the daemon's runtime.

pub mod client;
pub mod paths;

/// Version of the IPC protocol spoken over the socket. Bumped on breaking changes.
pub const PROTOCOL_VERSION: u32 = 1;
