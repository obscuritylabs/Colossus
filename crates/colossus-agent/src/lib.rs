//! Durable bounded application loop shared by CLI, TUI, workflows, and embedded callers.

#![allow(clippy::missing_errors_doc)]

use async_trait::async_trait;
use colossus_contracts::{
    Actor, ActorType, AgentRunCancellation, AgentRunMode, AgentRunOutcome, AgentRunResult,
    EventClassification, ExecutionContext, ModelContent, ModelMessage, ModelMessageRole,
    ModelRequest, ModelToolCall, NewEvent, PendingSessionToolTurn, PlanDraftTarget, PlanRecord,
    ProviderEvent, RunEvent, RunEventEnvelope, RunPhase, SessionMessageAppend, ToolCall,
    ToolResult, validate_assistant_tool_call_turn, validate_model_message_content,
    validate_model_transcript,
};
use colossus_ports::{
    ContextError, ContextPreparationRequest, ContextPreparer, EventJournal, ModelProvider,
    ModelProviderError, ProviderEventObserver, ProviderTurnOptions, RunControl, RunEventObserver,
    SessionRepository, StoreError, ToolError, ToolExecutor, ToolRegistry,
};
use colossus_tools::{
    model_definitions, project_model_tool_observations, tool_result_observation_messages,
};
use serde_json::{Value, json};
use std::{collections::BTreeSet, sync::Arc, time::Instant};
use thiserror::Error;
use tracing::Instrument as _;
use uuid::Uuid;

mod types;
pub use types::*;
use types::{INVALID_TOOL_ARGUMENTS_CODE, RunScope, TOOL_ARGUMENT_RECOVERY_LIMIT};

mod events;
use events::*;

mod code_mode;
mod engine;
pub use code_mode::{
    CodeCellState, describe_code_tool, legacy_code_tools_recoverable,
    legacy_visual_replay_declarations, project_tool_interface, replay_tools_match,
    saved_tool_interface, search_code_tools,
};
mod model_selection;
pub use model_selection::{current_tool_interface, scope_model_selection};
mod plan_recovery;
mod replay_setup;

mod service;
pub use service::*;

#[cfg(test)]
mod tests;
