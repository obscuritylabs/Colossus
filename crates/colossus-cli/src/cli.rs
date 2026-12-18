use super::*;

#[derive(Parser)]
#[command(
    name = "colossus",
    version,
    about = "Auditable Colossus workflow runtime"
)]
pub(super) struct Cli {
    /// Select an allowed interface (direct, hybrid, code-only, workspace-only).
    /// Workspace-only requires workspace_only in agent.allowedToolInterfaces.
    #[arg(long, global = true, value_name = "INTERFACE", value_parser = parse_tool_interface)]
    pub(super) tool_interface: Option<colossus_contracts::ToolInterface>,
    /// Repository workspace used by tools and relative configuration paths.
    #[arg(short = 'w', long, default_value = ".")]
    pub(super) workspace: PathBuf,
    /// Explicit fresh Rust YAML configuration path, resolved relative to the workspace.
    #[arg(long)]
    pub(super) config: Option<PathBuf>,
    /// Handling for policy decisions that require operator approval.
    #[arg(long, value_enum)]
    pub(super) approval_mode: Option<ApprovalMode>,
    /// Output format for structured commands. Auto is human on a terminal and JSON when piped.
    #[arg(long, value_enum, default_value_t = OutputMode::Auto)]
    pub(super) output: OutputMode,
    /// Use an inline TUI with finalized output in native terminal scrollback.
    #[arg(long, global = true, conflicts_with = "alt_screen")]
    pub(super) no_alt_screen: bool,
    /// Use the full alternate-screen transcript viewport (the default).
    #[arg(long, global = true, conflicts_with = "no_alt_screen")]
    pub(super) alt_screen: bool,
    /// Require the TUI to attach to an existing authenticated worker.
    #[arg(long, global = true, hide = true)]
    pub(super) worker_required: bool,
    /// Read one managed-worker authentication key from the inherited native TUI channel.
    #[arg(long, global = true, hide = true, requires = "worker_required")]
    pub(super) desktop_worker_auth: bool,
    #[command(subcommand)]
    pub(super) command: Command,
}

pub(super) fn parse_tool_interface(
    value: &str,
) -> Result<colossus_contracts::ToolInterface, String> {
    match value {
        "direct" | "hybrid" | "code_only" | "workspace_only" => {
            value.parse().map_err(str::to_owned)
        }
        "code-only" => Ok(colossus_contracts::ToolInterface::CodeOnly),
        "workspace-only" => Ok(colossus_contracts::ToolInterface::WorkspaceOnly),
        _ => Err("expected direct, hybrid, code-only, or workspace-only".into()),
    }
}

pub(super) fn check_tui_launch_interface(
    profile: &colossus_contracts::ToolInterfaceProfile,
    requested: colossus_contracts::ToolInterface,
    interactive: bool,
) -> Result<(), String> {
    // Only the interactive TUI can select another model before the first turn.
    if interactive && profile.model_override_interfaces.contains(&requested) {
        return Ok(());
    }
    require_interface_choice(profile, requested)
}

pub(super) fn require_interface_choice(
    profile: &colossus_contracts::ToolInterfaceProfile,
    requested: colossus_contracts::ToolInterface,
) -> Result<(), String> {
    if profile.allowed_interfaces.contains(&requested) {
        return Ok(());
    }
    if let Some(reason) = &profile.unavailable_reason {
        return Err(reason.clone());
    }
    let name = requested.as_str();
    Err(format!(
        "{} is unavailable. Check that agent.allowedToolInterfaces includes {name} in the active configuration. Restart the worker or terminal after changing it.",
        name.replace('_', "-")
    ))
}

impl Cli {
    pub(super) fn screen_mode(&self) -> ScreenMode {
        if self.no_alt_screen {
            ScreenMode::Inline
        } else {
            ScreenMode::Alternate
        }
    }
}

#[repr(u8)]
#[derive(Clone, Copy, Debug, Eq, PartialEq, ValueEnum)]
pub(super) enum ApprovalMode {
    /// Fail closed without prompting (default outside the interactive TUI).
    Deny,
    /// Prompt on the terminal for every approval obligation.
    Ask,
    /// Auto-approve eligible low-risk shell and read-only network effects after review.
    RiskAuto,
    /// Grant approval obligations automatically without expanding policy permissions.
    FullAccess,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, ValueEnum)]
