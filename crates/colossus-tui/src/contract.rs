use super::*;
use colossus_contracts::{
    ModelRoute, ProviderModelInfo, SavedTerminalModelRef, SessionRecoveryLink, TerminalModelCard,
    TerminalModelCardUpdate, TerminalModelProfile, TerminalModelTarget, WorkflowAgentOptions,
};

/// TUI startup and terminal-ownership failure.
#[derive(Debug, Error)]
pub enum TuiError {
    /// The host failed before or during an interactive operation.
    #[error("interactive host failed: {0}")]
    Host(String),
    /// Crossterm or Ratatui could not own or restore the terminal.
    #[error("terminal operation failed: {0}")]
    Terminal(#[from] io::Error),
    /// TUI launch requires an interactive stdin/stdout pair.
    #[error("the terminal UI requires interactive stdin and stdout")]
    NotInteractive,
}

/// Startup selection for a durable session.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct BootstrapRequest {
    /// Attach to this exact durable session.
    pub session_id: Option<String>,
    /// Attach to the newest durable session when no exact id was supplied.
    pub resume_latest: bool,
}

/// Terminal lifecycle point at which a host may load live skill completions.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SkillCompletionRefresh {
    /// Fill optional skill completions after the first terminal frame.
    Startup,
    /// Refresh the live catalog when another session pane opens.
    PaneOpened,
}

/// Cached stable footer data, refreshed only after relevant host mutations.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct FooterState {
    /// Configured model role.
    pub role: String,
    /// Resolved model/provider label.
    pub route: String,
    /// Host-local model selection revision for this conversation.
    pub model_revision: u64,
    /// Current used and maximum provider context tokens.
    pub context: Option<(u64, u64)>,
    /// Provider-reported counters for the latest direct run in this session.
    pub usage: Option<RunTokenUsage>,
    /// Canonical visible message count.
    pub message_count: u64,
    /// Short readiness or terminal run status.
    pub status: String,
    /// Active approval mode.
    pub approval_mode: String,
    /// Monotonic host-local mode revision; prevents delayed results from displaying
    /// an earlier permission mode after another session changes it.
    pub approval_mode_revision: u64,
}

/// Bounded status metadata for the active session and its workspace.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct SidebarSnapshot {
    /// Actionable tasks in this session; only titles and lifecycle state are retained.
    pub tasks: Vec<(String, colossus_contracts::TaskStatus)>,
    /// Total bounded open-task count, including rows omitted from the preview.
    pub open_task_count: usize,
    /// Active or blocked goal objectives and lifecycle states.
    pub goals: Vec<(String, colossus_contracts::GoalStatus)>,
    /// Total bounded active/blocked goal count.
    pub goal_count: usize,
    /// Retained memory identities in the workspace, including archived records.
    pub memory_count: Option<(usize, bool)>,
    /// Draft or approved plans in this session.
    pub plan_count: usize,
    /// Configured MCP names and local availability; this does not assert remote health.
    pub mcp_servers: Vec<(String, bool)>,
}

/// Fully bounded state needed before terminal ownership begins.
#[derive(Clone, Debug)]
pub struct InteractiveSnapshot {
    /// Exact active durable session.
    pub session_id: String,
    /// Whether this conversation has a canonical session record.
    pub session_saved: bool,
    /// Whether this process created the session during this bootstrap.
    pub fresh_session: bool,
    /// Canonical workspace selected for this terminal process.
    pub workspace: String,
    /// Effective sandbox profile shown as startup sandbox context. This is the
    /// profile only; it does not describe the effective execution backend.
    pub sandbox_profile: String,
    /// Newest bounded canonical transcript page.
    pub transcript: SessionMessagePage,
    /// Persisted rendering and editing preferences.
    pub preferences: TerminalPreferences,
    /// Newest encrypted submitted-input history in chronological order.
    pub history: Vec<String>,
    /// Commands, skills, and theme names eligible for completion.
    pub completions: Vec<String>,
    /// Cached stable footer state.
    pub footer: FooterState,
    /// Effective runtime security posture rendered as non-durable terminal state.
    pub security_posture: SecurityPostureReport,
    /// Direct-execution boundary that still requires this TUI session's acknowledgement.
    pub pending_sandbox_boundary_acknowledgement: Option<SandboxBoundaryMode>,
}

/// Request for one normal provider/tool turn.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct InteractiveRunRequest {
    /// Exact session or terminal-owned draft.
    pub session_id: String,
    /// Original submitted input, persisted only after the host admits the work.
    pub submitted_input: Option<String>,
    /// Host-confirmed model selection for the one message redirected by recovery.
    pub recovery_model: Option<RecoverySendModel>,
    /// Complete user prompt after local skill-mention parsing.
    pub prompt: String,
    /// Ordered verified encrypted image references queued for this submission.
    pub images: Vec<ModelImageReference>,
    /// Trusted execute or plan behavior selected by the terminal reducer.
    pub mode: AgentRunMode,
    /// Explicit skills activated by this prompt.
    pub explicit_skills: Vec<String>,
    /// Sticky skills active in the terminal.
    pub sticky_skills: Vec<String>,
    /// Include explicitly released provider response evidence on a failed turn.
    pub include_provider_response_diagnostics: bool,
}

/// Portable model selection from the conversation where the operator pressed Send.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct RecoverySendModel {
    /// Selected configured model and reasoning effort, or the runtime defaults.
    pub options: WorkflowAgentOptions,
    /// Selected durable model card, including its provider binding.
    pub saved_model: Option<SavedTerminalModelRef>,
}

