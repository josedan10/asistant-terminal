//! Memory benchmarks: the Rook desktop app (`rook-bench`) and the daemon (`rookd-bench`).
//!
//! Pure logic (attribution, summary, gate) lives here so it can be unit-tested;
//! the platform samplers and the binary do the I/O.

pub mod attribute;
pub mod budgets;
pub mod daemon;
pub mod frames;
pub mod gate;
pub mod harness;
pub mod relay;
pub mod report;
pub mod sampler;
