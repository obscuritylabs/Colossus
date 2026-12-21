//! Model-facing tool projection and the authority-preserving code-cell broker.

use super::*;
use colossus_contracts::{
    CodeCellLineage, CodeWorkspaceTarget, ImageInputBudget, ModelImageReference,
    ModelToolDefinition, ToolInterface,
};
use colossus_ports::{
    CODE_VISUAL_INPUT, CodeModeBroker, CodeModeOperation, ProviderReplayToolScope,
};
use colossus_tools::CODE_EXEC;
use std::collections::BTreeMap;

mod lifecycle;
mod replay;
mod signatures;
mod visual;
mod workspace;
pub(super) use lifecycle::CodeCells;
pub(super) use replay::replay_declarations;
pub use replay::{
    legacy_code_tools_recoverable, legacy_visual_replay_declarations, replay_tools_match,
    saved_tool_interface,
};

/// Protected continuations can carry an older wrapper for the same child ceiling.
pub(super) fn workspace_offered(definitions: &[ModelToolDefinition]) -> bool {
    definitions
        .iter()
        .find(|tool| tool.name == CODE_EXEC)
        .and_then(|tool| tool.input_schema.pointer("/properties/op/enum"))
        .and_then(Value::as_array)
        .is_some_and(|ops| ops.iter().any(|op| op == "workspace"))
}

pub(super) fn validate_offered_cell(
    call: &ToolCall,
    workspace: Option<OfferedWorkspace>,
) -> Result<(), ToolError> {
    if let colossus_tools::CodeCellRequest::Workspace(request) =
        colossus_tools::code_cell_request(call)?
    {
        let offered = workspace.ok_or_else(|| invalid("workspace was not offered on this turn"))?;
        if offered.target != request.target {
            return Err(invalid(
                "use the workspace target offered for this turn. Host execution requires explicit target:'host'.",
            ));
        }
        if !offered.transfer_and_network && call.arguments.get("network").is_some() {
            return Err(invalid("network selection was not offered on this turn"));
        }
        if let Some(file) = request.input.get("file") {
            let available = match file["action"].as_str() {
                Some("readText") => offered.read_file,
                Some("writeText") => offered.write_file,
                Some("importFile" | "exportFile") => offered.transfer_files,
                _ => false,
            };
            if !available {
                return Err(invalid(
                    "this workspace file action was not offered on this turn",
                ));
            }
        }
        if !offered.text_inputs && request.inputs.is_some() {
            return Err(invalid(
                "workspace text inputs were not offered on this turn",
            ));
        }
    }
    Ok(())
}

pub(super) fn model_instructions(
    base: &str,
    interface: ToolInterface,
    tools_enabled: bool,
) -> String {
    if tools_enabled && interface == ToolInterface::CodeOnly {
        format!(
            "{base}\n\n[Colossus tool interface]\nUse code.exec for tools. Call listed names with tools.call or discover them with `return await tools.search('read')`. Explicitly return the result you need. An empty return provides no evidence."
        )
    } else {
        base.to_owned()
    }
}

pub(super) fn isolated_workspace_instructions(
    base: &str,
    interface: ToolInterface,
    workspace: Option<OfferedWorkspace>,
    eligible: &[ModelToolDefinition],
) -> Option<String> {
    if !matches!(
        interface,
        ToolInterface::CodeOnly | ToolInterface::WorkspaceOnly
    ) || !workspace.is_some_and(|offer| {
        offer.target == CodeWorkspaceTarget::Isolated && offer.transfer_and_network
    }) || !["filesystem.read", "filesystem.write"]
        .iter()
        .all(|name| eligible.iter().any(|tool| tool.name == *name))
    {
        return None;
    }
    let mut instructions = String::from(concat!(
        "[Colossus code workspace]\n",
        "Use code.exec with {op:'workspace',code} for project work. The isolated directory starts empty for each run. ",
        "Gather project context in one cell. Import existing files with await workspace.importFile(path,path), ",
        "then read the needed contents in that cell with await workspace.readText(path). ",
        "Batch related edits, checks and publication in the same cell when possible. ",
        "Use await workspace.writeText(path,text,'overwrite') to replace a file. ",
        "Run a granted executable with await workspace.exec({argv,justification}). ",
        "Use command for shell built-ins. Check exit_code before publishing with ",
        "await workspace.exportFile(path,path,mode). Use create for new project files. Use overwrite only for unchanged imports or prior exports. Stop on a conflict and preserve both edits. Return a short result. ",
        "For a standalone command, pass argv or command and justification directly with op:'workspace'."
    ));
    if workspace.is_some_and(|offer| offer.write_file) {
        instructions.push_str(
            " A single file action needs no JavaScript. For example, send {op:'workspace',file:{action:'writeText',path:'helper.py',content:'print(42)'}}. ",
        );
    }
    if workspace.is_some_and(|offer| offer.text_inputs) {
        instructions.push_str(
            " For source, tests and other literal text, pass file bodies in the inputs array. Use await workspace.writeText(path,workspace.inputs[i],mode) to preserve the text exactly.",
        );
    }
    if interface == ToolInterface::CodeOnly {
        instructions.push_str(" For tasks needing a registered tool, use a listed name with tools.call(name,args) or find it with tools.search(query).");
    } else {
        instructions.push_str(
            " Use the code.exec declaration as the complete list of available operations.",
        );
    }
    if !base.is_empty() {
        instructions.push_str("\n\n");
        instructions.push_str(base);
    }
    Some(instructions)
}