/// The trusted host's recovery decision for a submitted Execute prompt.
pub enum SendPreparation {
    /// Continue in the selected conversation.
    Ready,
    /// Continue in the selected conversation after restoring a verified tool turn.
    Settled(SessionMessagePage),
    /// Show which saved settings prevent replay before the prompt enters a run.
    ReplaySetupReview {
        /// Safe diagnostics without exposing saved messages or credentials.
        change: colossus_contracts::ReplaySetupChange,
        /// Updated transcript, when an interrupted tool turn was just settled.
        transcript: Option<SessionMessagePage>,
    },
    /// Ask the operator how to proceed in the current linked conversation.
    ReviewRequired(SessionRecoveryLink),
    /// Install the linked conversation before running the submitted prompt.
    Linked {
        /// The exact continuation returned by the runtime.
        snapshot: Box<InteractiveSnapshot>,
        /// The selection to use for the redirected message.
        model: RecoverySendModel,
        /// Durable hold to present before the redirected message runs.
        review: Option<SessionRecoveryLink>,
    },
}

/// Process-local terminal behavior. This is intentionally not a persisted preference.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum InteractiveMode {
    /// Run normal agent turns with the configured execution authority.
    #[default]
    Execute,
    /// Create or refine durable plans with the structurally restricted Plan Mode.
    Plan,
    /// Run submitted questions through bounded, source-backed durable research.
    Research,
}

impl InteractiveMode {
    /// Stable label used in compact terminal chrome.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Execute => "execute",
            Self::Plan => "plan",
            Self::Research => "research",
        }
    }
}

/// Exact user-facing `/research` command grammar.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ResearchCommand {
    /// Toggle between Research and Execute modes.
    Toggle,
    /// Enter Research mode.
    On,
    /// Return to Execute mode.
    Off,
    /// Show process-local Research mode state.
    Status,
    /// List current-session durable research runs.
    List,
    /// Run one explicit research question without changing the active mode.
    Run {
        /// Bounded question text passed to the application host.
        question: String,
    },
}

/// Exact user-facing `/plan` command grammar.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PlanCommand {
    /// Toggle between Execute and Plan modes.
    Toggle,
    /// Enter Plan mode.
    On,
    /// Return to Execute mode without clearing the selected plan.
    Off,
    /// Show process-local mode and selection state.
    Status,
    /// Enter Plan mode and clear the selected plan without discarding it.
    New,
    /// List current-session plans.
    List,
    /// Select one same-session actionable plan.
    Use {
        /// Stable plan identifier supplied by the operator.
        plan_id: String,
    },
    /// Show an explicit plan or the current selection.
    Show {
        /// Optional explicit plan identifier; absent means the current selection.
        plan_id: Option<String>,
    },
    /// Approve the current selected draft.
    Approve,
    /// Discard the current selected draft or approved plan.
    Discard,
    /// Execute the selected approved plan, prompting when no strategy was supplied.
    Execute {
        /// Explicit direct or Goal Mode strategy, or `None` to open the picker.
        strategy: Option<PlanExecutionStrategy>,
    },
}

/// Fully resolved lifecycle operation passed to the application host.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PlanHostCommand {
    /// List current-session plans.
    List,
    /// Validate and select one exact plan.
    Use {
        /// Stable plan identifier supplied by the operator.
        plan_id: String,
    },
    /// Show one exact plan.
    Show {
        /// Stable plan identifier resolved by the terminal.
        plan_id: String,
    },
    /// Approve one exact optimistic draft revision.
    Approve {
        /// Stable selected plan identifier.
        plan_id: String,
        /// Expected canonical draft revision.
        revision: u64,
    },
    /// Discard one exact optimistic draft revision.
    Discard {
        /// Stable selected plan identifier.
        plan_id: String,
        /// Expected canonical draft revision.
        revision: u64,
    },
}

/// One parsed terminal command whose behavior belongs to the application host.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RuntimeCommand {
    /// Run an explicit user shell command without a provider turn.
    Shell {
        /// Exact shell source after the leading bang, retaining quoting and newlines.
        command: String,
    },
    /// A known slash command and its bounded original arguments.
    Known {
        /// Stable command name without the slash.
        name: String,
        /// Remaining command text after the name.
        arguments: String,
    },
    /// Inspect or change approval handling for subsequent interactive agent operations.
    Permissions(Option<InteractiveApprovalMode>),
    /// Typed plan lifecycle operation whose policy and persistence remain host-owned.
    Plan(PlanHostCommand),
}

impl RuntimeCommand {
    /// Whether the host can start new work in an unsaved terminal draft.
    pub fn starts_session_work(&self) -> bool {
        match self {
            Self::Shell { command } => {
                !command.trim().is_empty() && !command.contains('\0') && command.len() <= 64 * 1024
            }
            Self::Known { name, arguments } => match name.as_str() {
                "goal" => {
                    !arguments.trim().is_empty()
                        && arguments.trim() != "resume"
                        && !arguments.starts_with("resume ")
                }
                "research" => !matches!(arguments.trim(), "" | "list"),
                _ => false,
            },
            _ => false,
        }
    }
}

/// Process-local handling for policy decisions that require operator approval.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum InteractiveApprovalMode {
    /// Deny approval obligations without prompting.
    Deny,
    /// Ask the operator for each approval obligation.
    Ask,
    /// Automatically approve eligible low-risk effects after model review and ask otherwise.
    RiskAuto,
    /// Satisfy approval obligations automatically without expanding policy permissions.
    FullAccess,
}

impl InteractiveApprovalMode {
    /// Stable command-line spelling shared with `--approval-mode`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Deny => "deny",
            Self::Ask => "ask",
            Self::RiskAuto => "risk-auto",
            Self::FullAccess => "full-access",
        }
    }
}

/// One terminal-local command.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum LocalCommand {
    /// Close the TUI while idle.
    Exit,
    /// Show stateful interactive help.
    Help,
    /// Browse and select terminal model profiles and provider discoveries.
    ModelPicker,
    /// Show current terminal preferences.
    Preferences,
    /// Persist the current terminal preferences.
    SavePreferences,
    /// Restore and persist default terminal preferences.
    ResetPreferences,
    /// Enable or disable in-run provider response diagnostics for this TUI process.
    ProviderDiagnostics(bool),
    /// Import one workspace-relative or absolute image path into encrypted artifacts.
    Attach(String),
    /// List pending image inputs.
    Attachments,
    /// Remove one pending image or the complete queue.
    Detach(AttachmentDetach),
}

