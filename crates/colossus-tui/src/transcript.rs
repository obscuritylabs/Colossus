use super::*;

#[derive(Clone, Debug)]
pub(super) enum TranscriptRenderSource {
    RetainedToolResult {
        name: Option<String>,
        output: String,
    },
    RunEvent {
        event: Box<RunEvent>,
        call: Option<colossus_contracts::ToolCall>,
        phase: Option<colossus_presentation::ToolActivityPhase>,
    },
}

impl TranscriptRenderSource {
    pub(super) fn live(event: RunEvent, call: Option<colossus_contracts::ToolCall>) -> Self {
        use colossus_presentation::{ToolActivityPhase, tool_activity_presentation};
        let phase = match &event {
            RunEvent::ToolCompleted { result, .. } => Some(
                tool_activity_presentation(
                    &result.name,
                    if result.exit_code == 0 {
                        ToolActivityPhase::Completed
                    } else {
                        ToolActivityPhase::Failed
                    },
                    None,
                    Some(&result.output),
                )
                .phase,
            ),
            RunEvent::ToolCancelled { .. } => Some(ToolActivityPhase::Cancelled),
            _ => None,
        };
        Self::RunEvent {
            event: Box::new(event),
            call,
            phase,
        }
    }

    pub(super) fn phase(&self) -> Option<colossus_presentation::ToolActivityPhase> {
        match self {
            Self::RunEvent { phase, .. } => *phase,
            Self::RetainedToolResult { .. } => {
                Some(colossus_presentation::ToolActivityPhase::Recorded)
            }
        }
    }

    pub(super) fn status_marker(&self) -> &'static str {
        use colossus_presentation::ToolActivityPhase;
        match self.phase() {
            Some(ToolActivityPhase::Completed) => "✓",
            Some(ToolActivityPhase::Failed) => "!",
            Some(ToolActivityPhase::Cancelled) => "×",
            Some(ToolActivityPhase::Started | ToolActivityPhase::WaitingApproval) => "◌",
            Some(ToolActivityPhase::OutcomeUnknown) => "?",
            _ => "·",
        }
    }

    pub(super) fn inspectable(&self) -> bool {
        matches!(self, Self::RetainedToolResult { .. })
            || matches!(self, Self::RunEvent { event, .. }
                if matches!(event.as_ref(), RunEvent::ToolCompleted { .. } | RunEvent::ToolCancelled { .. }))
    }

    pub(super) fn render(&self, preferences: &TerminalPreferences) -> Option<PresentationDocument> {
        let renderer = SemanticRenderer::new(preferences.clone());
        match self {
            Self::RetainedToolResult { name, output, .. } => Some(
                if preferences.events_mode == colossus_contracts::EventDisplayMode::Off {
                    PresentationDocument::new()
                } else {
                    colossus_presentation::retained_tool_activity_document(
                        "Tool result",
                        name.as_deref(),
                        output,
                        preferences.events_mode == colossus_contracts::EventDisplayMode::Verbose,
                    )
                },
            ),
            Self::RunEvent { event, call, .. } => {
                renderer.run_event_document(event.as_ref(), call.as_ref())
            }
        }
    }
}

pub(super) fn transcript_from_messages(
    messages: Vec<SessionMessage>,
    preferences: &TerminalPreferences,
) -> (Vec<TranscriptEntry>, Vec<Option<TranscriptRenderSource>>) {
    let completed_calls = messages
        .iter()
        .filter(|record| record.message.role == ModelMessageRole::Tool)
        .filter_map(|record| record.message.tool_call_id.clone())
        .collect::<BTreeSet<_>>();
    let mut entries = Vec::new();
    let mut sources = Vec::new();
    let mut tool_names = BTreeMap::<String, String>::new();
    for record in messages {
        let (kind, document, source) = match record.message.role {
            ModelMessageRole::System => continue,
            ModelMessageRole::User => (
                TranscriptKind::User,
                user_content_document(&record.message.content),
                None,
            ),
            ModelMessageRole::ToolObservation => (
                TranscriptKind::Tool,
                user_content_document(&record.message.content),
                None,
            ),
            ModelMessageRole::Assistant => {
                let mut document = PresentationDocument::new();
                if !record.message.content.is_empty() {
                    document.push(PresentationBlock::Markdown(
                        record.message.content.plain_text().into_owned(),
                    ));
                }
                for call in record.message.tool_calls {
                    tool_names.insert(call.call_id.clone(), call.name.clone());
                    if !completed_calls.contains(&call.call_id) {
                        // Retained calls predate release; never reconstruct raw arguments.
                        let activity = colossus_presentation::tool_activity_presentation(
                            &call.name,
                            colossus_presentation::ToolActivityPhase::Requested,
                            None,
                            None,
                        );
                        document.push(PresentationBlock::Text(activity.summary()));
                    }
                }
                (TranscriptKind::Assistant, document, None)
            }
            ModelMessageRole::Tool => {
                let name = record
                    .message
                    .tool_call_id
                    .as_ref()
                    .and_then(|id| tool_names.get(id))
                    .cloned();
                let source = TranscriptRenderSource::RetainedToolResult {
                    name,
                    output: record.message.content.plain_text().into_owned(),
                };
                let document = source
                    .render(preferences)
                    .expect("retained tool results always render");
                (TranscriptKind::Tool, document, Some(source))
            }
        };
        if !document.is_empty() || source.is_some() {
            entries.push(TranscriptEntry {
                sequence: Some(record.sequence),
                kind,
                document,
                temporary: false,
            });
            sources.push(source);
        }
    }
    (entries, sources)
}

