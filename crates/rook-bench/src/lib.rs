//! Memory benchmark for the Rook desktop app.
//!
//! Pure logic (attribution, summary, gate) lives here so it can be unit-tested;
//! the platform samplers and the binary do the I/O.

pub mod attribute;
pub mod budgets;
pub mod gate;
pub mod report;
pub mod sampler;