/// Pending-image removal requested by `/detach`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AttachmentDetach {
    /// One-based pending image index.
    Index(usize),
    /// Every pending image.
    All,
}

/// Result of parsing a submitted interactive line.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum InteractiveCommand {
    /// Empty input has no effect.
    Empty,
    /// Interface-only behavior.
    Local(LocalCommand),
    /// Application behavior executed by the host.
    Runtime(RuntimeCommand),
    /// Typed terminal plan workflow command.
    Plan(PlanCommand),
    /// Typed terminal research workflow command.
    Research(ResearchCommand),
    /// Known command with invalid bounded syntax.
    Invalid(String),
    /// Normal model turn.
    Turn(String),
}

pub(super) fn normalized_interactive_input(input: &str) -> &str {
    let input = input.trim_start();
    if input.starts_with('!') {
        // Trailing whitespace can be shell syntax, including an escaped space.
        input
    } else {
        input.trim_end()
    }
}

/// Parse terminal input once for both embedded and worker-backed hosts.
pub fn parse_interactive_command(input: &str) -> InteractiveCommand {
    let input = normalized_interactive_input(input);
    if input.is_empty() {
        return InteractiveCommand::Empty;
    }
    if let Some(command) = input.strip_prefix('!') {
        let command = command.trim_start();
        if command.is_empty() {
            return InteractiveCommand::Invalid("Usage: !command (for example, !pwd)".into());
        }
        if command.contains('\0') || command.len() > 64 * 1024 {
            return InteractiveCommand::Invalid(
                "Shell commands must be at most 64 KiB and contain no NUL bytes.".into(),
            );
        }
        return InteractiveCommand::Runtime(RuntimeCommand::Shell {
            command: command.into(),
        });
    }
    match input {
        "/exit" | "/quit" => InteractiveCommand::Local(LocalCommand::Exit),
        "/help" => InteractiveCommand::Local(LocalCommand::Help),
        "/tui" | "/tui prefs" => InteractiveCommand::Local(LocalCommand::Preferences),
        "/tui save" => InteractiveCommand::Local(LocalCommand::SavePreferences),
        "/tui reset" => InteractiveCommand::Local(LocalCommand::ResetPreferences),
        "/provider diagnostics on" => {
            InteractiveCommand::Local(LocalCommand::ProviderDiagnostics(true))
        }
        "/provider diagnostics off" => {
            InteractiveCommand::Local(LocalCommand::ProviderDiagnostics(false))
        }
        "/attachments" => InteractiveCommand::Local(LocalCommand::Attachments),
        command
            if command.strip_prefix("/attach").is_some_and(|rest| {
                rest.is_empty() || rest.chars().next().is_some_and(char::is_whitespace)
            }) =>
        {
            parse_attach_command(command)
        }
        command
            if command.strip_prefix("/detach").is_some_and(|rest| {
                rest.is_empty() || rest.chars().next().is_some_and(char::is_whitespace)
            }) =>
        {
            parse_detach_command(command)
        }
        command
            if command.strip_prefix("/permissions").is_some_and(|rest| {
                rest.is_empty() || rest.chars().next().is_some_and(char::is_whitespace)
            }) =>
        {
            parse_permissions_command(command)
        }
        command
            if command.strip_prefix("/plan").is_some_and(|rest| {
                rest.is_empty() || rest.chars().next().is_some_and(char::is_whitespace)
            }) =>
        {
            parse_plan_command(command)
        }
        command
            if command.strip_prefix("/research").is_some_and(|rest| {
                rest.is_empty() || rest.chars().next().is_some_and(char::is_whitespace)
            }) =>
        {
            parse_research_command(command)
        }
        command if command.starts_with('/') => {
            let command = command.trim_start_matches('/');
            let (name, arguments) = command.split_once(' ').unwrap_or((command, ""));
            let arguments = arguments.trim();
            if matches!(name, "model" | "models") && arguments.is_empty() {
                return InteractiveCommand::Local(LocalCommand::ModelPicker);
            }
            if name == "export" {
                return InteractiveCommand::Runtime(RuntimeCommand::Known {
                    name: "session".into(),
                    arguments: format!("export {arguments}").trim_end().into(),
                });
            }
            InteractiveCommand::Runtime(RuntimeCommand::Known {
                name: name.to_owned(),
                arguments: arguments.to_owned(),
            })
        }
        prompt => InteractiveCommand::Turn(prompt.to_owned()),
    }
}

fn parse_attach_command(input: &str) -> InteractiveCommand {
    let raw = input.strip_prefix("/attach").unwrap_or_default().trim();
    if raw.is_empty() {
        return InteractiveCommand::Invalid("Usage: /attach PATH".into());
    }
    let double_quoted = raw.starts_with('"') || raw.ends_with('"');
    let single_quoted = raw.starts_with('\'') || raw.ends_with('\'');
    if (double_quoted && !(raw.starts_with('"') && raw.ends_with('"')))
        || (single_quoted && !(raw.starts_with('\'') && raw.ends_with('\'')))
    {
        return InteractiveCommand::Invalid("Usage: /attach PATH".into());
    }
    let path = if double_quoted || single_quoted {
        raw.get(1..raw.len().saturating_sub(1)).unwrap_or_default()
    } else {
        raw
    };
    if path.is_empty() || path.chars().any(char::is_control) {
        return InteractiveCommand::Invalid("Usage: /attach PATH".into());
    }
    InteractiveCommand::Local(LocalCommand::Attach(path.into()))
}

fn parse_detach_command(input: &str) -> InteractiveCommand {
    let raw = input.strip_prefix("/detach").unwrap_or_default().trim();
    if raw == "all" {
        return InteractiveCommand::Local(LocalCommand::Detach(AttachmentDetach::All));
    }
    match raw.parse::<usize>() {
        Ok(index) if index > 0 => {
            InteractiveCommand::Local(LocalCommand::Detach(AttachmentDetach::Index(index)))
        }
        _ => InteractiveCommand::Invalid("Usage: /detach INDEX|all".into()),
    }
}