fn image_metadata_block(index: usize, image: &ModelImageReference) -> PresentationBlock {
    let _ = index;
    PresentationBlock::Image(image.clone())
}

pub(super) fn attachments_document(images: &[ModelImageReference]) -> PresentationDocument {
    if images.is_empty() {
        return PresentationDocument::from_block(PresentationBlock::Text(
            "No image attachments are pending.".into(),
        ));
    }
    let mut document = PresentationDocument::new();
    document.push(PresentationBlock::Text(format!(
        "{} pending image attachment(s)",
        images.len()
    )));
    for (index, image) in images.iter().enumerate() {
        document.push(image_metadata_block(index + 1, image));
    }
    document
}

fn user_content_document(content: &ModelContent) -> PresentationDocument {
    let mut document = PresentationDocument::new();
    match content {
        ModelContent::Text(text) => {
            if !text.is_empty() {
                document.push(PresentationBlock::Markdown(text.clone()));
            }
        }
        ModelContent::Parts(parts) => {
            let mut image_index = 0;
            for part in parts {
                match part {
                    ModelContentPart::Text { text } if !text.is_empty() => {
                        document.push(PresentationBlock::Markdown(text.clone()));
                    }
                    ModelContentPart::Image { image } => {
                        image_index += 1;
                        document.push(image_metadata_block(image_index, image));
                    }
                    ModelContentPart::Text { .. } => {}
                }
            }
        }
    }
    document
}

pub(super) fn user_entry_with_images(
    content: &str,
    images: &[ModelImageReference],
    kind: TranscriptKind,
) -> TranscriptEntry {
    let mut document = PresentationDocument::new();
    if !content.is_empty() {
        document.push(PresentationBlock::Markdown(content.into()));
    }
    for (index, image) in images.iter().enumerate() {
        document.push(image_metadata_block(index + 1, image));
    }
    TranscriptEntry {
        sequence: None,
        kind,
        document,
        temporary: false,
    }
}

pub(super) fn user_entry(content: &str, kind: TranscriptKind) -> TranscriptEntry {
    TranscriptEntry {
        sequence: None,
        kind,
        document: PresentationDocument::from_block(PresentationBlock::Markdown(content.into())),
        temporary: false,
    }
}

pub(super) fn error_entry(message: &str) -> TranscriptEntry {
    TranscriptEntry {
        sequence: None,
        kind: TranscriptKind::Error,
        document: PresentationDocument::from_block(PresentationBlock::Card {
            title: "Error".into(),
            tone: PresentationTone::Error,
            body: vec![PresentationBlock::Text(message.into())],
        }),
        temporary: false,
    }
}