/// Intersect the exact declaration sent to the provider with the live placement.
#[derive(Clone, Copy)]
pub(super) struct OfferedWorkspace {
    target: CodeWorkspaceTarget,
    transfer_and_network: bool,
    text_inputs: bool,
    read_file: bool,
    write_file: bool,
    transfer_files: bool,
}

pub(super) fn offered_workspace(
    definitions: &[ModelToolDefinition],
    target: impl FnOnce() -> Option<CodeWorkspaceTarget>,
) -> Option<OfferedWorkspace> {
    if !workspace_offered(definitions) {
        return None;
    }
    let target = target()?;
    let schema = &definitions
        .iter()
        .find(|d| d.name == CODE_EXEC)?
        .input_schema;
    let targets = schema.pointer("/properties/target/enum")?.as_array()?;
    let actions = schema
        .pointer("/properties/file/properties/action/enum")
        .and_then(Value::as_array);
    let has =
        |name: &str| actions.is_some_and(|actions| actions.iter().any(|action| action == name));
    targets
        .contains(&json!(target))
        .then_some(OfferedWorkspace {
            target,
            transfer_and_network: targets.len() == 1,
            text_inputs: schema.pointer("/properties/inputs").is_some(),
            read_file: has("readText"),
            write_file: has("writeText"),
            transfer_files: has("importFile") && has("exportFile"),
        })
}

/// Project a tool interface without an OS owner. A runtime supplies its actual
/// placement when projecting tools for an admitted run.
pub fn project_tool_interface(
    eligible: &[ModelToolDefinition],
    interface: ToolInterface,
) -> Vec<ModelToolDefinition> {
    project_for_target(eligible, interface, || None)
}

/// Exact declaration emitted when every shell grant advertised both OS targets.
pub(super) fn legacy_workspace_projection(
    eligible: &[ModelToolDefinition],
    interface: ToolInterface,
) -> Vec<ModelToolDefinition> {
    project(
        eligible,
        interface,
        colossus_tools::add_workspace_cell_definition,
    )
}

fn project_for_target(
    eligible: &[ModelToolDefinition],
    interface: ToolInterface,
    target: impl FnOnce() -> Option<CodeWorkspaceTarget>,
) -> Vec<ModelToolDefinition> {
    let mut tools = project(eligible, interface, |cell| {
        if let Some(target) = target() {
            if interface == ToolInterface::WorkspaceOnly {
                workspace::advertise_only(cell, eligible, target);
            } else {
                colossus_tools::add_scoped_workspace_definition(cell, target);
            }
            colossus_tools::add_workspace_text_inputs(cell);
            colossus_tools::add_workspace_files(cell, eligible, target);
        }
    });
    if matches!(interface, ToolInterface::Hybrid | ToolInterface::CodeOnly)
        && let Some(cell) = tools.last_mut()
    {
        cell.description
            .push_str(&visual::declaration_help(eligible));
    }
    tools
}

impl AgentService {
    /// Return only bounded interpreter aliases. Discovery never authorizes a child.
    fn workspace_runtimes(&self, context: &ExecutionContext) -> Vec<String> {
        self.code_workspace.as_ref().map_or_else(Vec::new, |owner| {
            owner
                .runtimes(context)
                .into_iter()
                .filter(|alias| {
                    matches!(alias.as_str(), "node" | "python" | "python3")
                        || alias.strip_prefix("python3.").is_some_and(|minor| {
                            (1..=2).contains(&minor.len())
                                && minor.bytes().all(|c| c.is_ascii_digit())
                        })
                })
                .take(8)
                .collect()
        })
    }

    pub(super) fn append_workspace_guidance(
        &self,
        instructions: &mut String,
        context: &ExecutionContext,
        offer: Option<OfferedWorkspace>,
        interface: ToolInterface,
    ) {
        let Some(offer) = offer else {
            if interface == ToolInterface::WorkspaceOnly {
                instructions.push_str(
                    "\nThe current workspace is compute-only. No commands or files are available.",
                );
            }
            return;
        };
        if offer.target != CodeWorkspaceTarget::Isolated {
            instructions.push_str("\nOn the acknowledged host, paths are in the project. Use readText and writeText directly. File transfers can only create new copies.");
            return;
        }
        let runtimes = self.workspace_runtimes(context);
        if runtimes.is_empty() {
            instructions.push_str("\nNo Node or Python executable alias is advertised. Do not assume either is installed.");
            return;
        }
        instructions
            .push_str("\nIsolated workspace argv interpreter aliases (subject to approval): ");
        instructions.push_str(&runtimes.join(", "));
        instructions.push('.');
        if cfg!(windows) && runtimes.iter().any(|alias| alias == "node") {
            instructions.push_str(" On Windows pass --preserve-symlinks --preserve-symlinks-main before Node scripts. Piped child I/O can hang, including default node --test. Use --test-isolation=none only if tests can share one process.");
        }
        if runtimes.iter().any(|alias| alias.starts_with("python")) {
            instructions.push_str(" For standalone Python helpers use -I -B before the script.");
        }
    }

