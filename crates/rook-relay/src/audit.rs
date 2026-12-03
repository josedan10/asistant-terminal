//! Where the relay records remote commands: who sent what to which computer, and how it ended.
//! The record never holds a command's text beyond its kind and target id.

use std::sync::{Arc, Mutex};

use crate::auth::{BoxFut, StoreError};
use crate::hub::AuditRecord;

pub trait AuditSink: Send + Sync {
    fn record<'a>(&'a self, rec: AuditRecord) -> BoxFut<'a, Result<(), StoreError>>;
}

/// Keeps records in memory (development and tests).
#[derive(Default)]
pub struct MemoryAudit {
    records: Mutex<Vec<AuditRecord>>,
}

impl MemoryAudit {
    pub fn records(&self) -> Vec<AuditRecord> {
        self.records
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }
}

impl AuditSink for MemoryAudit {
    fn record<'a>(&'a self, rec: AuditRecord) -> BoxFut<'a, Result<(), StoreError>> {
        Box::pin(async move {
            self.records
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(rec);
            Ok(())
        })
    }
}

/// Write a record without making the caller wait; a failure is logged, never fatal.
pub fn record_in_background(sink: &Arc<dyn AuditSink>, rec: AuditRecord) {
    let sink = sink.clone();
    tokio::spawn(async move {
        if let Err(e) = sink.record(rec).await {
            tracing::warn!(error = %e, "could not write an audit record");
        }
    });
}
