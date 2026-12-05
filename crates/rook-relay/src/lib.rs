//! The Rook relay: where a computer's daemon and the viewers of the same user meet.
//!
//! Security first: every connection proves who it is before any message is routed, and nothing
//! a client sends is trusted beyond its own user's data.

pub mod audit;
pub mod auth;
pub mod config;
pub mod hub;
pub mod jwt;
pub mod keys;
pub mod pairing;
pub mod pg;
pub mod server;
pub mod web;