    /// Advisory session-independent workspace capabilities for an authenticated
    /// client. Re-evaluate placement and grants on every run and child request.
    pub fn workspace_capabilities(&self, allowed: impl Fn(&str) -> bool) -> Vec<&'static str> {
        if !self.code_mode_available() || !allowed(CODE_EXEC) {
            return Vec::new();
        }
        let context = ExecutionContext::default();
        let has = |name: &str| allowed(name) && self.tools.spec(name).is_some();
        let Some(target) = self.workspace_target(&context).filter(|_| has("shell.run")) else {
            return vec!["tools.workspace.compute.v1"];
        };
        let mut features = match target {
            CodeWorkspaceTarget::Isolated => vec!["tools.workspace.isolated.v1"],
            CodeWorkspaceTarget::Host => vec!["tools.workspace.host.v1"],
        };
        if has("filesystem.read") {
            features.push("tools.workspace.read.v1");
        }
        if has("filesystem.write") {
            features.push("tools.workspace.write.v1");
        }
        if target == CodeWorkspaceTarget::Isolated {
            let aliases = self.workspace_runtimes(&context);
            if aliases.iter().any(|name| name == "node") {
                features.push("tools.workspace.node.v1");
            }
            if aliases.iter().any(|name| name.starts_with("python")) {
                features.push("tools.workspace.python.v1");
            }
        }
        features
    }

    pub(super) fn project_run_tools(
        &self,
        eligible: &[ModelToolDefinition],
        interface: ToolInterface,
        context: &ExecutionContext,
    ) -> Vec<ModelToolDefinition> {
        project_for_target(eligible, interface, || self.workspace_target(context))
    }

    pub(super) fn workspace_target(
        &self,
        context: &ExecutionContext,
    ) -> Option<CodeWorkspaceTarget> {
        self.code_workspace.as_ref()?.target(context)
    }
}

fn project(
    eligible: &[ModelToolDefinition],
    interface: ToolInterface,
    workspace: impl FnOnce(&mut ModelToolDefinition),
) -> Vec<ModelToolDefinition> {
    if interface == ToolInterface::Direct {
        return eligible.to_vec();
    }
    let mut tools = if interface == ToolInterface::Hybrid {
        eligible.to_vec()
    } else {
        Vec::new()
    };
    let mut cell = cell_definition(eligible, interface);
    if workspace::available(eligible) {
        workspace(&mut cell);
    }
    tools.push(cell);
    tools
}

// The 0f2494b4 declaration is also the canonical protected-replay projection.
fn cell_definition(
    eligible: &[ModelToolDefinition],
    interface: ToolInterface,
) -> ModelToolDefinition {
    let mut cell = colossus_tools::agent_code_mode_definition();
    if interface == ToolInterface::WorkspaceOnly {
        cell.description = concat!(
            "Run JavaScript with {code:'return expression;'} and explicitly return the needed result. ",
            "Use await store(key,value) and await load(key) for small JSON values across successful cells in this run. ",
            "For a background cell use {op:'start',code}, then {op:'wait',cell_id,wait_ms} or {op:'cancel',cell_id}."
        ).into();
    }
    // Hybrid already advertises every eligible schema directly.
    let mut discovery_example = "";
    if interface == ToolInterface::CodeOnly && !eligible.is_empty() {
        match signatures::compact_catalog(eligible) {
            Some(signatures) => cell.description.push_str(&signatures),
            None => {
                discovery_example = " Search returns records. Example: `const [t] = await tools.search('read'); const r = await tools.call(t.name, args); return r.output;`."
            }
        }
    }
    bind_code_catalog(&mut cell, eligible, interface);
    cell.description.push_str(discovery_example);
    cell
}

fn bind_code_catalog(
    cell: &mut ModelToolDefinition,
    eligible: &[ModelToolDefinition],
    interface: ToolInterface,
) {
    use sha2::{Digest, Sha256};
    let definitions = if interface == ToolInterface::WorkspaceOnly {
        let backing_tools = eligible
            .iter()
            .filter(|tool| workspace::backing_tool(&tool.name))
            .collect::<Vec<_>>();
        serde_json::to_vec(&backing_tools)
    } else {
        serde_json::to_vec(eligible)
    };
    let binding = Sha256::digest(definitions.expect("serializable tool definitions"));
    cell.description.push_str(&format!(
        "\nTool interface {}. Catalog binding {}.",
        interface.as_str(),
        hex::encode(binding)
    ));
}

pub(super) fn permits_registered_effect(interface: ToolInterface, name: &str) -> bool {
    interface != ToolInterface::WorkspaceOnly || workspace::backing_tool(name)
}

fn invalid(message: &str) -> ToolError {
    ToolError::InvalidArguments {
        tool: CODE_EXEC.into(),
        message: message.into(),
    }
}

pub(super) fn check_replay_tools(
    current: &[ModelToolDefinition],
    replay: &[ModelToolDefinition],
    scope: ProviderReplayToolScope<'_>,
) -> Result<(), AgentError> {
    if replay_tools_match(current, replay, Some(scope)) {
        return Ok(());
    }
    Err(AgentError::Configuration(
        "exact replay requires its original tool interface and eligible catalog".into(),
    ))
}