pub(super) fn help_document(completions: &[String]) -> PresentationDocument {
    let mut grouped = BTreeMap::<&'static str, Vec<&str>>::new();
    for command in completions
        .iter()
        .map(String::as_str)
        .filter(|command| command.starts_with('/'))
    {
        let commands = grouped.entry(command_help_category(command)).or_default();
        if !commands.contains(&command) {
            commands.push(command);
        }
    }
    let mut command_groups = Vec::new();
    for (category, purpose) in [
        ("Conversation", "Resume and manage durable sessions"),
        ("Work", "Inspect and drive plans, goals, tasks, and agents"),
        (
            "Memory & context",
            "Recall memory and manage context snapshots",
        ),
        ("Agent resources", "Discover tools and Agent Plugin skills"),
        (
            "Research & connections",
            "Use research, integrations, and MCP",
        ),
        ("Extensions", "Inspect Agent Plugins and release bundles"),
        (
            "Runtime",
            "Inspect workflows, telemetry, audit, and projections",
        ),
        (
            "Provider diagnostics",
            "Inspect model and provider readiness",
        ),
        ("Appearance", "Tune themes and terminal presentation"),
        ("Terminal", "Get help or exit safely"),
        ("Other", "Additional host commands"),
    ] {
        let Some(commands) = grouped.remove(category) else {
            continue;
        };
        command_groups.push((
            category.into(),
            format!("{purpose}: {}", commands.join(" · ")),
        ));
    }
    PresentationDocument::from_block(PresentationBlock::Card {
        title: "Colossus terminal".into(),
        tone: PresentationTone::Neutral,
        body: vec![
            PresentationBlock::Text(
                "Type a message to run the agent. This list is generated from the commands available in the current terminal.".into(),
            ),
            PresentationBlock::KeyValue(vec![
                (
                    "Shell".into(),
                    "!command runs in the workspace without a model turn; !source script && command shares shell state within one invocation".into(),
                ),
                (
                    "Support report".into(),
                    "/support-report PATH [--replace] saves local diagnostics. Quote paths containing spaces. Add --replace to overwrite an existing file. Esc requests cancellation while saving.".into(),
                ),
                (
                    "Send".into(),
                    "Enter; Ctrl/Alt+Enter or Ctrl+D in /multiline on".into(),
                ),
                (
                    "Newline".into(),
                    "Shift+Enter or Ctrl+J; /multiline changes Enter behavior".into(),
                ),
                (
                    "Scroll".into(),
                    "Mouse wheel or PageUp/PageDown scroll the full-screen transcript; --no-alt-screen uses native scrollback".into(),
                ),
                (
                    "Pinned session".into(),
                    "In full-screen mode, press F2, select another open session, then press p to pin or unpin its read-only live tail.".into(),
                ),
                (
                    "Session agents".into(),
                    "Press F2, then Shift+Tab for Agents. Use Up/Down to select, Space to expand or collapse, and Enter to open the parent conversation.".into(),
                ),
                (
                    "Status sidebar".into(),
                    "The right sidebar shows current run usage, open tasks, goals, retained memory count, configured MCP servers and subagents. Click a child or press Enter on it in F2 → Agents to follow its activity. Esc returns to the parent. The footer keeps a compact token total when the sidebar cannot fit. A green MCP bubble means successful use in this session. Use the wheel or Alt+PageUp/PageDown to scroll. /tasks, /goals and /agents show full lists.".into(),
                ),
                (
                    "Complete".into(),
                    "Type / or @ for suggestions; Up/Down select; Tab or Right accepts".into(),
                ),
                (
                    "History".into(),
                    "Up/Down move through draft rows; Up on the first row starts history; Down past newest restores the draft; Ctrl-R searches".into(),
                ),
                (
                    "Undo and redo".into(),
                    "Ctrl+Z undoes an unsent draft edit and Ctrl+Y redoes it. Use F7 and F8 if your terminal intercepts those shortcuts.".into(),
                ),
                (
                    "Cancel".into(),
                    "Ctrl-C clears a draft; when empty, it cancels an active run or exits"
                        .into(),
                ),
                (
                    "Event details".into(),
                    "Click a tool row or F3 to inspect; Left/Right changes event; Esc closes.".into(),
                ),
                (
                    "Select text".into(),
                    "Drag to highlight, then press Ctrl+C or Ctrl+Insert to copy. Esc clears. For your terminal's Copy shortcut, press F6 and select text again. Inline mode normally uses terminal-native selection.".into(),
                ),
            ]),
            PresentationBlock::Markdown("## Command families".into()),
            PresentationBlock::KeyValue(command_groups),
        ],
    })
}

