//! `rookd`: the Rook background daemon.
//!
//! The daemon owns all state (sessions, events, usage) and serves it to local clients (the desktop
//! app, the CLI) over a Unix socket speaking JSON-RPC 2.0, one message per line.

pub mod agent_logs;
pub mod approvals;
pub mod awake;
pub mod b64;
pub mod board;
pub mod board_feed;
pub mod bus;
pub mod changes;
pub mod cleanup;
pub mod daemon;
pub mod env;
pub mod files;
pub mod models;
pub mod permission_mcp;
pub mod plan_sources;
pub mod policy;
pub mod prices;
pub mod proctree;
pub mod profiles;
pub mod projects;
pub mod pty;
pub mod raw_log;
pub mod ring;
pub mod routing;
pub mod rpc;
pub mod server;
pub mod service;
pub mod sessions;
pub mod shared_context;
pub mod shell;
pub mod state;
pub mod store;
pub mod sync;
pub mod teams;
pub mod usage_refresh;
pub mod worktrees;

pub use rook_client::{PROTOCOL_VERSION, client, paths};