// Adapter and worker diagnostic strings may contain intermediate tool data.
// The released category is enough for recovery; durable policy audit owns detail.
fn safe_cell_error(error: ToolError) -> ToolError {
    match error {
        ToolError::Denied(_) => ToolError::Denied("code cell authorization was denied".into()),
        ToolError::OutcomeUnknown(_) => {
            ToolError::OutcomeUnknown("a code cell operation has an unconfirmed outcome".into())
        }
        ToolError::InvalidArguments { .. } => invalid("code cell operation arguments are invalid"),
        ToolError::Unknown(_) => ToolError::Unknown("tool is unavailable in this cell".into()),
        ToolError::Failed(_) | ToolError::CodeComputeBudgetExceeded => {
            ToolError::Failed("code cell execution failed".into())
        }
    }
}

/// Bounded run-local JSON scratch. A cell shares immutable entries until it writes
/// and commits its snapshot only on success.
#[derive(Clone, Debug, Default)]
pub struct CodeCellState {
    values: Arc<BTreeMap<String, Arc<ScratchEntry>>>,
}

#[derive(Debug)]
struct ScratchEntry {
    value: Value,
    bytes: usize,
}

impl CodeCellState {
    /// Load a key, returning JSON null when unset.
    pub fn load(&self, key: &str) -> Result<Value, ToolError> {
        Self::validate_key(key)?;
        Ok(self
            .values
            .get(key)
            .map_or(Value::Null, |entry| entry.value.clone()))
    }

    /// Store one JSON value under the run's key count and total encoded byte ceilings.
    pub fn store(&mut self, key: String, value: Value) -> Result<Value, ToolError> {
        Self::validate_key(&key)?;
        if !self.values.contains_key(&key) && self.values.len() >= 64 {
            return Err(invalid("scratch key limit exceeded"));
        }
        // Count the escaped JSON key, colon and value once. For a nonempty
        // object the two braces and n - 1 commas add n + 1 bytes.
        let bytes = serde_json::to_vec(&key)
            .map_err(|_| invalid("invalid scratch key"))?
            .len()
            + 1
            + serde_json::to_vec(&value)
                .map_err(|_| invalid("invalid scratch value"))?
                .len();
        let retained = self
            .values
            .iter()
            .filter(|(name, _)| **name != key)
            .map(|(_, entry)| entry.bytes + 1)
            .sum::<usize>();
        if retained + bytes + 2 > 65_536 {
            return Err(invalid("scratch byte limit exceeded"));
        }
        Arc::make_mut(&mut self.values).insert(key, Arc::new(ScratchEntry { value, bytes }));
        Ok(Value::Null)
    }

    fn validate_key(key: &str) -> Result<(), ToolError> {
        if key.is_empty() || key.len() > 128 || key.chars().any(char::is_control) {
            return Err(invalid(
                "scratch keys must contain 1 to 128 UTF-8 bytes without control characters",
            ));
        }
        Ok(())
    }
}

pub(super) struct CodeCellRun<'a, 'observer> {
    pub(super) interface: ToolInterface,
    pub(super) allow_output_notice: bool,
    pub(super) workspace: Option<OfferedWorkspace>,
    pub(super) dispatch_call_id: &'a str,
    pub(super) budget: &'a mut ToolCallBudget,
    pub(super) stream_id: &'a str,
    pub(super) stream_version: &'a mut u64,
    pub(super) turn: u16,
    pub(super) started: &'a Instant,
    pub(super) observer: &'a mut Option<&'observer mut dyn RunEventObserver>,
    pub(super) plan_target: Option<&'a PlanDraftTarget>,
    pub(super) written_plan: &'a mut Option<PlanRecord>,
}

/// Nested calls consume the same bounded allowance as direct provider calls.
pub(super) struct ToolCallBudget {
    run_remaining: usize,
    turn_remaining: usize,
}

impl ToolCallBudget {
    pub(super) fn new(max_turns: u16) -> Self {
        Self {
            run_remaining: usize::from(max_turns)
                * colossus_contracts::MAX_MODEL_TOOL_CALLS_PER_TURN,
            turn_remaining: 0,
        }
    }

    pub(super) fn begin_turn(&mut self, direct_calls: usize) {
        self.turn_remaining =
            colossus_contracts::MAX_MODEL_TOOL_CALLS_PER_TURN.saturating_sub(direct_calls);
        self.run_remaining = self.run_remaining.saturating_sub(direct_calls);
    }

    fn take_child(&mut self) -> Result<(), ToolError> {
        if self.turn_remaining == 0 || self.run_remaining == 0 {
            return Err(invalid(
                "the shared turn or run tool call limit was reached",
            ));
        }
        self.turn_remaining -= 1;
        self.run_remaining -= 1;
        Ok(())
    }
}

struct CellBroker<'a, 'observer> {
    service: &'a AgentService,
    cell_id: &'a str,
    outer_id: &'a str,
    context: &'a ExecutionContext,
    eligible: &'a [ModelToolDefinition],
    control: &'a RunControl,
    run: CodeCellRun<'a, 'observer>,
    progress: &'a mut CellProgress,
}

impl AgentService {
    async fn verify_code_placement(&self) -> Result<(), ToolError> {
        let evaluator = self
            .code_evaluator
            .as_deref()
            .ok_or_else(|| ToolError::Denied("code evaluator unavailable".into()))?;
        evaluator
            .verify_placement()
            .await
            .map_err(|_| ToolError::Denied("code cell placement is no longer authorized".into()))
    }
}

