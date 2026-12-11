//! Apply or reject one RSI proposal from a Mission Control inbox (#2426,
//! #3401).
//!
//! The window's inbox and the A2A host's `mission/decide` run the same
//! [`decide`], so a decision taken on a paired crab's inbox installs on the
//! host exactly what the host's own window would have installed: the same
//! `RsiProposalsTool` the terminal and the agent use, on the host's registry
//! and the host's paths.

use std::path::PathBuf;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use super::McInboxKind;
use crate::brain::prompt_builder::BrainLoader;
use crate::brain::tools::ToolRegistry;
use crate::brain::tools::dynamic::DynamicToolLoader;
use crate::brain::tools::rsi_proposals::RsiProposalsTool;

/// What a key on the inbox asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Decision {
    /// Install the proposal: the loaders write it live.
    Apply,
    /// Archive it without installing.
    Reject,
}

/// Apply or reject one proposal with the paths already resolved.
///
/// Sync and path-explicit so a test can point every write at a scratch home
/// without the override having to reach a spawned thread (the profile
/// override is a task-local and does not cross `std::thread::spawn`).
pub fn decide_with(
    registry: Arc<ToolRegistry>,
    id: &str,
    kind: &McInboxKind,
    decision: Decision,
    tools_path: PathBuf,
    brain_path: PathBuf,
) -> Result<String, String> {
    let tool = RsiProposalsTool::new(registry, tools_path, brain_path);
    match decision {
        Decision::Apply => tool.apply(id, kind),
        Decision::Reject => tool.reject(id, None),
    }
}

/// Decide one proposal in this instance's own files, with `registry` the
/// running agent's, so an applied tool is live at once.
///
/// The same two paths the terminal resolves, read from `opencrabs_home()`
/// on the calling task, so an applied proposal lands in this instance's
/// files and nowhere else. Sync: the writes are a few small files, and the
/// window calls it on a thread of its own.
pub fn decide(
    registry: Arc<ToolRegistry>,
    id: &str,
    kind: &McInboxKind,
    decision: Decision,
) -> Result<String, String> {
    let Some(tools_path) = DynamicToolLoader::default_path() else {
        return Err("no tools.toml path for this instance".to_string());
    };
    let brain_path = BrainLoader::resolve_path();
    decide_with(registry, id, kind, decision, tools_path, brain_path)
}