fn parse_permissions_command(input: &str) -> InteractiveCommand {
    let mut words = input.split_whitespace();
    let command = words.next();
    debug_assert_eq!(command, Some("/permissions"));
    let mode = match words.next() {
        None => None,
        Some("deny") => Some(InteractiveApprovalMode::Deny),
        Some("ask") => Some(InteractiveApprovalMode::Ask),
        Some("risk-auto") => Some(InteractiveApprovalMode::RiskAuto),
        Some("full-access") => Some(InteractiveApprovalMode::FullAccess),
        Some(_) => {
            return InteractiveCommand::Invalid(
                "Usage: /permissions [deny|ask|risk-auto|full-access]".into(),
            );
        }
    };
    if words.next().is_some() {
        return InteractiveCommand::Invalid(
            "Usage: /permissions [deny|ask|risk-auto|full-access]".into(),
        );
    }
    InteractiveCommand::Runtime(RuntimeCommand::Permissions(mode))
}

fn parse_research_command(input: &str) -> InteractiveCommand {
    let arguments = input
        .strip_prefix("/research")
        .expect("research prefix checked")
        .trim();
    let command = match arguments {
        "" => ResearchCommand::Toggle,
        "on" => ResearchCommand::On,
        "off" => ResearchCommand::Off,
        "status" => ResearchCommand::Status,
        "list" => ResearchCommand::List,
        question => ResearchCommand::Run {
            question: question.to_owned(),
        },
    };
    InteractiveCommand::Research(command)
}

pub(crate) const DEFAULT_GOAL_ITERATIONS: u16 = 5;
const MAX_GOAL_ITERATIONS: u16 = 50;

fn parse_plan_command(input: &str) -> InteractiveCommand {
    let mut words = input.split_whitespace();
    let command = words.next();
    debug_assert_eq!(command, Some("/plan"));
    let subcommand = words.next();
    let parsed = match subcommand {
        None => Some(PlanCommand::Toggle),
        Some("on") if words.next().is_none() => Some(PlanCommand::On),
        Some("off") if words.next().is_none() => Some(PlanCommand::Off),
        Some("status") if words.next().is_none() => Some(PlanCommand::Status),
        Some("new") if words.next().is_none() => Some(PlanCommand::New),
        Some("list") if words.next().is_none() => Some(PlanCommand::List),
        Some("use") => {
            let plan_id = words.next();
            if let Some(plan_id) = plan_id
                && words.next().is_none()
            {
                Some(PlanCommand::Use {
                    plan_id: plan_id.to_owned(),
                })
            } else {
                return InteractiveCommand::Invalid("Usage: /plan use PLAN_ID".into());
            }
        }
        Some("show") => {
            let plan_id = words.next().map(str::to_owned);
            if words.next().is_none() {
                Some(PlanCommand::Show { plan_id })
            } else {
                return InteractiveCommand::Invalid("Usage: /plan show [PLAN_ID]".into());
            }
        }
        Some("approve") if words.next().is_none() => Some(PlanCommand::Approve),
        Some("discard") if words.next().is_none() => Some(PlanCommand::Discard),
        Some("execute") => match words.next() {
            None => Some(PlanCommand::Execute { strategy: None }),
            Some("direct") if words.next().is_none() => Some(PlanCommand::Execute {
                strategy: Some(PlanExecutionStrategy::Direct),
            }),
            Some("goal") => {
                let iterations = match words.next() {
                    None => DEFAULT_GOAL_ITERATIONS,
                    Some(value) => match value.parse::<u16>() {
                        Ok(value @ 1..=MAX_GOAL_ITERATIONS) => value,
                        _ => {
                            return InteractiveCommand::Invalid(
                                "Goal iterations must be between 1 and 50.".into(),
                            );
                        }
                    },
                };
                if words.next().is_some() {
                    return InteractiveCommand::Invalid(
                        "Usage: /plan execute [direct|goal [ITERATIONS]]".into(),
                    );
                }
                Some(PlanCommand::Execute {
                    strategy: Some(PlanExecutionStrategy::Goal {
                        max_iterations: iterations,
                    }),
                })
            }
            _ => {
                return InteractiveCommand::Invalid(
                    "Usage: /plan execute [direct|goal [ITERATIONS]]".into(),
                );
            }
        },
        _ => None,
    };
    parsed.map_or_else(
        || {
            InteractiveCommand::Invalid(
                "Usage: /plan [on|off|status|new|list|use|show|approve|discard|execute]".into(),
            )
        },
        InteractiveCommand::Plan,
    )
}

/// Process-local selected-plan change returned by a trusted host operation.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub enum PlanSelectionUpdate {
    /// Leave the current selected plan unchanged.
    #[default]
    Unchanged,
    /// Replace the selection with this canonical plan record.
    Set(Box<PlanRecord>),
    /// Select this canonical plan and enter Plan mode after a successful `/plan use`.
    Use(Box<PlanRecord>),
    /// Clear the selection.
    Clear,
}

/// Result of one host-owned interactive command.
#[derive(Clone, Debug)]
pub struct HostCommandResult {
    /// Human presentation to append to the transcript.
    pub document: PresentationDocument,
    /// Open recovery effect review when this result belongs to the linked conversation.
    pub recovery_review: Option<SessionRecoveryLink>,
    /// New active session, newest page, and direct-execution boundary status after a switch.
    pub session: Option<(String, SessionMessagePage, Option<SandboxBoundaryMode>)>,
    /// Updated preferences when the command changed presentation state.
    pub preferences: Option<TerminalPreferences>,
    /// Updated completion catalog when host state changed.
    pub completions: Option<Vec<String>>,
    /// Updated sticky declarative skills when changed by a command.
    pub sticky_skills: Option<Vec<String>>,
    /// Updated cached footer only when relevant state changed.
    pub footer: Option<FooterState>,
    /// Canonical selected-plan update produced by the host operation.
    pub plan_selection: PlanSelectionUpdate,
    /// Whether the FIFO may continue after applying this command result.
    pub continue_queue: bool,
    /// Clear visible transcript entries after a local clear command.
    pub clear_transcript: bool,
}