#[derive(Default)]
struct CellProgress {
    operations: u32,
    ordinal: u32,
    settled_children: u32,
    denied_child: bool,
    may_have_effects: bool,
    // Authored by the host after durable child completion. Never include paths or bodies.
    workspace_effects: Vec<String>,
    terminal: Option<ToolError>,
    // Only static host-authored advice may leave the cell after an uncaught guest error.
    last_catalog_hint: Option<&'static str>,
    state: CodeCellState,
    images: Vec<(String, ModelImageReference)>,
    visual_source: Option<String>,
    workspace: Option<workspace::WorkspaceState>,
}

#[async_trait]
impl CodeModeBroker for CellBroker<'_, '_> {
    async fn request(&mut self, operation: CodeModeOperation) -> Result<Value, ToolError> {
        if self.progress.terminal.is_some() {
            return Err(ToolError::Denied("code cell has terminated".into()));
        }
        if self.control.is_cancelled() {
            self.progress.terminal = Some(ToolError::Denied("code cell cancelled".into()));
            return Err(ToolError::Denied("code cell cancelled".into()));
        }
        if let Err(error) = self.service.verify_code_placement().await {
            self.progress.terminal = Some(ToolError::Denied(
                "code cell placement is no longer authorized".into(),
            ));
            return Err(error);
        }
        if let CodeModeOperation::Describe { name } = &operation
            && name == CODE_VISUAL_INPUT
            && self.run.interface != ToolInterface::WorkspaceOnly
            && let Some(source) = self.progress.visual_source.take()
        {
            return Ok(visual::input(source, self.eligible));
        }
        self.progress.last_catalog_hint = None;
        self.progress.operations += 1;
        if self.progress.operations > 64 {
            return Err(invalid("cell operation limit exceeded"));
        }
        let workspace_only = self.run.interface == ToolInterface::WorkspaceOnly;
        let catalog_request = !workspace_only
            && match &operation {
                CodeModeOperation::Describe { .. } => true,
                CodeModeOperation::Call { name, .. } => !name.starts_with(workspace::PREFIX),
                _ => false,
            };
        let result = match operation {
            CodeModeOperation::Load { key } => self.progress.state.load(&key),
            CodeModeOperation::Store { key, value } => self.progress.state.store(key, value),
            CodeModeOperation::Search { .. } if workspace_only => Ok(json!([])),
            CodeModeOperation::Describe { .. } if workspace_only => Err(ToolError::Unknown(
                "workspace-only mode exposes workspace operations in the code.exec declaration"
                    .into(),
            )),
            CodeModeOperation::Search { query } => search_code_tools(self.eligible, &query),
            // The harness reserves this name. Describing the evaluator exposes
            // static help only; it never adds it to the callable child catalog.
            CodeModeOperation::Describe { name } if name == CODE_EXEC => {
                let mut help = json!({
                "name": CODE_EXEC,
                "background": {
                    "start": {"op": "start", "code": "return 1;"},
                    "wait": {"op": "wait", "cell_id": "<returned cell_id>", "wait_ms": 30000},
                    "cancel": {"op": "cancel", "cell_id": "<returned cell_id>"},
                    "usage": "One background cell per run. Wait to dispatch pending tool calls and collect the final output. A running response includes the cell_id. Repeat wait until completion or cancel."
                },
                "scratch": "Use await store(key,value) and await load(key) for small JSON values across successful cells in this run.",
                "results": "Each child returns {output,exit_code,images}. When output exceeds the evaluator transport bound, output_omitted is true and output is absent. Parse complete JSON text with JSON.parse(result.output). To return selected images from this cell, return {colossus_image_handles:[first.images[0],second.images[0]],output:'caption'}. For one image you can also use colossus_image_handle."
                });
                let visual_help = visual::declaration_help(self.eligible);
                if !visual_help.is_empty() {
                    help["visual"] = json!(visual_help.trim());
                }
                if let Some(offered) = self.run.workspace {
                    help["workspace"] = workspace::help(offered, self.eligible);
                    if offered.target == CodeWorkspaceTarget::Isolated {
                        help["workspace"]["interpreters"] =
                            json!(self.service.workspace_runtimes(self.context));
                    }
                }
                Ok(help)
            }
            CodeModeOperation::Describe { name } => {
                describe_code_tool(self.eligible, &name).map(|mut description| {
                    description["result_schema"] = json!({
                        "type":"object", "required":["exit_code","images"], "properties":{
                            "output":{"type":"string"}, "exit_code":{"type":"integer"},
                            "images":{"type":"array","items":{"type":"string"}},
                            "output_omitted":{"type":"boolean"}, "output_bytes":{"type":"integer"}
                        }
                    });
                    if let Some(spec) = self.service.tools.spec(&name) {
                        description["effect_action"] = json!(spec.effect_action);
                        description["capability"] = json!(spec.capability);
                        description["max_output_bytes"] = json!(spec.max_output_bytes);
                    }
                    description
                })
            }
            CodeModeOperation::Call { name, arguments } => {
                let action = name
                    .strip_prefix(workspace::PREFIX)
                    .and_then(workspace::file_hint);
                let outcome = self.dispatch_cell_call(name, arguments).await;
                if let Err(ToolError::Failed(reason)) = &outcome {
                    self.progress.last_catalog_hint = action;
                    if reason == "workspace publication conflict" && action.is_some() {
                        // Stop this batch even if the guest tries to swallow the conflict.
                        self.progress.terminal = Some(ToolError::Failed(reason.clone()));
                    }
                }
                outcome.map_err(safe_cell_error)
            }
        };
        match &result {
            Err(ToolError::OutcomeUnknown(reason)) => {
                self.progress.terminal = Some(ToolError::OutcomeUnknown(reason.clone()))
            }
            Err(ToolError::Denied(reason)) => {
                self.progress.terminal = Some(ToolError::Denied(reason.clone()))
            }
            Err(ToolError::Unknown(_)) if catalog_request => {
                self.progress.last_catalog_hint = Some(
                    "The last requested tool was unavailable. Use `return await tools.search('read')` with a relevant search term, then copy an exact returned name.",
                );
            }
            Err(ToolError::InvalidArguments { .. }) if catalog_request => {
                self.progress.last_catalog_hint = Some(
                    "The last tool request had invalid arguments. Use `return await tools.describe(name)` with an exact discovered name and supply an object matching input_schema.",
                );
            }
            _ => {}
        }
        result
    }
}

