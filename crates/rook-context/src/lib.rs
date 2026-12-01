//! Context Broker (Phase 2+): builds lean, task-scoped context for agents.

pub mod mcp;
pub mod outline;
pub mod read;
pub mod scope;
pub mod search;

/// Why a code-nav tool call failed. The message is shown to the agent.
#[derive(thiserror::Error, Debug)]
pub enum ToolError {
    /// Missing, or out of scope (ignored, secret, outside the root): the agent cannot tell which.
    #[error("{0}: no such file in scope")]
    NotFound(String),
    #[error("{0} is not a file")]
    NotAFile(String),
    #[error("{0} looks binary")]
    Binary(String),
    #[error("{0} is too large ({1} bytes)")]
    TooLarge(String, u64),
    #[error("{0}")]
    InvalidArgument(String),
    #[error("i/o error: {0}")]
    Io(#[from] std::io::Error),
}

/// Default token budget for a task's context pack brief.
pub const DEFAULT_PACK_TOKEN_BUDGET: usize = 3_000;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_budget_is_lean() {
        assert!((1_000..=3_000).contains(&DEFAULT_PACK_TOKEN_BUDGET));
    }
}