impl HostCommandResult {
    /// Create a transcript-only command result.
    pub fn document(document: PresentationDocument) -> Self {
        Self {
            document,
            recovery_review: None,
            session: None,
            preferences: None,
            completions: None,
            sticky_skills: None,
            footer: None,
            plan_selection: PlanSelectionUpdate::Unchanged,
            continue_queue: true,
            clear_transcript: false,
        }
    }
}

/// Controlled run outcome plus its post-run cached footer refresh.
#[derive(Clone, Debug)]
pub struct HostRunResult {
    /// Durable success or cooperative cancellation evidence.
    pub outcome: AgentRunOutcome,
    /// Footer state refreshed after the run reached a terminal state.
    pub footer: FooterState,
    /// Canonical plan created or refined by this run, when any.
    pub plan_selection: PlanSelectionUpdate,
}

/// Controlled request to consume one selected approved plan.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct InteractivePlanExecutionRequest {
    /// Exact durable session.
    pub session_id: String,
    /// Stable selected plan identity.
    pub plan_id: String,
    /// Exact optimistic lifecycle revision selected by the operator.
    pub revision: u64,
    /// Explicit direct or bounded Goal Mode handoff.
    pub strategy: PlanExecutionStrategy,
}

/// Terminal disposition of one controlled approved-plan handoff.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum HostPlanExecutionOutcome {
    /// Cancellation won before consumption; Plan mode and selection remain active.
    CancelledBeforeStart,
    /// The operation failed and durable readback proved the approved plan was not consumed.
    FailedBeforeConsumption(String),
    /// The selected execution strategy completed normally.
    Completed,
    /// The operator cooperatively cancelled after consumption.
    CancelledAfterConsumption,
    /// Execution failed after consumption; the bounded message is safe to display.
    FailedAfterConsumption(String),
    /// Consumption is durable, but the connection closed before terminal evidence arrived.
    ConsumedOutcomeUnknown(String),
    /// The connection or durable readback failed, so consumption could not be determined.
    OutcomeUnknown(String),
}

/// Controlled plan execution result with explicit pre/post-consumption semantics.
#[derive(Clone, Debug)]
pub struct HostPlanExecutionResult {
    /// Canonical approved or consumed plan returned by the application service.
    pub plan: PlanRecord,
    /// Human presentation for the direct run or Goal Mode result.
    pub document: PresentationDocument,
    /// Terminal completion, cancellation, or post-consumption failure.
    pub outcome: HostPlanExecutionOutcome,
    /// Footer state refreshed after the operation reached a terminal state.
    pub footer: FooterState,
    /// Canonical selection update (`Set` before consumption, otherwise `Clear`).
    pub plan_selection: PlanSelectionUpdate,
}

/// One-use response returned from an approval or `user.ask` overlay.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PromptResponse {
    /// Operator supplied a bounded answer.
    Answer(String),
    /// Operator cancelled or submitted a blank answer.
    Cancelled,
}

/// One recent visible message rendered in a session-browser preview.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct InteractiveSessionBrowserMessage {
    /// Human or assistant provenance used for the preview label and style.
    pub role: ModelMessageRole,
    /// Bounded, presentation-safe message text.
    pub content: String,
}

/// One resumable session plus its bounded recent-conversation preview.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct InteractiveSessionBrowserEntry {
    /// Canonical durable session metadata.
    pub summary: SessionSummary,
    /// Recent user and assistant messages in chronological order.
    pub recent_messages: Vec<InteractiveSessionBrowserMessage>,
}

/// Focus-taking master-detail browser used by `/resume`.
pub struct InteractiveSessionBrowser {
    /// Exact session attached to the current TUI.
    pub current_session_id: String,
    /// Recent non-empty sessions, newest first, including the active session.
    pub sessions: Vec<InteractiveSessionBrowserEntry>,
    /// One-use channel returning the selected durable session ID.
    pub response: oneshot::Sender<PromptResponse>,
}

/// One selectable terminal theme and the exact preferences used for its preview.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct InteractiveThemePickerEntry {
    /// Stable built-in or custom theme identity.
    pub name: String,
    /// Process-local preview preferences; no durable write has occurred yet.
    pub preferences: TerminalPreferences,
}

/// Focus-taking theme browser with reversible live previews.
pub struct InteractiveThemePicker {
    /// Theme active when the picker opened.
    pub current_theme: String,
    /// Bounded built-in and custom themes in display order.
    pub themes: Vec<InteractiveThemePickerEntry>,
    /// One-use channel returning the selected theme identity.
    pub response: oneshot::Sender<PromptResponse>,
}

/// Presentation and interaction class for one focus-taking prompt.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum InteractivePromptKind {
    /// Policy requires a request-bound effect approval.
    Approval,
    /// The active session requires explicit acceptance of a direct-execution boundary.
    SandboxBoundaryAcknowledgement,
    /// A tool needs bounded operator input but grants no effect authority.
    UserInput,
    /// A local interface picker such as session or plan selection.
    Choice,
    /// Searchable configured-model or reasoning picker, with no execution authority.
    ModelSelection,
}

impl InteractivePromptKind {
    pub(crate) const fn uses_decision_dock(self) -> bool {
        matches!(self, Self::Approval | Self::SandboxBoundaryAcknowledgement)
    }
}

/// Focus-taking prompt sent by the trusted runtime bridge to the TUI.
pub struct InteractivePrompt {
    /// One-use prompt identity bound by the host to the connection and run.
    pub id: String,
    /// Typed presentation and interaction behavior.
    pub kind: InteractivePromptKind,
    /// Short overlay title.
    pub title: String,
    /// Policy-released prompt details.
    pub document: PresentationDocument,
    /// Optional exact choices.
    pub choices: Vec<String>,
    /// Choice highlighted when the prompt opens; `None` preserves blank-submit cancellation.
    pub initial_choice: Option<usize>,
    /// Whether an answer outside the exact choices is allowed.
    pub allow_free_form: bool,
    /// One-use response channel. Dropping it fails closed.
    pub response: oneshot::Sender<PromptResponse>,
}