/// Find names and descriptions only in the supplied authority-qualified catalog.
pub fn search_code_tools(
    eligible: &[ModelToolDefinition],
    query: &str,
) -> Result<Value, ToolError> {
    if query.len() > 256 {
        return Err(invalid("search query exceeds 256 UTF-8 bytes"));
    }
    let query = query.to_lowercase();
    let terms: Vec<_> = query.split_whitespace().collect();
    let mut matches: Vec<_> = eligible
        .iter()
        .filter_map(|tool| {
            let text = format!("{} {}", tool.name, tool.description).to_lowercase();
            let score = terms.iter().filter(|term| text.contains(**term)).count();
            (terms.is_empty() || score > 0).then_some((std::cmp::Reverse(score), tool))
        })
        .collect();
    matches.sort_by(|(score, left), (other, right)| {
        score.cmp(other).then_with(|| left.name.cmp(&right.name))
    });
    Ok(Value::Array(
        matches
            .into_iter()
            .take(32)
            .map(|(_, tool)| {
                json!({
                    "name": tool.name,
                    "description": tool.description.chars().take(512).collect::<String>()
                })
            })
            .collect(),
    ))
}

/// Inspect one eligible tool by exact canonical identity.
pub fn describe_code_tool(
    eligible: &[ModelToolDefinition],
    name: &str,
) -> Result<Value, ToolError> {
    let tool = eligible
        .iter()
        .find(|tool| tool.name == name && name != CODE_EXEC)
        .ok_or_else(|| ToolError::Unknown("tool is unavailable in this cell".into()))?;
    Ok(json!({"name":tool.name, "description":tool.description, "input_schema":tool.input_schema}))
}

impl CellProgress {
    fn select_output(
        &self,
        output: String,
        budget: Option<&ImageInputBudget>,
    ) -> Result<(String, Vec<ModelImageReference>), ToolError> {
        let returned = match serde_json::from_str::<Value>(&output) {
            Ok(Value::Object(object)) => object,
            // The evaluator quotes text that could otherwise be confused with
            // a structured result. Decode once, after release, never as handles.
            Ok(Value::String(text)) if text.trim_start().starts_with(['[', '{', '"']) => {
                return Ok((text, Vec::new()));
            }
            _ => return Ok((output, Vec::new())),
        };
        let handles = match (
            returned.get("colossus_image_handle"),
            returned.get("colossus_image_handles"),
        ) {
            (None, None) => return Ok((output, Vec::new())),
            (Some(handle), None) => std::slice::from_ref(handle),
            (None, Some(handles)) => handles
                .as_array()
                .filter(|handles| !handles.is_empty())
                .map(Vec::as_slice)
                .ok_or_else(|| invalid("return a nonempty array of image handles"))?,
            (Some(_), Some(_)) => return Err(invalid("use one image selection field")),
        };
        let (count, bytes) = budget.map_or((16, 32 * 1_048_576), |budget| {
            (budget.remaining_count, budget.remaining_bytes)
        });
        if handles.len() > count {
            return Err(invalid("selected images exceed the delivery budget"));
        }
        let mut seen = std::collections::BTreeSet::new();
        let mut images = Vec::with_capacity(handles.len());
        let mut size = 0_u64;
        for handle in handles {
            let (key, image) = self
                .images
                .iter()
                .find(|(key, _)| Some(key.as_str()) == handle.as_str())
                .ok_or_else(|| {
                    invalid("the returned image handle was not released to this cell")
                })?;
            if !seen.insert(key) {
                return Err(invalid("select each image handle only once"));
            }
            size = size.saturating_add(image.size_bytes);
            images.push(image.clone());
        }
        if size > bytes {
            return Err(invalid("selected images exceed the delivery budget"));
        }
        let text = returned
            .get("output")
            .and_then(Value::as_str)
            .unwrap_or_default();
        Ok((text.into(), images))
    }
}

enum ChildOperation<'a> {
    Tool,
    Process { network: bool },
    Read(&'a mut Option<Vec<u8>>),
    Write(Vec<u8>),
}

impl CellBroker<'_, '_> {
    async fn call(
        &mut self,
        name: String,
        arguments: Value,
        workspace: Option<CodeWorkspaceTarget>,
    ) -> Result<Value, ToolError> {
        self.call_child(name, arguments, workspace, ChildOperation::Tool)
            .await
    }

