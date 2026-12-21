use super::*;

/// Reserved describe request for the run owner's visual JavaScript bindings.
pub const CODE_VISUAL_INPUT: &str = "@colossus/visual.input";

/// Available operations requested by an untrusted code cell. Identity and lineage
/// are attached by the trusted run, never supplied by the evaluator.
#[derive(Debug, serde::Deserialize, serde::Serialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum CodeModeOperation {
    /// Search the current run's eligible tool catalog.
    Search {
        /// Bounded catalog search text.
        query: String,
    },
    /// Inspect the current canonical tool schema.
    Describe {
        /// Exact canonical tool name.
        name: String,
    },
    /// Invoke one ordinary tool under the caller's live authority.
    Call {
        /// Exact canonical tool name.
        name: String,
        /// Object matching the registered input schema.
        arguments: Value,
    },
    /// Read a small run-local scratch value.
    Load {
        /// Run-local scratch key.
        key: String,
    },
    /// Stage a scratch value for a successfully completed cell.
    Store {
        /// Run-local scratch key.
        key: String,
        /// Bounded, owned JSON data.
        value: Value,
    },
}

/// Host boundary for a single cell. The owner serializes child calls.
#[async_trait]
pub trait CodeModeBroker: Send {
    /// Resolve or execute one bounded guest operation.
    async fn request(&mut self, operation: CodeModeOperation) -> Result<Value, ToolError>;
}

/// Trusted identities used to bind a worker channel to one execution.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CodeModeExecution {
    /// Owning canonical run.
    pub run_id: String,
    /// Host-assigned cell identity within the owning run.
    pub cell_id: String,
}

/// Host attribution for a cell result delivered by an immediate call or a later wait.
#[derive(Clone, Copy, Debug)]
pub struct CodeModeReleaseIdentity<'a> {
    /// Host-assigned cell identifier.
    pub cell_id: &'a str,
    /// Provider call that created the cell.
    pub outer_call_id: &'a str,
    /// Provider call receiving the result.
    pub delivery_call_id: &'a str,
}

/// Only a trusted release gate may classify an audited content rejection.
/// Both cases forbid publishing the value or promoting the cell's scratch.
#[derive(Debug)]
pub enum CodeModeOutputError {
    /// Content screening withheld a completed value. Any fixed notice still
    /// needs its own release decision.
    ContentWithheld,
    /// Policy, placement, accounting or other failures stop the run.
    Terminal(ToolError),
}

/// Trusted disclosure decision for the complete, unmodified output of a cell.
#[async_trait]
pub trait CodeModeOutputRelease: Send + Sync {
    /// Authorize release before the caller publishes output or promotes scratch.
    async fn release(
        &self,
        output: &str,
        context: &ExecutionContext,
        identity: CodeModeReleaseIdentity<'_>,
    ) -> Result<(), ToolError>;

    /// Check a completed value. A generic denial is always terminal.
    async fn release_cell(
        &self,
        output: &str,
        context: &ExecutionContext,
        identity: CodeModeReleaseIdentity<'_>,
    ) -> Result<(), CodeModeOutputError> {
        self.release(output, context, identity)
            .await
            .map_err(CodeModeOutputError::Terminal)
    }
}

/// Trusted placement-supplied isolated evaluator. No ambient effects are granted.
#[async_trait]
pub trait CodeModeEvaluator: std::fmt::Debug + Send + Sync {
    /// Recheck the owner's current placement at the point of dispatch or release.
    /// A local evaluator has no distributed lease to validate.
    async fn verify_placement(&self) -> Result<(), ToolError> {
        Ok(())
    }

    /// Execute one fresh bounded JavaScript cell and return its explicit output.
    async fn evaluate(
        &self,
        execution: &CodeModeExecution,
        source: &str,
        broker: &mut dyn CodeModeBroker,
        control: &RunControl,
    ) -> Result<String, ToolError>;
}

/// Active model-visible tool catalog with strict schema validation.
pub trait ToolRegistry: Send + Sync {
    /// Stable sorted active specifications.
    fn list_specs(&self) -> Vec<ToolSpec>;

    /// Look up an active specification by exact name. This does not authorize a call.
    fn spec(&self, name: &str) -> Option<ToolSpec> {
        self.list_specs().into_iter().find(|spec| spec.name == name)
    }

    /// Resolve and validate one call before policy evaluation.
    fn validate(&self, call: &ToolCall) -> Result<ToolSpec, ToolError>;
}

/// The owning runtime selects OS placement and mediates byte-preserving file transfers.
#[async_trait]
pub trait CodeWorkspaceOwner: Send + Sync {
    /// Unambiguous executable aliases available to this placement. Advisory only.
    /// An interpreter still requires a separately authorized process request.
    fn runtimes(&self, _context: &ExecutionContext) -> Vec<String> {
        Vec::new()
    }

    /// Supported OS target for this session. Host authority still requires an explicit request.
    fn target(&self, context: &ExecutionContext)
    -> Option<colossus_contracts::CodeWorkspaceTarget>;

    /// Read authorized bytes after the ordinary filesystem release decision.
    async fn read(&self, call: &ToolCall, context: ExecutionContext) -> Result<Vec<u8>, ToolError>;

    /// Atomically publish exactly the previously released bytes under a separate write permit.
    async fn write(
        &self,
        call: &ToolCall,
        context: ExecutionContext,
        bytes: Vec<u8>,
    ) -> Result<(), ToolError>;
}

/// Execute a previously validated tool call.
#[async_trait]
pub trait ToolExecutor: Send + Sync {
    /// Execute with full run/session provenance.
    async fn execute(
        &self,
        call: ToolCall,
        context: ExecutionContext,
    ) -> Result<ToolResult, ToolError>;
}

/// Optional interactive interface used only when a surface can safely ask the user.
#[async_trait]
pub trait UserPromptProvider: Send + Sync {
    /// Present one bounded question and return the user's bounded answer.
    async fn prompt(&self, request: UserPromptRequest) -> Result<UserPromptResponse, ToolError>;
}

/// Ownership boundary for effects that outlive an individual tool call.
#[async_trait]
pub trait AgentRunLifecycle: Send + Sync {
    /// Register provenance before any tool can launch a managed process.
    fn begin_run(
        &self,
        context: &ExecutionContext,
        initiator: &Actor,
        control: RunControl,
    ) -> Result<(), ToolError>;
    /// Publish the current qualified tool ceiling after trusted turn preparation.
    /// Run identity and ownership stay fixed; this is availability, not effect permission.
    fn tools_offered(&self, _context: &ExecutionContext) -> Result<(), ToolError> {
        Ok(())
    }
    /// Signal cleanup synchronously, including when a run future is dropped.
    fn cancel_run(&self, run_id: &str);
    /// Successful completion may retain suspended, caller-owned resources without
    /// retaining the old run's authority. Other resources still finish normally.
    async fn complete_run(&self, run_id: &str) {
        self.finish_run(run_id).await;
    }
    /// Finish run ownership and await cleanup of run-owned or unlaunched jobs.
    async fn finish_run(&self, run_id: &str);
}