/// Typed background event consumed by the sole terminal owner.
pub enum HostEvent {
    /// Recovery preparation completed before the submitted prompt entered a run.
    SendPrepared {
        /// Original prompt and its attachments, still owned by the originating tab.
        request: Box<InteractiveRunRequest>,
        /// Stop signal of the exact operation that requested preparation.
        control: RunControl,
        /// Trusted recovery decision or a failure before dispatch.
        result: Result<SendPreparation, String>,
    },
    /// User activity materialized the exact local conversation.
    SessionSaved {
        /// The stable draft identifier now backed by a canonical session.
        session_id: String,
    },
    /// Optional auxiliary text, fenced to its completed source generation.
    NextPrompt {
        /// Selected canonical session when generation began.
        session_id: String,
        /// Editor-local completed-source generation fence.
        generation: u64,
        /// Bounded optional editable prompt; never a submitted command.
        text: Option<String>,
        /// Separate provider-reported auxiliary usage, when available.
        auxiliary_tokens: Option<u64>,
    },
    /// Metadata-only status refresh, fenced to the requested session selection.
    Sidebar {
        /// Exact selected session when the read began.
        session_id: String,
        /// Selection epoch, including leaving and revisiting the same session.
        session_epoch: u64,
        /// Optional snapshot for hosts supporting the status panel.
        result: Result<Option<SidebarSnapshot>, String>,
    },
    /// Result from the catalog picker that originated an asynchronous request.
    ModelCatalogUpdated {
        /// Exact conversation that requested the update.
        session_id: String,
        /// Picker lifetime identifier within the originating terminal session.
        generation: u64,
        /// Normalized data or an acknowledged model selection.
        update: ModelCatalogUpdate,
    },
    /// Device-local recording result, isolated by recording generation.
    Dictation {
        /// Identity of the local draft's recording generation.
        generation: u64,
        /// Control completion, or a periodic drain.
        action: Option<crate::DictationAction>,
        /// Bounded transcript and meter updates.
        result: Result<Vec<crate::DictationUpdate>, String>,
    },
    /// An explicit device-local settings command completed.
    DictationSettings(Result<String, String>),
    /// Ordered policy-released agent runtime event.
    Run(RunEventEnvelope),
    /// Bounded durable child-agent refresh, fenced to its requested session.
    Subagents {
        /// Session selected when the refresh began.
        session_id: String,
        /// Live-update revision observed before starting the read.
        revision: u64,
        /// Selection epoch, including leaving and revisiting the same session.
        session_epoch: u64,
        /// Canonical jobs, or a non-fatal refresh failure.
        result: Result<Vec<SubagentJob>, String>,
    },
    /// Policy-released informational notice that does not take focus.
    Notice(PresentationDocument),
    /// A trusted bridge needs focused operator input.
    Prompt(InteractivePrompt),
    /// A prompt whose operation may have been cancelled while the event was in transit.
    ControlledPrompt {
        /// Focus-taking, one-use operator request.
        request: InteractivePrompt,
        /// Cancellation signal of the operation that owns the request.
        control: RunControl,
    },
    /// The host prepared a searchable master-detail session browser.
    SessionBrowser(InteractiveSessionBrowser),
    /// The host prepared a searchable theme browser with exact live previews.
    ThemePicker(InteractiveThemePicker),
    /// Plugin management updated the workspace's completion inventory.
    SkillCompletionsChanged,
    /// The current operation reached a terminal result.
    OperationFinished(Box<Result<OperationResult, String>>),
    /// Non-fatal history persistence failed after the requested operation began.
    HistoryWarning(String),
    /// An asynchronously requested older transcript page completed.
    OlderPage {
        /// Exclusive sequence bound captured when the request began.
        before_sequence: u64,
        /// Transcript epoch captured when the request began.
        transcript_epoch: u64,
        /// The bounded page or its read error.
        result: Result<SessionMessagePage, String>,
    },
    /// Active-session direct-execution acknowledgement reached a terminal result.
    SandboxBoundaryAcknowledgement(Result<Option<SandboxBoundaryMode>, String>),
    /// A requested encrypted image import completed.
    AttachmentFinished(Result<ModelImageReference, String>),
    /// An authorized visible image finished background retrieval and decoding.
    PreviewFinished {
        /// Metadata-only cache identity.
        image: ModelImageReference,
        /// Decoded pixels or a bounded failure without exact bytes.
        result: Result<Box<image::DynamicImage>, String>,
    },
}

/// Optional one-shot source of a policy-released startup notice.
#[async_trait]
pub trait BackgroundNoticeProvider: Send + Sync {
    /// Resolve one informational notice without delaying interactive startup.
    async fn notice(&self) -> Option<PresentationDocument>;
}

/// Optional observer of the active terminal session's user-facing lifecycle.
pub trait InteractiveLifecycleObserver: Send + Sync {
    /// Report the selected durable session ID (empty for an unsaved draft) and
    /// whether the terminal is working or waiting for an operator decision.
    /// Neither state includes transcript content.
    fn observe(&self, session_id: &str, working: bool, blocked: bool, approval_mode: &str);
}

/// Terminal result of one serialized background operation.
pub enum OperationResult {
    /// Application command completed.
    Command(HostCommandResult),
    /// Model run completed or was cooperatively cancelled.
    Run(HostRunResult),
    /// Approved-plan execution reached a post-consumption terminal state.
    PlanExecution(HostPlanExecutionResult),
}

/// Embedded and worker-backed application boundary consumed by the TUI.
#[async_trait]
pub trait InteractiveHost: Send + Sync {
    /// Read configured models and provider names without upstream requests.
    async fn model_catalog_overview(
        &self,
        _session_id: &str,
    ) -> Result<InteractiveModelCatalog, String> {
        Err("Model browsing is unavailable in this host.".into())
    }

    /// Load one configured provider's normalized catalog.
    async fn provider_model_catalog(
        &self,
        _provider: &str,
        _refresh: bool,
    ) -> Result<Vec<ProviderModelInfo>, String> {
        Err("Provider model catalogs are unavailable in this host.".into())
    }