    async fn call_child(
        &mut self,
        name: String,
        arguments: Value,
        workspace: Option<CodeWorkspaceTarget>,
        operation: ChildOperation<'_>,
    ) -> Result<Value, ToolError> {
        if name == CODE_EXEC || !self.eligible.iter().any(|tool| tool.name == name) {
            return Err(ToolError::Unknown(
                "tool is unavailable in this cell".into(),
            ));
        }
        let child = ToolCall {
            call_id: format!(
                "{}{}",
                workspace
                    .map(CodeWorkspaceTarget::child_call_prefix)
                    .unwrap_or_default(),
                Uuid::now_v7()
            ),
            name,
            arguments,
        };
        self.service.tools.validate(&child)?;
        validate_plan_write_once(&child, self.run.plan_target, self.run.written_plan.as_ref())?;
        self.run.budget.take_child()?;
        self.progress.ordinal += 1;
        let mut context = self.context.clone();
        context.code_workspace = workspace;
        context.code_workspace_network =
            matches!(&operation, ChildOperation::Process { network: true });
        context.causation_id = Some(child.call_id.clone());
        context.code_cell = Some(CodeCellLineage {
            cell_id: self.cell_id.into(),
            outer_call_id: self.outer_id.into(),
            ordinal: self.progress.ordinal,
            child_tool: child.name.clone(),
        });
        if let Some(budget) = &mut context.image_input_budget {
            budget.remaining_count = budget
                .remaining_count
                .saturating_sub(self.progress.images.len());
            budget.remaining_bytes = budget.remaining_bytes.saturating_sub(
                self.progress
                    .images
                    .iter()
                    .map(|(_, image)| image.size_bytes)
                    .sum(),
            );
        }
        let started = Instant::now();
        self.record(
            "code.child.started.v1",
            &context,
            json!({"turn":self.run.turn,"call_id":child.call_id, "name":child.name, "dispatch_call_id":self.run.dispatch_call_id}),
        )?;
        // Derived arguments and intermediate outputs stay inside the host, except
        // for ordinary policy/approval and the explicit result returned by the cell.
        let safe_call = ToolCall {
            arguments: json!({}),
            ..child.clone()
        };
        let ready = async {
            self.emit(
                &context,
                RunEvent::ToolStarted {
                    turn: self.run.turn,
                    call: safe_call,
                    elapsed_seconds: self.run.started.elapsed().as_secs_f64(),
                },
            )
            .await?;
            self.service.verify_code_placement().await?;
            if self.control.is_cancelled() {
                return Err(ToolError::Denied(
                    "code cell cancelled before child dispatch".into(),
                ));
            }
            Ok::<(), ToolError>(())
        }
        .await;
        if let Err(error) = ready {
            self.record(
                "code.child.cancelled.v1",
                &context,
                json!({
                    "turn": self.run.turn, "call_id": child.call_id,
                    "name": child.name, "outcome": "not_executed"
                }),
            )?;
            return Err(error);
        }
        let span = tracing::info_span!(
            target:"colossus.gen_ai", "execute_tool",
            otel.name = %format_args!("execute_tool {}",child.name),
            otel.kind = "internal", otel.status_code=tracing::field::Empty,
            gen_ai.operation.name = "execute_tool", gen_ai.tool.name = %child.name,
            gen_ai.tool.call.id = %child.call_id, colossus.code.cell_id = %self.cell_id,
            colossus.code.child_ordinal = self.progress.ordinal
        );
        let publication = workspace.is_none() && matches!(&operation, ChildOperation::Write(_));
        // A withheld result must never invite a repeat of a write, command or
        // other external effect. Unrecognized children keep the terminal path.
        self.progress.may_have_effects |= !matches!(
            child.name.as_str(),
            "echo" | "filesystem.read" | "filesystem.list" | "filesystem.search"
        );
        let executed = async {
            let owner = || {
                self.service
                    .code_workspace
                    .as_deref()
                    .ok_or_else(|| invalid("workspace file transfer unavailable"))
            };
            let result = |receipt: Value| ToolResult {
                call_id: child.call_id.clone(),
                name: child.name.clone(),
                output: receipt.to_string(),
                exit_code: 0,
                images: Vec::new(),
            };
            match operation {
                ChildOperation::Tool | ChildOperation::Process { .. } => {
                    self.service
                        .executor
                        .execute(child.clone(), context.clone())
                        .await
                }
                ChildOperation::Read(slot) => {
                    let bytes = owner()?.read(&child, context.clone()).await?;
                    // The caller takes the private buffer only after journal and release succeed.
                    *slot = Some(bytes);
                    Ok(result(json!({"read":true})))
                }
                ChildOperation::Write(bytes) => {
                    let receipt = workspace::receipt(&bytes);
                    owner()?.write(&child, context.clone(), bytes).await?;
                    Ok(result(receipt))
                }
            }
        }
        .instrument(span.clone())
        .await;
        let outcome = match &executed {
            Ok(result) if result.exit_code == 0 => "success",
            Ok(_) => "failed",
            Err(error) => tool_error_code(error),
        };
        span.record(
            "otel.status_code",
            if outcome == "success" { "OK" } else { "ERROR" },
        );
        colossus_observability::record_tool(
            &child.name,
            started.elapsed().as_secs_f64(),
            (outcome != "success").then_some(outcome),
        );
        self.record("code.child.completed.v1", &context, json!({
            "turn": self.run.turn, "call_id": child.call_id, "name": child.name,
            "outcome": outcome, "exit_code": executed.as_ref().ok().map(|result| result.exit_code)
        }))?;
        if let Ok(result) = &executed {
            self.progress.settled_children += 1;
            let ordinal = self.progress.ordinal;
            if publication && result.exit_code == 0 {
                // The transfer owner produced this exact receipt from the authorized bytes.
                self.progress
                    .workspace_effects
                    .push(format!("#{ordinal} published {}", result.output));
            } else if let Some(target) = workspace {
                match child.name.as_str() {
                    "filesystem.write" if result.exit_code == 0 => {
                        let scope = if target == CodeWorkspaceTarget::Host {
                            "host"
                        } else {
                            "scratch"
                        };
                        self.progress
                            .workspace_effects
                            .push(format!("#{ordinal} {scope} write"));
                    }
                    "shell.run" => self
                        .progress
                        .workspace_effects
                        .push(format!("#{ordinal} command exited {}", result.exit_code)),
                    _ => {}
                }
            }
            self.capture_plan(result, &context).await?;
        }
        let safe_result = ToolResult {
            call_id: child.call_id,
            name: child.name,
            output: outcome.into(),
            exit_code: executed.as_ref().map_or(1, |result| result.exit_code),
            images: Vec::new(),
        };
        // A failure to release progress must never mask an unknown effect outcome.
        let observed = self
            .emit(
                &context,
                RunEvent::ToolCompleted {
                    turn: self.run.turn,
                    result: safe_result,
                    duration_seconds: started.elapsed().as_secs_f64(),
                    elapsed_seconds: self.run.started.elapsed().as_secs_f64(),
                },
            )
            .await;
        self.progress.denied_child = matches!(&executed, Err(ToolError::Denied(_)));
        let result = executed?;
        observed?;
        self.service.verify_code_placement().await?;
        let mut handles = Vec::new();
        for image in colossus_tools::released_tool_images(&result) {
            let handle = Uuid::now_v7().to_string();
            self.progress.images.push((handle.clone(), image));
            handles.push(handle);
        }
        // A successful external action remains successful even if its complete
        // result cannot cross the worker transport. Account for JSON escaping.
        if result.output.len() > 512 * 1024
            || serde_json::to_vec(&result.output).is_ok_and(|bytes| bytes.len() > 512 * 1024)
        {
            return Ok(
                json!({"output_omitted":true, "output_bytes":result.output.len(),
                "exit_code":result.exit_code,"images":handles}),
            );
        }
        Ok(json!({"output":result.output, "exit_code":result.exit_code, "images":handles}))
    }

