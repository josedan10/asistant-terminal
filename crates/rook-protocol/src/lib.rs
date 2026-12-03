//! Shared protocol types for Rook.
//!
//! Rust is the single source of truth: TypeScript bindings in `packages/protocol`
//! are generated from these types with `just gen` (ts-rs).

mod board;
mod event;
mod sync;
mod usage;
mod validate;

pub use board::{BoardDelta, BoardSnapshot, CardTokens, SessionCard};
pub use event::{AgentEvent, AgentKind, Decider, EventKind, Risk, Role, SessionState};
pub use sync::{
    ClientMsg, ComputerInfo, FrameError, MAX_APPROVALS, MAX_CARDS, MAX_FRAME_BYTES, MAX_ID_LEN,
    MAX_TEXT_CHARS, RemoteApproval, RemoteCard, RemoteCommand, SYNC_VERSION, ServerMsg, SyncRole,
    valid_id, valid_pairing_code,
};
pub use usage::{PlanUsageSnapshot, PlanWindow, Provider, UsageEvent, UsageSource, UsageUnit};
pub use validate::{Validate, ValidationError};

#[cfg(test)]
mod export {
    use super::*;
    use ts_rs::TS;

    /// Writes TS bindings to `TS_RS_EXPORT_DIR`. Run via `just gen`.
    #[test]
    fn export_bindings() {
        if std::env::var_os("TS_RS_EXPORT_DIR").is_none() {
            return; // only `just gen` writes bindings
        }
        let cfg = ts_rs::Config::from_env();
        AgentEvent::export_all(&cfg).expect("export AgentEvent");
        PlanUsageSnapshot::export_all(&cfg).expect("export PlanUsageSnapshot");
        BoardSnapshot::export_all(&cfg).expect("export BoardSnapshot");
        BoardDelta::export_all(&cfg).expect("export BoardDelta");
        ClientMsg::export_all(&cfg).expect("export ClientMsg");
        ServerMsg::export_all(&cfg).expect("export ServerMsg");
        RemoteApproval::export_all(&cfg).expect("export RemoteApproval");
    }
}