    /// Read one editable model card and its saved overrides without probing the provider.
    async fn terminal_model_card(
        &self,
        _target: TerminalModelTarget,
    ) -> Result<TerminalModelCard, String> {
        Err("Model card editing is unavailable in this host.".into())
    }

    /// Drain in-process catalog effects before their runtime shuts down.
    async fn finish_model_catalog_reads(&self) {}

    /// Apply the chosen route to the next turn in this conversation.
    async fn select_catalog_model(
        &self,
        _session_id: &str,
        _selection: ModelCatalogSelection,
        _events: mpsc::Sender<HostEvent>,
        _control: RunControl,
    ) -> Result<ModelCatalogApplied, String> {
        Err("Model selection is unavailable in this host.".into())
    }

    /// Explicit opt-in auxiliary model request; never appends a conversation turn.
    async fn predict_next_prompt(
        &self,
        _session_id: &str,
        _run_id: &str,
        _role: &str,
        _model_profile: &str,
    ) -> Result<(Option<String>, Option<u64>), String> {
        Ok((None, None))
    }
    /// Read the current canonical terminal presentation profile without opening a session.
    async fn presentation_preferences(&self) -> Result<TerminalPreferences, String> {
        Err("Canonical terminal preferences are unavailable in this host.".into())
    }

    /// Save a local support report after the operator supplies a destination.
    /// The host reads cached diagnostics, honors cooperative cancellation before publication,
    /// and replaces an existing report only when explicitly requested.
    async fn save_support_report(
        &self,
        _output: std::path::PathBuf,
        _replace: bool,
        _control: RunControl,
    ) -> Result<(), String> {
        Err(crate::support_report::UNAVAILABLE.into())
    }

    /// Resolve session, transcript, preferences, history, completions, and footer.
    async fn bootstrap(&self, request: BootstrapRequest) -> Result<InteractiveSnapshot, String>;

    /// Reconcile a saved conversation for an explicit Execute Send before admitting the prompt.
    async fn prepare_send(
        &self,
        _request: &InteractiveRunRequest,
    ) -> Result<SendPreparation, String> {
        Ok(SendPreparation::Ready)
    }

    /// Whether to refresh skill suggestions in the background at this open boundary.
    fn refreshes_skill_completions(&self, _refresh: SkillCompletionRefresh) -> bool {
        false
    }

    /// Read current, workspace-scoped skill IDs for completion only.
    /// An absent result retains the current suggestions.
    async fn skill_completion_ids(&self) -> Result<Option<Vec<String>>, String> {
        Ok(None)
    }

    /// Discover at most 100 durable conversations in this host's workspace.
    /// This read does not attach to a session or start any model work.
    async fn sessions(&self) -> Result<Vec<SessionSummary>, String> {
        Ok(Vec::new())
    }

    /// Discover at most 100 conversations in one canonical archival view.
    async fn session_catalog(&self, archived: bool) -> Result<Vec<SessionSummary>, String> {
        if archived {
            Ok(Vec::new())
        } else {
            self.sessions().await
        }
    }

    /// Read up to eight bounded visible user/assistant messages without attaching a run.
    async fn preview_session(
        &self,
        _session_id: &str,
    ) -> Result<Vec<InteractiveSessionBrowserMessage>, String> {
        Ok(Vec::new())
    }

    /// Persist canonical archive/restore state. The host must reject active sessions.
    async fn set_session_archived(&self, _session_id: &str, _archived: bool) -> Result<(), String> {
        Err("Session archival is unavailable in this host.".into())
    }

    /// Forget local state for an unused draft without modifying saved sessions.
    fn close_session_draft(&self, _session_id: &str) -> Result<(), String> {
        Ok(())
    }

    /// Read at most 100 durable child jobs for this session, including terminal history.
    /// Hosts without child-agent discovery may retain the empty default.
    async fn subagents(&self, _session_id: &str) -> Result<Vec<SubagentJob>, String> {
        Ok(Vec::new())
    }

    /// Read the newest bounded page for a listed child without attaching a run
    /// or opening a writable conversation.
    async fn subagent_messages(
        &self,
        _child_session_id: &str,
    ) -> Result<SessionMessagePage, String> {
        Err("Child transcripts are unavailable in this host.".into())
    }

    /// Read bounded task, goal, memory-count and MCP configuration metadata.
    /// This must not resolve credentials, connect to MCP, or load memory payloads.
    async fn sidebar_status(&self, _session_id: &str) -> Result<Option<SidebarSnapshot>, String> {
        Ok(None)
    }

    /// Read only bounded task, goal and plan metadata for a selected session.
    /// Native hosts avoid unrelated MCP catalog and memory work on this path.
    async fn session_work_status(
        &self,
        session_id: &str,
    ) -> Result<Option<SidebarSnapshot>, String> {
        self.sidebar_status(session_id).await
    }

    /// Prompt for and acknowledge one direct-execution boundary for the active TUI session.
    async fn acknowledge_sandbox_boundary(
        &self,
        session_id: &str,
        mode: SandboxBoundaryMode,
        events: mpsc::Sender<HostEvent>,
    ) -> Result<bool, String>;

    /// Import and validate one path as an encrypted pending run-input image.
    async fn attach_image(&self, _path: &str) -> Result<ModelImageReference, String> {
        Err("image attachments are unavailable for this host".into())
    }

    /// Lazily retrieve authorized exact image bytes for a visible terminal preview.
    async fn preview_image(&self, _image: &ModelImageReference) -> Result<Vec<u8>, String> {
        Err("image previews are unavailable for this host".into())
    }

    /// Execute one typed application command without writing to the terminal.
    async fn execute_command(
        &self,
        command: RuntimeCommand,
        session_id: &str,
        sticky_skills: &[String],
        submitted_input: Option<String>,
        events: mpsc::Sender<HostEvent>,
        control: RunControl,
    ) -> Result<HostCommandResult, String>;

    /// Execute one controlled model turn and emit ordered policy-released events.
    async fn run_turn(
        &self,
        request: InteractiveRunRequest,
        events: mpsc::Sender<HostEvent>,
        control: RunControl,
    ) -> Result<HostRunResult, String>;