    fn record(
        &mut self,
        kind: &str,
        context: &ExecutionContext,
        payload: Value,
    ) -> Result<(), ToolError> {
        self.service
            .append(
                self.run.stream_id,
                self.run.stream_version,
                kind,
                system_actor(),
                context,
                payload,
            )
            .map_err(|_| {
                ToolError::OutcomeUnknown(
                    "nested action settlement could not be durably recorded".into(),
                )
            })
    }

    async fn emit(&mut self, context: &ExecutionContext, event: RunEvent) -> Result<(), ToolError> {
        if let Some(observer) = self.run.observer.as_deref_mut() {
            let envelope = run_event_from_context(context, event)
                .map_err(|_| ToolError::Denied("invalid nested event context".into()))?;
            observer
                .observe(envelope)
                .await
                .map_err(|_| ToolError::Denied("nested action observer unavailable".into()))?;
        }
        Ok(())
    }

    async fn capture_plan(
        &mut self,
        result: &ToolResult,
        context: &ExecutionContext,
    ) -> Result<(), ToolError> {
        let Some(target) = self.run.plan_target else {
            return Ok(());
        };
        let required = match target {
            PlanDraftTarget::Create => "plan.create",
            PlanDraftTarget::Update { .. } => "plan.update",
        };
        if result.name != required || result.exit_code != 0 {
            return Ok(());
        }
        let plan: PlanRecord = serde_json::from_str(&result.output).map_err(|_| {
            ToolError::OutcomeUnknown("plan write returned an invalid record".into())
        })?;
        if !valid_plan_target(
            &plan,
            target,
            context.session_id.as_deref().unwrap_or_default(),
        ) {
            return Err(ToolError::OutcomeUnknown(
                "plan write returned a record outside the bound target".into(),
            ));
        }
        *self.run.written_plan = Some(plan.clone());
        self.record(
            "plan.written.v1",
            context,
            json!({"turn":self.run.turn,"plan_id":plan.id,"revision":plan.revision}),
        )?;
        self.emit(context, RunEvent::PlanWritten { plan }).await
    }
}

pub(super) fn valid_plan_target(
    plan: &PlanRecord,
    target: &PlanDraftTarget,
    session_id: &str,
) -> bool {
    plan.session_id == session_id
        && plan.status == colossus_contracts::PlanStatus::Draft
        && match target {
            PlanDraftTarget::Create => !plan.id.is_empty() && plan.revision == 1,
            PlanDraftTarget::Update { plan_id, revision } => {
                plan.id == *plan_id && plan.revision == revision.saturating_add(1)
            }
        }
}