fn command_help_category(command: &str) -> &'static str {
    match command {
        command if command == "/resume" || command.starts_with("/session") => "Conversation",
        command
            if command == "/work"
                || command == "/tasks"
                || command == "/decisions"
                || command.starts_with("/plan")
                || command.starts_with("/goal")
                || command.starts_with("/agents") =>
        {
            "Work"
        }
        command if command.starts_with("/memor") || command.starts_with("/context") => {
            "Memory & context"
        }
        command if command == "/tools" || command.starts_with("/plugin") => "Agent resources",
        command
            if command.starts_with("/research")
                || command.starts_with("/integration")
                || command.starts_with("/mcp") =>
        {
            "Research & connections"
        }
        command if command.starts_with("/plugins") || command.starts_with("/bundle") => {
            "Extensions"
        }
        command
            if command.starts_with("/workflow")
                || command.starts_with("/telemetry")
                || command.starts_with("/audit")
                || command.starts_with("/projection")
                || command == crate::support_report::COMMAND
                || command == "/trace" =>
        {
            "Runtime"
        }
        command if command.starts_with("/models") || command.starts_with("/provider") => {
            "Provider diagnostics"
        }
        command if command.starts_with("/model") || command.starts_with("/effort") => {
            "Model selection"
        }
        command
            if command.starts_with("/theme")
                || command.starts_with("/stream")
                || command.starts_with("/events")
                || command.starts_with("/reasoning")
                || command.starts_with("/transcript")
                || command.starts_with("/multiline")
                || command.starts_with("/tui") =>
        {
            "Appearance"
        }
        "/help" | "/exit" | "/quit" => "Terminal",
        _ => "Other",
    }
}

pub(super) fn plan_status_document(
    mode: InteractiveMode,
    selected: Option<&PlanRecord>,
) -> PresentationDocument {
    let mut rows = vec![("Mode".into(), mode.as_str().into())];
    if let Some(plan) = selected {
        rows.extend([
            ("Selected plan".into(), plan.id.clone()),
            ("Revision".into(), plan.revision.to_string()),
            ("Plan status".into(), plan_status_label(plan.status).into()),
            (
                "Plan steps".into(),
                format!(
                    "{} ordered step{} (separate from durable /tasks)",
                    plan.steps.len(),
                    if plan.steps.len() == 1 { "" } else { "s" }
                ),
            ),
            (
                "Next action".into(),
                match plan.status {
                    PlanStatus::Draft => "Review, refine, approve for execution, or discard".into(),
                    PlanStatus::Approved => "Choose Direct or Goal Mode execution".into(),
                    PlanStatus::Executed => "Inspect the linked execution evidence".into(),
                    PlanStatus::Discarded => "Create or select another plan".into(),
                },
            ),
        ]);
    } else {
        rows.push(("Selected plan".into(), "none".into()));
    }
    PresentationDocument::from_block(PresentationBlock::Card {
        title: "Plan workflow".into(),
        tone: PresentationTone::Neutral,
        body: vec![PresentationBlock::KeyValue(rows)],
    })
}

pub(super) fn research_status_document(mode: InteractiveMode) -> PresentationDocument {
    let messages = match mode {
        InteractiveMode::Research => "Run bounded source-backed research",
        InteractiveMode::Execute => "Run normal agent turns",
        InteractiveMode::Plan => "Create or refine the selected plan",
    };
    PresentationDocument::from_block(PresentationBlock::Card {
        title: "Research mode".into(),
        tone: PresentationTone::Neutral,
        body: vec![PresentationBlock::KeyValue(vec![
            ("Mode".into(), mode.as_str().into()),
            ("Messages".into(), messages.into()),
        ])],
    })
}

pub(super) fn provider_diagnostics_document(enabled: bool) -> PresentationDocument {
    PresentationDocument::from_block(PresentationBlock::Card {
        title: "Provider response diagnostics".into(),
        tone: if enabled {
            PresentationTone::Warning
        } else {
            PresentationTone::Neutral
        },
        body: vec![PresentationBlock::Text(if enabled {
            concat!(
                "Enabled for model turns in this TUI process. A failed provider request will ",
                "show the exact provider-facing JSON and up to 16 KiB of response body after ",
                "configured-credential redaction and post-effect policy. The diagnostic is not ",
                "written to durable run history, but the request can contain user, session, and ",
                "tool-result data. Use /provider diagnostics off when finished."
            )
            .into()
        } else {
            "Disabled. Provider failures will show status-only diagnostics.".into()
        })],
    })
}