    /// Consume and execute one selected approved plan under a controlled channel.
    async fn run_plan_execution(
        &self,
        request: InteractivePlanExecutionRequest,
        events: mpsc::Sender<HostEvent>,
        control: RunControl,
    ) -> Result<HostPlanExecutionResult, String>;

    /// Persist one submitted input through the encrypted presentation repository.
    async fn append_history(
        &self,
        session_id: &str,
        entry: String,
        events: mpsc::Sender<HostEvent>,
    ) -> Result<(), String>;

    /// Persist a terminal preference snapshot and return the committed preferences.
    /// Hosts preserve a fresh canonical Model opt-out: an older UI snapshot cannot
    /// enable paid predictions. Use the explicit suggestions command to opt in.
    async fn save_preferences(
        &self,
        session_id: &str,
        preferences: TerminalPreferences,
        events: mpsc::Sender<HostEvent>,
        control: RunControl,
    ) -> Result<TerminalPreferences, String>;

    /// Load the next older bounded transcript page.
    async fn older_messages(
        &self,
        session_id: &str,
        before_sequence: u64,
    ) -> Result<SessionMessagePage, String>;
}

/// Local model choices and catalog-capable connections for one browser.
#[derive(Default)]
pub struct InteractiveModelCatalog {
    /// Exact configured model profiles released by the local host.
    pub configured: Vec<ModelRoute>,
    /// Configured provider profile names with a catalog endpoint.
    pub providers: Vec<String>,
    /// Current-binding saved model cards, including offline discoveries.
    pub saved: Vec<TerminalModelCard>,
    /// Whether this host can read and save durable cards.
    pub supports_model_cards: bool,
    /// Named configuration currently selected, if any.
    pub selected_profile: Option<String>,
    /// Discovered model settings applied for this conversation, if any.
    pub selected_terminal_model: Option<TerminalModelProfile>,
    /// Saved card currently selected for this conversation, if any.
    pub selected_saved_model: Option<SavedTerminalModelRef>,
}

/// Typed, explicit selection from the terminal catalog.
pub enum ModelCatalogSelection {
    /// Restore the configured role route.
    RoleDefault,
    /// Use one existing named profile.
    Configured(String),
    /// Use one configured provider's discovered model with operator-edited limits.
    Discovered(TerminalModelProfile),
    /// Use the current settings of a saved card.
    Saved(SavedTerminalModelRef),
    /// Persist the edited settings and select the validated route for the next turn.
    SaveCard(TerminalModelCardUpdate),
}

/// Validated next-turn model metadata for updating the terminal footer.
pub struct ModelCatalogApplied {
    /// Resolved role.
    pub role: String,
    /// User-visible model and provider label.
    pub route: String,
    /// Available input tokens after the output reserve.
    pub input_budget_tokens: u64,
    /// Host-local model selection revision.
    pub revision: u64,
}

/// Asynchronous update to an open model catalog browser.
pub enum ModelCatalogUpdate {
    /// Local snapshot before any provider discovery.
    Overview(Result<InteractiveModelCatalog, String>),
    /// One provider's independently completed catalog request.
    Provider {
        /// Exact configured provider requested by the operator.
        profile: String,
        /// Released provider models or a provider-local failure.
        result: Result<Vec<ProviderModelInfo>, String>,
    },
    /// One model card finished loading for the current editor.
    Card {
        /// Browser-local attempt identity, advanced on each new editor read.
        request: u64,
        /// Binding-checked defaults and overrides, or a load error.
        result: Result<Box<TerminalModelCard>, String>,
    },
    /// The host finished applying the explicit next-turn model choice.
    Applied(Result<ModelCatalogApplied, String>),
}

/// Terminal viewport selection.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum ScreenMode {
    /// Dynamic inline viewport with finalized output in native terminal scrollback.
    Inline,
    /// Full alternate screen with an application-owned transcript viewport (default).
    #[default]
    Alternate,
}

/// User-visible TUI startup options.
#[derive(Clone, Default)]
pub struct TuiOptions {
    /// Optional microphone adapter for this terminal machine.
    pub dictation: Option<Arc<dyn crate::LocalDictation>>,
    /// Durable session selection.
    pub bootstrap: BootstrapRequest,
    /// Explicit screen mode.
    pub screen_mode: ScreenMode,
    /// Allow a user-initiated copy to use the native clipboard on local Windows.
    /// Leave disabled when the terminal host owns clipboard integration.
    pub allow_native_clipboard: bool,
    /// Optional one-shot notice resolved after terminal startup.
    pub background_notice: Option<Arc<dyn BackgroundNoticeProvider>>,
    /// Optional integration with a terminal host's agent lifecycle.
    pub lifecycle: Option<Arc<dyn InteractiveLifecycleObserver>>,
}

impl std::fmt::Debug for TuiOptions {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("TuiOptions")
            .field("bootstrap", &self.bootstrap)
            .field("screen_mode", &self.screen_mode)
            .field("allow_native_clipboard", &self.allow_native_clipboard)
            .field("background_notice", &self.background_notice.is_some())
            .field("lifecycle", &self.lifecycle.is_some())
            .field("dictation", &self.dictation.is_some())
            .finish()
    }
}

/// Semantic transcript provenance used for layout and color selection.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TranscriptKind {
    /// Canonical operator input.
    User,
    /// Canonical assistant output.
    Assistant,
    /// Canonical or live tool activity.
    Tool,
    /// Local or application command output.
    Command,
    /// Recoverable or terminal failure.
    Error,
}

/// Retained semantic transcript entry reflowed on every resize.
#[derive(Clone, Debug)]
pub struct TranscriptEntry {
    /// Canonical sequence when restored from a session.
    pub sequence: Option<u64>,
    /// Semantic provenance.
    pub kind: TranscriptKind,
    /// Original presentation document retained for resize reflow.
    pub document: PresentationDocument,
    /// Whether provider deltas may replace this entry.
    pub temporary: bool,
}