pub(super) enum OutputMode {
    /// Render human tables and cards on terminals, JSON when redirected.
    #[default]
    Auto,
    /// Always render human tables, cards, and Markdown.
    Human,
    /// Always emit stable machine-readable JSON.
    Json,
}

pub(super) static OUTPUT_MODE: AtomicU8 = AtomicU8::new(0);
pub(super) static TERMINAL_PREFERENCES: OnceLock<Mutex<TerminalPreferences>> = OnceLock::new();

pub(super) const TERMINAL_HISTORY_CAPACITY: usize = 1_000;
pub(super) const TERMINAL_COMPLETIONS: &[&str] = &[
    "/help",
    "/tui prefs",
    "/tui save",
    "/tui reset",
    "/provider diagnostics",
    "/provider diagnostics on",
    "/provider diagnostics off",
    "/permissions",
    "/permissions deny",
    "/permissions ask",
    "/permissions risk-auto",
    "/permissions full-access",
    "/theme",
    "/theme list",
    "/theme preview",
    "/theme validate",
    "/theme scaffold",
    "/theme reset",
    "/stream",
    "/stream on",
    "/stream raw",
    "/stream off",
    "/events",
    "/events compact",
    "/events verbose",
    "/events off",
    "/model",
    "/model default",
    "/tool-interface",
    "/tool-interface default",
    "/tool-interface direct",
    "/tool-interface hybrid",
    "/tool-interface code-only",
    "/tool-interface workspace-only",
    "/effort",
    "/effort default",
    "/effort low",
    "/effort medium",
    "/effort high",
    "/reasoning",
    "/suggestions",
    "/suggestions off",
    "/suggestions local",
    "/suggestions model",
    "/reasoning on",
    "/reasoning off",
    "/transcript",
    "/transcript comfortable",
    "/transcript compact",
    "/multiline",
    "/multiline on",
    "/multiline off",
    "/multiline toggle",
    "/trace",
    "/resume",
    "/sessions",
    "/session show",
    "/session recover",
    "/session new",
    "/session resume",
    "/session export",
    "/export",
    "/work",
    "/tasks",
    "/decisions",
    "/plans",
    "/goals",
    "/goal",
    "/agents",
    "/agents drain",
    "/memories",
    "/memory search",
    "/research",
    "/research list",
    "/telemetry",
    "/telemetry metrics",
    "/plugins",
    "/plugins show",
    "/plugins list",
    "/plugins validate",
    "/plugins verify",
    "/plugins install",
    "/plugins enable",
    "/plugins disable",
    "/plugins update",
    "/plugins uninstall",
    "/plugins gc",
    "/plugins package",
    "/plugins pull",
    "/plugins push",
    "/plugins export",
    "/plugin skills",
    "/plugin active",
    "/plugin use",
    "/plugin remove",
    "/plugin clear",
    "/plugin show",
    "/plugin resources",
    "/plugin read",
    "/bundle verify",
    "/integrations",
    "/integration show",
    "/integration call",
    "/integration disconnect",
    "/mcp servers",
    "/mcp tools",
    "/mcp call",
    "/context status",
    "/context list",
    "/context compact",
    "/context restore",
    "/workflow list",
    "/workflow status",
    "/workflow schedule list",
    "/workflow schedule show",
    "/workflow schedule enable",
    "/workflow schedule disable",
    "/workflow schedule tick",
    "/workflow webhook list",
    "/workflow webhook show",
    "/workflow webhook enable",
    "/workflow webhook disable",
    "/workflow subscription list",
    "/workflow subscription show",
    "/workflow subscription enable",
    "/workflow subscription disable",
    "/workflow subscription tick",
    "/audit verify",
    "/projection status",
    "/models doctor",
    "/provider doctor",
    "/tools",
    "/exit",
];
#[cfg(windows)]
pub(super) const WINDOWS_MAIN_STACK_BYTES: usize = 8 * 1024 * 1024;