pub(super) fn preferences_document(preferences: &TerminalPreferences) -> PresentationDocument {
    PresentationDocument::from_block(PresentationBlock::KeyValue(vec![
        ("Theme".into(), preferences.theme_name().into()),
        (
            "Streaming".into(),
            format!("{:?}", preferences.stream_mode).to_lowercase(),
        ),
        (
            "Events".into(),
            format!("{:?}", preferences.events_mode).to_lowercase(),
        ),
        (
            "Reasoning summaries".into(),
            if preferences.show_reasoning {
                "on"
            } else {
                "off"
            }
            .into(),
        ),
        (
            "Transcript".into(),
            preferences.transcript_density.as_str().into(),
        ),
        (
            "Multiline".into(),
            if preferences.multiline { "on" } else { "off" }.into(),
        ),
    ]))
}

pub(super) fn runtime_command_name(command: &RuntimeCommand) -> &str {
    match command {
        RuntimeCommand::Shell { .. } => "shell",
        RuntimeCommand::Known { name, .. } => name,
        RuntimeCommand::Permissions(_) => "permissions",
        RuntimeCommand::Plan(_) => "plan",
    }
}

pub(super) fn ratatui_style(style: ThemeTextStyle) -> Style {
    let mut rendered = Style::default();
    if let Some(color) = style.foreground {
        rendered = rendered.fg(Color::Rgb(color.red, color.green, color.blue));
    }
    if style.bold {
        rendered = rendered.add_modifier(Modifier::BOLD);
    }
    if style.dim {
        rendered = rendered.add_modifier(Modifier::DIM);
    }
    if style.italic {
        rendered = rendered.add_modifier(Modifier::ITALIC);
    }
    rendered
}

pub(super) fn completion_menu_height(
    state: &TuiState,
    total_width: u16,
    total_height: u16,
    composer_height: u16,
    activity_height: u16,
) -> u16 {
    let candidate_count = state.completion_menu_candidates().len();
    if candidate_count == 0 {
        return 0;
    }
    let available = total_height
        .saturating_sub(MINIMUM_COMPLETION_TRANSCRIPT_ROWS)
        .saturating_sub(activity_height)
        .saturating_sub(composer_height)
        .saturating_sub(FOOTER_HEIGHT);
    if available < 3 {
        return 0;
    }
    let roomy_height = u16::try_from(ROOMY_COMPLETION_MENU_ROWS + 2).unwrap_or(u16::MAX);
    let row_limit = if total_width >= ROOMY_COMPLETION_MENU_WIDTH && available >= roomy_height {
        ROOMY_COMPLETION_MENU_ROWS
    } else {
        MAX_COMPLETION_MENU_ROWS
    };
    let candidate_rows = candidate_count.min(row_limit);
    u16::try_from(candidate_rows + 2)
        .unwrap_or(u16::MAX)
        .min(available)
}

pub(super) fn centered_rect(percent_x: u16, percent_y: u16, area: Rect) -> Rect {
    let vertical = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Percentage((100 - percent_y) / 2),
            Constraint::Percentage(percent_y),
            Constraint::Percentage((100 - percent_y) / 2),
        ])
        .split(area);
    Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Percentage((100 - percent_x) / 2),
            Constraint::Percentage(percent_x),
            Constraint::Percentage((100 - percent_x) / 2),
        ])
        .split(vertical[1])[1]
}

pub(super) fn previous_boundary(value: &str, cursor: usize) -> usize {
    value[..cursor]
        .grapheme_indices(true)
        .next_back()
        .map_or(0, |(index, _grapheme)| index)
}

pub(super) fn next_boundary(value: &str, cursor: usize) -> usize {
    value[cursor..]
        .grapheme_indices(true)
        .nth(1)
        .map_or(value.len(), |(index, _grapheme)| cursor + index)
}

pub(super) fn sanitize_input(value: &str) -> String {
    const MAX_INPUT_CHARS: usize = 1024 * 1024;

    let mut sanitized = String::with_capacity(value.len().min(MAX_INPUT_CHARS));
    let mut characters = value.chars().peekable();
    let mut retained = 0;
    while retained < MAX_INPUT_CHARS
        && let Some(character) = characters.next()
    {
        let character = if character == '\r' {
            if characters.peek() == Some(&'\n') {
                characters.next();
            }
            '\n'
        } else {
            character
        };
        if character == '\n' || character == '\t' || !character.is_control() {
            sanitized.push(character);
            retained += 1;
        }
    }
    sanitized
}

pub(super) fn truncate_width(value: &str, maximum: usize) -> String {
    let mut width = 0;
    value
        .chars()
        .take_while(|character| {
            let next = width + UnicodeWidthChar::width(*character).unwrap_or(0);
            if next > maximum {
                false
            } else {
                width = next;
                true
            }
        })
        .collect()
}
