use super::*;
use crate::contract::DEFAULT_GOAL_ITERATIONS;

const KEEP_PROCESS_EXECUTION_BLOCKED: &str = "Keep process execution blocked";
pub(super) const TERMINAL_INPUTS_PER_FRAME: usize = 64;

/// Launch the terminal UI and retain exclusive ownership of all terminal writes.
pub async fn run_tui(host: Arc<dyn InteractiveHost>, options: TuiOptions) -> Result<(), TuiError> {
    if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
        return Err(TuiError::NotInteractive);
    }
    let TuiOptions {
        bootstrap,
        screen_mode,
        allow_native_clipboard,
        background_notice,
        lifecycle,
        dictation,
    } = options;
    let snapshot = host.bootstrap(bootstrap).await.map_err(TuiError::Host)?;
    let mut state = TuiState::from_snapshot(snapshot);
    state.dictation.port = dictation;
    state.completions.extend([
        "/dictate".into(),
        "/dictate settings".into(),
        "/dictate on".into(),
        "/dictate microphones".into(),
    ]);
    observe_lifecycle(&state, lifecycle.as_deref());
    let picker = preview_picker(screen_mode);
    state.preview_cache.set_picker(picker);
    let (mut state, mut event_rx) = crate::workspace::Workspace::new(screen_mode, state);
    let event_tx = state.sender();
    if let Some(provider) = background_notice {
        let notices = event_tx.clone();
        tokio::spawn(async move {
            if let Some(document) = provider.notice().await {
                let _ = notices.try_send(HostEvent::Notice(document));
            }
        });
    }
    start_sandbox_boundary_acknowledgement(&mut state, Arc::clone(&host), event_tx.clone());
    schedule_visible_previews(&mut state, Arc::clone(&host), event_tx.clone());
    let mut terminal = OwnedTerminal::new(screen_mode, allow_native_clipboard)?;
    let mut refresh_startup_skills = true;
    let mut pending_input = None;

    let terminal_loop = loop {
        state.process_action(Arc::clone(&host));
        while let Ok(host_event) = event_rx.try_recv() {
            state.receive(host_event, Arc::clone(&host));
        }
        state.support_report.poll();
        let event_tx = state.sender();
        state.refresh_catalog(Arc::clone(&host));
        state.refresh_agents(Arc::clone(&host));
        state.sync_rows();
        let (active, companion) = state.draw_parts();
        if let Err(error) = terminal.draw(active, companion) {
            break Err(error);
        }
        if std::mem::take(&mut refresh_startup_skills)
            && host.refreshes_skill_completions(SkillCompletionRefresh::Startup)
        {
            state.refresh_skill_completions(Arc::clone(&host));
        }
        crate::next_prompt::schedule_next_prompt(&mut state, Arc::clone(&host), event_tx.clone());
        crate::dictation::tick(&mut state, event_tx.clone());
        if let Some(line) = crate::dictation::take_send(&mut state) {
            submit_line(&mut state, line, Arc::clone(&host), event_tx.clone());
        }
        schedule_visible_previews(&mut state, Arc::clone(&host), event_tx.clone());
        start_sandbox_boundary_acknowledgement(&mut state, Arc::clone(&host), event_tx.clone());
        continue_native_history_preload(
            &mut state,
            Arc::clone(&host),
            event_tx.clone(),
            screen_mode,
        );
        state.drain_queues(Arc::clone(&host));
        if state.should_exit {
            break Ok(());
        }
        observe_lifecycle(&state, lifecycle.as_deref());
        let input = match pending_input.take() {
            Some(input) => Some(input),
            None => match read_terminal_input(Duration::from_millis(33)) {
                Ok(input) => input,
                Err(error) => break Err(error),
            },
        };
        if let Some(input) = input {
            let composer_focused = state.overlay.is_none()
                && !state.workspace_center
                && !state.workspace_archiving
                && !state.dictation.active
                && !state.selecting_text
                && !state.text_selection.active();
            if let Err(error) = dispatch_terminal_batch(
                input,
                &mut pending_input,
                composer_focused,
                || read_terminal_input(Duration::ZERO),
                |input| {
                    apply_terminal_input(&mut state, input, &host, &event_tx, screen_mode);
                    observe_lifecycle(&state, lifecycle.as_deref());
                },
            ) {
                break Err(error);
            }
        }
    };
    state.cancel_all();
    let shutdown = Instant::now();
    while state.any_busy() && shutdown.elapsed() < Duration::from_secs(5) {
        if let Ok(Some(event)) =
            tokio::time::timeout(Duration::from_millis(50), event_rx.recv()).await
        {
            state.receive(event, Arc::clone(&host));
            state.cancel_all();
        }
        state.support_report.poll();
    }
    let terminal_result = terminal.finish();
    drop(terminal);
    drop(state);
    drop(event_rx);
    host.finish_model_catalog_reads().await;
    terminal_loop?;
    terminal_result?;
    Ok(())
}

fn read_terminal_input(timeout: Duration) -> io::Result<Option<Event>> {
    if event::poll(timeout)? {
        return event::read().map(Some);
    }
    Ok(None)
}

pub(super) fn dispatch_terminal_batch(
    first: Event,
    pending: &mut Option<Event>,
    composer_focused: bool,
    mut read_ready: impl FnMut() -> io::Result<Option<Event>>,
    mut dispatch: impl FnMut(Event),
) -> io::Result<()> {
    let batchable = |input: &Event| match input {
        // Crossterm on Windows delivers native pastes as individual key records.
        Event::Key(key) if key.kind != KeyEventKind::Press => true,
        Event::Key(key) if composer_focused => {
            matches!(key.code, KeyCode::Char(_)) && KeyModifiers::SHIFT.contains(key.modifiers)
        }
        _ => false,
    };
    let batch = batchable(&first);
    dispatch(first);
    if batch {
        for _ in 1..TERMINAL_INPUTS_PER_FRAME {
            let Some(input) = read_ready()? else { break };
            if !batchable(&input) {
                // The next frame updates hit areas and focus before this input is handled.
                *pending = Some(input);
                break;
            }
            dispatch(input);
        }
    }
    Ok(())
}

fn apply_terminal_input(
    state: &mut TuiState,
    input: Event,
    host: &Arc<dyn InteractiveHost>,
    event_tx: &mpsc::Sender<HostEvent>,
    screen_mode: ScreenMode,
) {
    match input {
        Event::Key(key) if key.kind == KeyEventKind::Press => {
            handle_key(state, key, Arc::clone(host), event_tx.clone(), screen_mode);
        }
        Event::Mouse(mouse) => {
            if let Some(action) = provider_recovery_mouse(state, mouse) {
                apply_provider_recovery_action(state, action, Arc::clone(host), event_tx.clone());
            } else if handle_mouse(state, mouse) {
                request_older_page(state, Arc::clone(host), event_tx.clone());
            }
        }
        Event::Paste(text)
            if !state.workspace_center
                && !state.workspace_archiving
                && (!state.dictation.active
                    || (state.dictation.paused && !state.dictation.pending)) =>
        {
            state.selecting_text = false;
            state.text_selection.clear();
            insert_active_text(state, &text);
        }
        Event::Resize(_, _) => {
            state.selecting_text = false;
            state.text_selection.clear();
        }
        _ => {}
    }
}

pub(super) fn advance_session(
    state: &mut TuiState,
    host: Arc<dyn InteractiveHost>,
    event_tx: mpsc::Sender<HostEvent>,
) {
    if state.workspace_archiving {
        return;
    }
    show_queued_prompt(state);
    if state.is_busy() || state.overlay.is_some() {
        return;
    }
    if let Some(command) = state.pending_setting_command.take() {
        start_input(
            state,
            command.into(),
            SubmissionKind::Internal,
            host,
            event_tx,
        );
    } else if let Some(command) = state.pending_plan_command.take() {
        handle_plan_command(state, command, host, event_tx);
    } else if let Some(request) = state.pending_plan_execution.take() {
        start_plan_execution(state, request, host, event_tx);
    } else if !state.queue_paused
        && let Some(line) = state.queue.pop_front()
    {
        start_line(state, line, host, event_tx);
    }
}

pub(super) fn observe_lifecycle(
    state: &TuiState,
    observer: Option<&dyn InteractiveLifecycleObserver>,
) {
    if let Some(observer) = observer {
        observer.observe(
            if state.session_saved {
                &state.session_id
            } else {
                ""
            },
            state.is_busy(),
            matches!(
                state.overlay.as_ref(),
                Some(
                    Overlay::Prompt { .. }
                        | Overlay::SessionBrowser(_)
                        | Overlay::ModelCatalog(_)
                        | Overlay::ThemePicker(_)
                        | Overlay::SettingsPicker(_)
                        | Overlay::PlanExecutionChoice { .. }
                        | Overlay::PlanReviewChoice { .. }
                        | Overlay::RecoveryReview(_)
                        | Overlay::QueuePaused
                )
            ),
            &state.footer.approval_mode,
        );
    }
}

fn preview_picker(screen_mode: ScreenMode) -> Picker {
    if screen_mode != ScreenMode::Alternate
        || !terminal_can_answer_graphics_query(|name| std::env::var(name))
    {
        return Picker::halfblocks();
    }
    Picker::from_query_stdio().unwrap_or_else(|_| Picker::halfblocks())
}

pub(super) fn terminal_can_answer_graphics_query(
    variable: impl Fn(&str) -> Result<String, std::env::VarError>,
) -> bool {
    const EMULATOR_HINTS: [&str; 8] = [
        "KITTY_WINDOW_ID",
        "TERM_PROGRAM",
        "WEZTERM_EXECUTABLE",
        "KONSOLE_VERSION",
        "VTE_VERSION",
        "WINDOWID",
        "FOOT_CLIENT_PID",
        "MLTERM",
    ];
    if EMULATOR_HINTS
        .iter()
        .any(|name| variable(name).is_ok_and(|value| !value.is_empty()))
    {
        return true;
    }
    variable("TERM").is_ok_and(|term| {
        ["kitty", "foot", "wezterm", "mintty", "mlterm", "sixel"]
            .iter()
            .any(|hint| term.to_ascii_lowercase().contains(hint))
    })
}

fn schedule_visible_previews(
    state: &mut TuiState,
    host: Arc<dyn InteractiveHost>,
    event_tx: mpsc::Sender<HostEvent>,
) {
    for image in state.preview_references() {
        if state.preview_cache.contains(&image.sha256)
            || state.preview_loading.contains(&image.sha256)
            || state.preview_failures.contains_key(&image.sha256)
        {
            continue;
        }
        state.preview_loading.insert(image.sha256.clone());
        let host = Arc::clone(&host);
        let events = event_tx.clone();
        tokio::spawn(async move {
            let result = match host.preview_image(&image).await {
                Ok(bytes) => tokio::task::spawn_blocking(move || decode_preview(bytes))
                    .await
                    .map_err(|_| "preview decoder stopped unexpectedly".to_owned())
                    .and_then(|result| result)
                    .map(Box::new),
                Err(error) => Err(error),
            };
            let _ = events
                .send(HostEvent::PreviewFinished { image, result })
                .await;
        });
    }
}

pub(super) fn start_sandbox_boundary_acknowledgement(
    state: &mut TuiState,
    host: Arc<dyn InteractiveHost>,
    event_tx: mpsc::Sender<HostEvent>,
) {
    if state.operation.is_some() || state.sandbox_boundary_acknowledgement_in_progress {
        return;
    }
    let Some(mode) = state.pending_sandbox_boundary_acknowledgement.take() else {
        return;
    };
    state.sandbox_boundary_acknowledgement_in_progress = true;
    let session_id = state.session_id.clone();
    tokio::spawn(async move {
        let result = host
            .acknowledge_sandbox_boundary(&session_id, mode, event_tx.clone())
            .await
            .map(|acknowledged| acknowledged.then_some(mode));
        let _ = event_tx
            .send(HostEvent::SandboxBoundaryAcknowledgement(result))
            .await;
    });
}

/// Build the fail-closed acknowledgement prompt for one direct-execution boundary.
pub fn sandbox_boundary_prompt(
    mode: SandboxBoundaryMode,
    response: oneshot::Sender<PromptResponse>,
) -> InteractivePrompt {
    let acknowledge = sandbox_boundary_acknowledgement_choice(mode);
    let title = match mode {
        SandboxBoundaryMode::External => "External sandbox boundary",
        SandboxBoundaryMode::DangerFullAccess => "Danger full access",
    };
    let (boundary, isolation, details) = match mode {
        SandboxBoundaryMode::External => (
            "Operator-asserted external boundary",
            "Provided by Coder, Kubernetes, or another trusted host",
            "Colossus will supervise child processes but will not isolate their filesystem or network access. Continue only when the trusted host boundary enforces the isolation you require. Policy approvals remain separate and active.",
        ),
        SandboxBoundaryMode::DangerFullAccess => (
            "Ambient runtime access",
            "No Colossus or asserted external filesystem/network isolation",
            "Colossus will supervise child processes without a Colossus sandbox or an asserted external isolation boundary. Commands receive the ambient access of this runtime. Policy approvals remain separate and active.",
        ),
    };
    InteractivePrompt {
        id: format!("sandbox-boundary:{}", mode.as_backend()),
        kind: InteractivePromptKind::SandboxBoundaryAcknowledgement,
        title: title.into(),
        document: PresentationDocument::from_block(PresentationBlock::Card {
            title: title.into(),
            tone: PresentationTone::Warning,
            body: vec![
                PresentationBlock::KeyValue(vec![
                    ("Mode".into(), mode.as_backend().into()),
                    ("Boundary".into(), boundary.into()),
                    ("Isolation".into(), isolation.into()),
                    (
                        "Acknowledgement".into(),
                        "Current TUI session in this Colossus process".into(),
                    ),
                ]),
                PresentationBlock::Markdown(details.into()),
            ],
        }),
        choices: vec![acknowledge.into(), KEEP_PROCESS_EXECUTION_BLOCKED.into()],
        initial_choice: None,
        allow_free_form: false,
        response,
    }
}

/// Return the exact affirmative choice accepted for one direct-execution boundary.
pub const fn sandbox_boundary_acknowledgement_choice(mode: SandboxBoundaryMode) -> &'static str {
    match mode {
        SandboxBoundaryMode::External => "Acknowledge the external boundary",
        SandboxBoundaryMode::DangerFullAccess => "Enable danger full access",
    }
}

fn continue_native_history_preload(
    state: &mut TuiState,
    host: Arc<dyn InteractiveHost>,
    event_tx: mpsc::Sender<HostEvent>,
    screen_mode: ScreenMode,
) {
    if screen_mode != ScreenMode::Inline || !state.has_more || state.loading_older.is_some() {
        return;
    }
    if state.older_page_failed {
        state.has_more = false;
        state.before_sequence = None;
        return;
    }
    if state.native_history_pages_loaded >= MAX_NATIVE_HISTORY_PAGES {
        state.append_entry(native_history_limit_entry());
        state.has_more = false;
        state.before_sequence = None;
        return;
    }
    if state.before_sequence.is_none() {
        state.append_entry(error_entry(
            "Older transcript history advertised no continuation cursor; native scrollback starts at the oldest safely loaded page.",
        ));
        state.has_more = false;
        return;
    }
    state.native_history_pages_loaded += 1;
    request_older_page(state, host, event_tx);
}

fn native_history_limit_entry() -> TranscriptEntry {
    error_entry(&format!(
        "Native scrollback restored at most the newest {MAX_NATIVE_HISTORY_MESSAGES} transcript messages. Use session inspection for earlier durable history."
    ))
}

/// Apply one captured mouse event and report whether an older transcript page is needed.
pub(super) fn handle_mouse(state: &mut TuiState, mouse: MouseEvent) -> bool {
    if !state.selecting_text && crate::workspace_view::handle_mouse(state, mouse) {
        if mouse.kind == MouseEventKind::Down(MouseButton::Left) {
            state.text_selection.clear();
        }
        return false;
    }
    if crate::tool_details::mouse(state, mouse) {
        return false;
    }
    if !state.selecting_text && state.text_selection.handle_mouse(mouse) {
        return false;
    }
    if state.overlay.is_some() || state.selecting_text {
        return false;
    }
    if state
        .companion_area
        .is_some_and(|area| area.contains(Position::new(mouse.column, mouse.row)))
    {
        return false;
    }
    if state.agents.handle_mouse(mouse) {
        return false;
    }
    match mouse.kind {
        MouseEventKind::ScrollUp => {
            state.scroll_up_lines(MOUSE_SCROLL_LINES);
            state.at_transcript_top()
        }
        MouseEventKind::ScrollDown => {
            state.scroll_down_lines(MOUSE_SCROLL_LINES);
            false
        }
        _ => false,
    }
}

pub(super) fn handle_text_selection_key(state: &mut TuiState, key: KeyEvent) -> bool {
    if state.text_selection.active() {
        if matches!(key.code, KeyCode::Char('c' | 'C') | KeyCode::Insert)
            && key.modifiers.contains(KeyModifiers::CONTROL)
        {
            state.text_selection.request_copy();
            return true;
        }
        state.text_selection.clear();
        // A decision may have arrived while the frozen view was selected.
        if key.code == KeyCode::Esc || state.overlay.is_some() {
            return true;
        }
    }
    if key.code == KeyCode::F(6) && (state.overlay.is_none() || state.selecting_text) {
        state.selecting_text = !state.selecting_text;
        state.hide_completion();
        return true;
    }
    if state.selecting_text {
        state.selecting_text = false;
        // Leave any newly arrived approval untouched when dismissing the frozen
        // selection view; the operator has not seen that decision surface yet.
        return key.code == KeyCode::Esc;
    }
    false
}

pub(super) fn handle_key(
    state: &mut TuiState,
    key: KeyEvent,
    host: Arc<dyn InteractiveHost>,
    event_tx: mpsc::Sender<HostEvent>,
    screen_mode: ScreenMode,
) {
    if crate::workspace::key(state, key) {
        return;
    }
    if state.workspace_archiving {
        return;
    }
    if handle_text_selection_key(state, key) {
        return;
    }
    if crate::dictation::key(state, key, event_tx.clone()) {
        return;
    }
    if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
        state.interrupt_or_exit();
        return;
    }
    if matches!(state.overlay, Some(Overlay::ModelCatalog(_))) {
        crate::model_catalog::key(state, key, host, event_tx);
        return;
    }
    if matches!(state.overlay, Some(Overlay::RecoveryReview(_))) {
        crate::recovery_review::key(state, key, host, event_tx);
        return;
    }
    if state.overlay.is_some() {
        handle_overlay_key(state, key);
        return;
    }
    if key.code == KeyCode::Esc && state.support_report.cancel() {
        return;
    }
    if key.code == KeyCode::F(1)
        && key.modifiers.is_empty()
        && (state.sidebar_hidden || state.agents.area.is_some() || state.companion_area.is_some())
    {
        state.workspace_action = Some(crate::workspace_view::WorkspaceAction::ToggleSidebar);
        return;
    }
    if key.code == KeyCode::F(3) {
        state.toggle_event_details();
        return;
    }
    if state.agents.handle_key(key) {
        return;
    }
    match provider_recovery_key(state, key) {
        ProviderRecoveryKey::Handled => return,
        ProviderRecoveryKey::Action(action) => {
            apply_provider_recovery_action(state, action, host, event_tx);
            return;
        }
        ProviderRecoveryKey::Ignored => {}
    }
    match key.code {
        KeyCode::Esc => {
            state.hide_completion();
        }
        KeyCode::Char('d') if key.modifiers.contains(KeyModifiers::CONTROL) => {
            if let Some(line) = handle_composer_ctrl_d(state) {
                submit_line(state, line, host, event_tx);
            }
        }
        KeyCode::Char('j') if key.modifiers.contains(KeyModifiers::CONTROL) => {
            state.composer.insert("\n");
        }
        KeyCode::Char('r') if key.modifiers.contains(KeyModifiers::CONTROL) => {
            state.overlay = Some(Overlay::HistorySearch(HistorySearchState::new(
                &state.history,
            )));
        }
        KeyCode::Char('a') if key.modifiers.contains(KeyModifiers::CONTROL) => {
            state.composer.move_to(0);
        }
        KeyCode::Char('e') if key.modifiers.contains(KeyModifiers::CONTROL) => {
            state.composer.move_to(state.composer.draft.len());
        }
        KeyCode::Char('z' | 'Z') if key.modifiers == KeyModifiers::CONTROL => {
            state.composer.undo_edit();
        }
        KeyCode::Char('y' | 'Y') if key.modifiers == KeyModifiers::CONTROL => {
            state.composer.redo_edit();
        }
        KeyCode::F(7) if key.modifiers.is_empty() => {
            state.composer.undo_edit();
        }
        KeyCode::F(8) if key.modifiers.is_empty() => {
            state.composer.redo_edit();
        }
        KeyCode::Char(character)
            if !key
                .modifiers
                .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
        {
            state.composer.insert(&character.to_string());
        }
        KeyCode::Backspace => state.composer.backspace(),
        KeyCode::Delete => state.composer.delete(),
        KeyCode::Left => state.composer.move_left(),
        KeyCode::Right => {
            if state.composer.cursor == state.composer.draft.len() && state.accept_completion() {
                return;
            }
            state.composer.move_right();
        }
        KeyCode::Home => state.composer.move_to(0),
        KeyCode::End => {
            if state.composer.cursor == state.composer.draft.len() {
                state.end();
            } else {
                state.composer.move_to(state.composer.draft.len());
            }
        }
        KeyCode::Up if !state.completion_menu_candidates().is_empty() => {
            state.previous_completion();
        }
        KeyCode::Down if !state.completion_menu_candidates().is_empty() => {
            state.advance_completion();
        }
        KeyCode::Up => {
            if state.composer.history_index.is_some()
                || !state.composer.move_vertical(
                    ComposerVerticalDirection::Previous,
                    state.transcript_width.saturating_sub(2).max(1),
                )
            {
                state.previous_history();
            }
        }
        KeyCode::Down => {
            if state.composer.history_index.is_some() {
                state.next_history();
            } else {
                state.composer.move_vertical(
                    ComposerVerticalDirection::Next,
                    state.transcript_width.saturating_sub(2).max(1),
                );
            }
        }
        KeyCode::Tab => {
            state.accept_completion();
        }
        KeyCode::BackTab => state.previous_completion(),
        KeyCode::PageUp if screen_mode == ScreenMode::Alternate => {
            state.page_up();
            request_older_page(state, host, event_tx);
        }
        KeyCode::PageDown if screen_mode == ScreenMode::Alternate => state.page_down(),
        KeyCode::Enter => {
            if let Some(line) = handle_composer_enter(state, key) {
                submit_line(state, line, host, event_tx);
            }
        }
        _ => {}
    }
}

pub(super) fn apply_provider_recovery_action(
    state: &mut TuiState,
    action: ProviderRecoveryAction,
    host: Arc<dyn InteractiveHost>,
    event_tx: mpsc::Sender<HostEvent>,
) {
    if !provider_recovery_visible(state) {
        return;
    }
    if let Some(recovery) = state.provider_recovery.take()
        && action == ProviderRecoveryAction::Retry
    {
        submit_input(
            state,
            "Continue".into(),
            SubmissionKind::ProviderRetry {
                model: recovery.model,
                tools_paused: recovery.tools_paused,
            },
            host,
            event_tx,
        );
    }
}

pub(super) fn handle_composer_ctrl_d(state: &mut TuiState) -> Option<String> {
    if state.preferences.multiline && !state.composer.draft.is_empty() {
        Some(state.composer.take())
    } else {
        if !state.is_busy() && state.composer.draft.is_empty() {
            state.should_exit = true;
        }
        None
    }
}

pub(super) fn handle_composer_enter(state: &mut TuiState, key: KeyEvent) -> Option<String> {
    let explicit_submit = key
        .modifiers
        .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT);
    let shift_newline = !explicit_submit && key.modifiers.contains(KeyModifiers::SHIFT);
    if !shift_newline && state.composer.completion_index.is_some() && state.accept_completion() {
        return None;
    }
    if shift_newline || (state.preferences.multiline && !explicit_submit) {
        state.composer.insert("\n");
        return None;
    }
    Some(state.composer.take())
}

pub(super) fn handle_overlay_key(state: &mut TuiState, key: KeyEvent) {
    if matches!(state.overlay, Some(Overlay::ToolDetails(_))) {
        crate::tool_details::key(state, key);
        return;
    }
    if matches!(state.overlay.as_ref(), Some(Overlay::Prompt {request, ..}) if request.kind == InteractivePromptKind::ModelSelection)
    {
        handle_model_picker_key(state, key);
        return;
    }
    if matches!(state.overlay, Some(Overlay::SessionBrowser(_))) {
        handle_session_browser_key(state, key);
        return;
    }
    if matches!(state.overlay, Some(Overlay::ThemePicker(_))) {
        handle_theme_picker_key(state, key);
        return;
    }
    if key.code == KeyCode::Esc {
        state.cancel_focus();
        return;
    }
    let Some(overlay) = state.overlay.as_mut() else {
        return;
    };
    match overlay {
        Overlay::Prompt {
            request,
            input,
            selected,
            approval_section,
            document_scroll,
        } if request.kind.uses_decision_dock() => match key.code {
            KeyCode::Enter => {
                finish_prompt(state);
            }
            KeyCode::Up if !request.choices.is_empty() => {
                let current = selected.unwrap_or(0);
                *selected = Some(if current == 0 {
                    request.choices.len() - 1
                } else {
                    current - 1
                });
            }
            KeyCode::Down if !request.choices.is_empty() => {
                *selected =
                    Some(selected.map_or(0, |current| (current + 1) % request.choices.len()));
            }
            KeyCode::Home if !request.choices.is_empty() => {
                *selected = Some(0);
            }
            KeyCode::End if !request.choices.is_empty() => {
                *selected = Some(request.choices.len() - 1);
            }
            KeyCode::PageUp => {
                *document_scroll = document_scroll.saturating_sub(5);
            }
            KeyCode::PageDown => {
                *document_scroll = document_scroll.saturating_add(5);
            }
            KeyCode::Tab | KeyCode::Right => {
                *approval_section = approval_section.next();
                *document_scroll = 0;
            }
            KeyCode::BackTab | KeyCode::Left => {
                *approval_section = approval_section.previous();
                *document_scroll = 0;
            }
            KeyCode::Char('s' | 'S') => {
                *approval_section = ApprovalSection::Summary;
                *document_scroll = 0;
            }
            KeyCode::Char('r' | 'R') => {
                *approval_section = ApprovalSection::Request;
                *document_scroll = 0;
            }
            KeyCode::Char('p' | 'P') => {
                *approval_section = ApprovalSection::Protections;
                *document_scroll = 0;
            }
            KeyCode::Char('a' | 'A') => select_decision_choice(request, selected, true),
            KeyCode::Char('d' | 'D') => select_decision_choice(request, selected, false),
            _ => {}
        },
        Overlay::Prompt {
            request,
            input,
            selected,
            ..
        } => match key.code {
            KeyCode::Enter => finish_prompt(state),
            KeyCode::Up | KeyCode::BackTab if !request.choices.is_empty() => {
                let current = selected.unwrap_or(0);
                *selected = Some(if current == 0 {
                    request.choices.len() - 1
                } else {
                    current - 1
                });
            }
            KeyCode::Down | KeyCode::Tab if !request.choices.is_empty() => {
                *selected =
                    Some(selected.map_or(0, |current| (current + 1) % request.choices.len()));
            }
            KeyCode::Home if !request.choices.is_empty() => {
                *selected = Some(0);
            }
            KeyCode::End if !request.choices.is_empty() => {
                *selected = Some(request.choices.len() - 1);
            }
            KeyCode::PageUp if !request.choices.is_empty() => {
                *selected = Some(selected.unwrap_or(0).saturating_sub(5));
            }
            KeyCode::PageDown if !request.choices.is_empty() => {
                *selected = Some(
                    selected
                        .unwrap_or(0)
                        .saturating_add(5)
                        .min(request.choices.len() - 1),
                );
            }
            KeyCode::Backspace => {
                input.pop();
            }
            KeyCode::Char(character)
                if !key
                    .modifiers
                    .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
            {
                input.push(character);
            }
            _ => {}
        },
        Overlay::HistorySearch(search) => match key.code {
            KeyCode::Enter => {
                if let Some(selected) = search
                    .selected
                    .and_then(|index| state.history.get(index))
                    .cloned()
                {
                    state.overlay = None;
                    state.composer.set(selected);
                }
            }
            KeyCode::Up | KeyCode::BackTab => search.move_selection(-1),
            KeyCode::Down | KeyCode::Tab => search.move_selection(1),
            KeyCode::Home => search.select_boundary(false),
            KeyCode::End => search.select_boundary(true),
            KeyCode::PageUp => search.scroll_preview(false),
            KeyCode::PageDown => search.scroll_preview(true),
            KeyCode::Backspace => {
                search.query.pop();
                search.reconcile_selection(&state.history);
            }
            KeyCode::Char(character)
                if !key
                    .modifiers
                    .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
            {
                search.query.push(character);
                search.reconcile_selection(&state.history);
            }
            _ => {}
        },
        Overlay::SettingsPicker(picker) => {
            if let Some(command) = picker.handle_key(key) {
                state.pending_setting_command = Some(command);
                state.overlay = None;
            }
        }
        Overlay::PlanReviewChoice { selected, .. } => match key.code {
            KeyCode::Enter => {
                let Some(selected) = *selected else {
                    return;
                };
                state.overlay = None;
                state.pending_plan_command = match selected {
                    0 => None,
                    1 => Some(PlanCommand::Approve),
                    2 => Some(PlanCommand::Discard),
                    _ => return,
                };
                if state.pending_plan_command.is_none()
                    && state.queue_paused
                    && !state.queue.is_empty()
                {
                    state.overlay = Some(Overlay::QueuePaused);
                }
            }
            KeyCode::Up | KeyCode::BackTab => {
                *selected = Some(match *selected {
                    Some(0) | None => 2,
                    Some(current) => current - 1,
                });
            }
            KeyCode::Down | KeyCode::Tab => {
                *selected = Some(match *selected {
                    Some(2) => 0,
                    Some(current) => current + 1,
                    None => 0,
                });
            }
            KeyCode::Home | KeyCode::Char('r' | 'R') => *selected = Some(0),
            KeyCode::Char('a' | 'A') => *selected = Some(1),
            KeyCode::End | KeyCode::Char('x' | 'X') => *selected = Some(2),
            _ => {}
        },
        Overlay::PlanExecutionChoice { plan, selected } => match key.code {
            KeyCode::Enter => {
                let Some(selected) = *selected else {
                    return;
                };
                let plan = plan.clone();
                let strategy = match selected {
                    0 => PlanExecutionStrategy::Direct,
                    1 => PlanExecutionStrategy::Goal {
                        max_iterations: DEFAULT_GOAL_ITERATIONS,
                    },
                    _ => return,
                };
                state.overlay = None;
                state.pending_plan_execution = Some(InteractivePlanExecutionRequest {
                    session_id: state.session_id.clone(),
                    plan_id: plan.id,
                    revision: plan.revision,
                    strategy,
                });
            }
            KeyCode::Up | KeyCode::BackTab => {
                *selected = Some(match *selected {
                    Some(0) | None => 1,
                    Some(_) => 0,
                });
            }
            KeyCode::Down | KeyCode::Tab => {
                *selected = Some(match *selected {
                    Some(0) => 1,
                    Some(_) | None => 0,
                });
            }
            KeyCode::Home | KeyCode::Char('d' | 'D') => *selected = Some(0),
            KeyCode::End | KeyCode::Char('g' | 'G') => *selected = Some(1),
            _ => {}
        },
        Overlay::QueuePaused => match key.code {
            KeyCode::Char('r' | 'R') | KeyCode::Enter => {
                state.queue_paused = false;
                state.overlay = None;
            }
            KeyCode::Char('c' | 'C') => {
                state.queue.clear();
                state.queue_paused = false;
                state.overlay = None;
            }
            _ => {}
        },
        Overlay::ToolDetails(_)
        | Overlay::ModelCatalog(_)
        | Overlay::RecoveryReview(_)
        | Overlay::SessionBrowser(_)
        | Overlay::ThemePicker(_) => {}
    }
}

fn handle_session_browser_key(state: &mut TuiState, key: KeyEvent) {
    let mut resume = None;
    let mut cancel = false;
    let Some(Overlay::SessionBrowser(browser)) = state.overlay.as_mut() else {
        return;
    };
    match key.code {
        KeyCode::Esc if browser.search_active => browser.search_active = false,
        KeyCode::Esc => cancel = true,
        KeyCode::Char('/') if !browser.search_active => browser.search_active = true,
        KeyCode::Backspace if browser.search_active => {
            browser.query.pop();
            browser.reconcile_selection();
        }
        KeyCode::Char(character)
            if browser.search_active
                && !key
                    .modifiers
                    .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
        {
            browser.query.push(character);
            browser.reconcile_selection();
        }
        KeyCode::Up | KeyCode::BackTab => browser.move_selection(-1),
        KeyCode::Down | KeyCode::Tab => browser.move_selection(1),
        KeyCode::Home => browser.select_boundary(false),
        KeyCode::End => browser.select_boundary(true),
        KeyCode::PageUp => {
            browser.preview_scroll = browser.preview_scroll.saturating_sub(5);
        }
        KeyCode::PageDown => {
            browser.preview_scroll = browser.preview_scroll.saturating_add(5);
        }
        KeyCode::Enter => {
            resume = browser
                .selected_entry()
                .map(|entry| entry.summary.id.clone());
        }
        _ => {}
    }
    if cancel {
        state.cancel_overlay();
    } else if let Some(session_id) = resume
        && let Some(Overlay::SessionBrowser(browser)) = state.overlay.take()
    {
        let _ = browser
            .request
            .response
            .send(PromptResponse::Answer(session_id));
    }
}

fn handle_theme_picker_key(state: &mut TuiState, key: KeyEvent) {
    let mut apply = None;
    let mut cancel = false;
    let mut preview = None;
    let Some(Overlay::ThemePicker(picker)) = state.overlay.as_mut() else {
        return;
    };
    match key.code {
        KeyCode::Esc if picker.search_active => picker.search_active = false,
        KeyCode::Esc => cancel = true,
        KeyCode::Char('/') if !picker.search_active => picker.search_active = true,
        KeyCode::Backspace if picker.search_active => {
            picker.query.pop();
            picker.reconcile_selection();
            preview = picker
                .selected_entry()
                .map(|entry| entry.preferences.clone());
        }
        KeyCode::Char(character)
            if picker.search_active
                && !key
                    .modifiers
                    .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
        {
            picker.query.push(character);
            picker.reconcile_selection();
            preview = picker
                .selected_entry()
                .map(|entry| entry.preferences.clone());
        }
        KeyCode::Up | KeyCode::BackTab => {
            picker.move_selection(-1);
            preview = picker
                .selected_entry()
                .map(|entry| entry.preferences.clone());
        }
        KeyCode::Down | KeyCode::Tab => {
            picker.move_selection(1);
            preview = picker
                .selected_entry()
                .map(|entry| entry.preferences.clone());
        }
        KeyCode::Home => {
            picker.select_boundary(false);
            preview = picker
                .selected_entry()
                .map(|entry| entry.preferences.clone());
        }
        KeyCode::End => {
            picker.select_boundary(true);
            preview = picker
                .selected_entry()
                .map(|entry| entry.preferences.clone());
        }
        KeyCode::Enter => {
            apply = picker.selected_entry().map(|entry| entry.name.clone());
        }
        _ => {}
    }
    if let Some(preview) = preview {
        state.preferences = preview;
    }
    if cancel {
        state.cancel_overlay();
    } else if let Some(theme) = apply
        && let Some(Overlay::ThemePicker(picker)) = state.overlay.take()
    {
        state.preferences = picker.original_preferences;
        let _ = picker.request.response.send(PromptResponse::Answer(theme));
    }
}

fn select_prompt_choice(request: &InteractivePrompt, selected: &mut Option<usize>, choice: &str) {
    if let Some(index) = request
        .choices
        .iter()
        .position(|candidate| candidate == choice)
    {
        *selected = Some(index);
    }
}

fn select_decision_choice(request: &InteractivePrompt, selected: &mut Option<usize>, allow: bool) {
    if request.kind == InteractivePromptKind::SandboxBoundaryAcknowledgement {
        let index = usize::from(!allow);
        if index < request.choices.len() {
            *selected = Some(index);
        }
    } else {
        select_prompt_choice(request, selected, if allow { "Allow once" } else { "Deny" });
    }
}

fn finish_prompt(state: &mut TuiState) {
    let overlay = state.overlay.take();
    let Some(Overlay::Prompt {
        request,
        input,
        selected,
        ..
    }) = overlay
    else {
        return;
    };
    let answer = input.trim();
    let response = if answer.is_empty() {
        selected
            .and_then(|index| request.choices.get(index))
            .cloned()
            .map(PromptResponse::Answer)
            .unwrap_or(PromptResponse::Cancelled)
    } else if let Ok(index) = answer.parse::<usize>() {
        request
            .choices
            .get(index.saturating_sub(1))
            .cloned()
            .map(PromptResponse::Answer)
            .unwrap_or(PromptResponse::Cancelled)
    } else if request.allow_free_form || request.choices.iter().any(|choice| choice == answer) {
        PromptResponse::Answer(answer.to_owned())
    } else {
        PromptResponse::Cancelled
    };
    let _ = request.response.send(response);
}

pub(super) fn request_older_page(
    state: &mut TuiState,
    host: Arc<dyn InteractiveHost>,
    event_tx: mpsc::Sender<HostEvent>,
) {
    if state.loading_older.is_some() || !state.has_more {
        return;
    }
    let Some(before_sequence) = state.before_sequence else {
        return;
    };
    state.older_page_failed = false;
    let transcript_epoch = state.transcript_epoch;
    state.loading_older = Some(transcript_epoch);
    let session_id = state.session_id.clone();
    tokio::spawn(async move {
        let result = host
            .older_messages(&session_id, before_sequence)
            .await
            .and_then(|page| {
                if page.has_more
                    && (page.messages.is_empty()
                        || page
                            .before_sequence
                            .is_none_or(|cursor| cursor >= before_sequence))
                {
                    return Err(
                        "Older transcript history did not advance its continuation cursor.".into(),
                    );
                }
                Ok(page)
            });
        let _ = event_tx
            .send(HostEvent::OlderPage {
                before_sequence,
                transcript_epoch,
                result,
            })
            .await;
    });
}

pub(super) fn insert_active_text(state: &mut TuiState, text: &str) {
    let text = sanitize_input(text);
    let mut theme_preview = None;
    if let Some(overlay) = state.overlay.as_mut() {
        match overlay {
            Overlay::Prompt {
                request,
                input,
                selected,
                ..
            } if request.kind == InteractivePromptKind::ModelSelection => {
                for character in text.chars() {
                    if input.len() + character.len_utf8() > 128 {
                        break;
                    }
                    input.push(character);
                }
                reconcile_model_picker_selection(request, input, selected);
            }
            Overlay::Prompt { request, input, .. } if !request.kind.uses_decision_dock() => {
                input.push_str(&text);
            }
            Overlay::HistorySearch(search) => {
                search.query.push_str(&text);
                search.reconcile_selection(&state.history);
            }
            Overlay::SessionBrowser(browser) if browser.search_active => {
                browser.query.push_str(&text);
                browser.reconcile_selection();
            }
            Overlay::ModelCatalog(browser) if state.model_catalog_control.is_none() => {
                browser.paste(&text)
            }
            Overlay::ModelCatalog(_) => {}
            Overlay::ThemePicker(picker) if picker.search_active => {
                picker.query.push_str(&text);
                picker.reconcile_selection();
                theme_preview = picker
                    .selected_entry()
                    .map(|entry| entry.preferences.clone());
            }
            Overlay::Prompt { .. }
            | Overlay::ToolDetails(_)
            | Overlay::SessionBrowser(_)
            | Overlay::ThemePicker(_)
            | Overlay::SettingsPicker(_)
            | Overlay::PlanReviewChoice { .. }
            | Overlay::PlanExecutionChoice { .. }
            | Overlay::RecoveryReview(_)
            | Overlay::QueuePaused => {}
        }
    } else {
        state.composer.insert_paste(text);
    }
    if let Some(preview) = theme_preview {
        state.preferences = preview;
    }
}

pub(super) fn submit_line(
    state: &mut TuiState,
    line: String,
    host: Arc<dyn InteractiveHost>,
    event_tx: mpsc::Sender<HostEvent>,
) {
    submit_input(state, line, SubmissionKind::Send, host, event_tx);
}

enum SubmissionKind {
    Send,
    ProviderRetry {
        model: Option<RecoverySendModel>,
        tools_paused: bool,
    },
    Internal,
}

fn submit_input(
    state: &mut TuiState,
    line: String,
    kind: SubmissionKind,
    host: Arc<dyn InteractiveHost>,
    event_tx: mpsc::Sender<HostEvent>,
) {
    let line = crate::contract::normalized_interactive_input(&line).to_owned();
    if line.is_empty() {
        return;
    }
    if let Some(arguments) = crate::support_report::arguments(&line) {
        state.support_report.start(arguments, host);
        return;
    }
    if state.workspace_archiving {
        return;
    }
    if crate::workspace::command(state, &line) {
        return;
    }
    if crate::dictation::command(state, &line, event_tx.clone()) {
        return;
    }
    state.support_report.clear_notice();
    state.dismiss_welcome();
    state.remember_history(&line);
    let command = parse_interactive_command(&line);
    if matches!(
        command,
        InteractiveCommand::Local(LocalCommand::ModelPicker)
    ) && (state.overlay.is_some() || state.model_catalog_control.is_some())
    {
        return;
    }
    if !starts_work(&command) {
        persist_display_input(
            state.session_id.clone(),
            line.clone(),
            Arc::clone(&host),
            event_tx.clone(),
        );
    }

    if state.is_busy()
        && !matches!(
            command,
            InteractiveCommand::Local(
                LocalCommand::Help | LocalCommand::Preferences | LocalCommand::ModelPicker
            )
        )
    {
        if state.queue.len() < MAX_QUEUED_TURNS {
            state.queue.push_back(line);
        } else {
            state.append_entry(error_entry("The future-turn queue is full (8 entries)."));
        }
        return;
    }
    start_input(state, line, kind, host, event_tx);
}

fn persist_display_input(
    session_id: String,
    input: String,
    host: Arc<dyn InteractiveHost>,
    events: mpsc::Sender<HostEvent>,
) {
    tokio::spawn(async move {
        if let Err(error) = host
            .append_history(&session_id, input, events.clone())
            .await
        {
            let _ = events.send(HostEvent::HistoryWarning(error)).await;
        }
    });
}

fn starts_work(command: &InteractiveCommand) -> bool {
    match command {
        InteractiveCommand::Turn(_) | InteractiveCommand::Research(ResearchCommand::Run { .. }) => {
            true
        }
        InteractiveCommand::Runtime(command) => command.starts_session_work(),
        _ => false,
    }
}

pub(super) fn start_line(
    state: &mut TuiState,
    line: String,
    host: Arc<dyn InteractiveHost>,
    event_tx: mpsc::Sender<HostEvent>,
) {
    start_input(state, line, SubmissionKind::Send, host, event_tx);
}

fn start_input(
    state: &mut TuiState,
    line: String,
    kind: SubmissionKind,
    host: Arc<dyn InteractiveHost>,
    event_tx: mpsc::Sender<HostEvent>,
) {
    if let Some(picker) = SettingsPickerState::for_command(&line, state) {
        state.overlay = Some(Overlay::SettingsPicker(picker));
        return;
    }
    let command = parse_interactive_command(&line);
    let submitted_input =
        (!matches!(kind, SubmissionKind::Internal) && starts_work(&command)).then_some(line);
    match command {
        InteractiveCommand::Empty => {}
        InteractiveCommand::Local(command) => handle_local_command(state, command, host, event_tx),
        InteractiveCommand::Runtime(command) => {
            start_host_command_with_input(state, command, submitted_input, host, event_tx);
        }
        InteractiveCommand::Plan(command) => {
            handle_plan_command(state, command, host, event_tx);
        }
        InteractiveCommand::Research(command) => {
            handle_research_command(state, command, submitted_input, host, event_tx);
        }
        InteractiveCommand::Invalid(message) => state.append_entry(error_entry(&message)),
        InteractiveCommand::Turn(prompt) => {
            state.next_prompt.clear();
            if state.mode == InteractiveMode::Research && !state.pending_images.is_empty() {
                state.append_entry(error_entry(
                    "Research mode does not accept image inputs. Use /detach all or switch to Execute or Plan mode.",
                ));
                return;
            }
            if let Some(command) = state.research_turn_command(prompt.clone()) {
                state.append_entry(user_entry(&prompt, TranscriptKind::User));
                start_host_command_with_input(state, command, submitted_input, host, event_tx);
                return;
            }
            let mut request = match state.run_request(prompt.clone()) {
                Ok(request) => request,
                Err(error) => {
                    state.append_entry(error_entry(&error));
                    return;
                }
            };
            request.submitted_input = submitted_input;
            let is_send = matches!(kind, SubmissionKind::Send);
            let mut control = RunControl::interruptible();
            if let SubmissionKind::ProviderRetry {
                model,
                tools_paused,
            } = kind
            {
                request.recovery_model = model;
                if tools_paused {
                    control = control.with_tools_paused();
                }
            }
            if state.session_saved && is_send && request.mode == AgentRunMode::Execute {
                state.provider_recovery = None;
                state.operation = Some(OperationKind::PreparingSend);
                state.control = Some(control.clone());
                state.activity = Some("checking conversation".into());
                tokio::spawn(async move {
                    let result = if control.is_cancelled() {
                        Err("Send cancelled before it started.".into())
                    } else {
                        host.prepare_send(&request).await
                    };
                    let _ = event_tx
                        .send(HostEvent::SendPrepared {
                            request: Box::new(request),
                            control,
                            result,
                        })
                        .await;
                });
            } else {
                start_prepared_run(state, request, host, event_tx, control);
            }
        }
    }
}

pub(super) fn start_prepared_run(
    state: &mut TuiState,
    request: InteractiveRunRequest,
    host: Arc<dyn InteractiveHost>,
    event_tx: mpsc::Sender<HostEvent>,
    control: RunControl,
) {
    state.append_entry(user_entry_with_images(
        &request.prompt,
        &request.images,
        TranscriptKind::User,
    ));
    state.provider_recovery = None;
    state.run_recovery_model.clone_from(&request.recovery_model);
    state.operation = Some(OperationKind::Run);
    state.begin_run_usage(true);
    state.started_at = Some(Instant::now());
    state.activity = Some("waiting for model".into());
    state.control = Some(control.clone());
    tokio::spawn(async move {
        let result = host
            .run_turn(request, event_tx.clone(), control)
            .await
            .map(OperationResult::Run);
        let _ = event_tx
            .send(HostEvent::OperationFinished(Box::new(result)))
            .await;
    });
}

pub(super) fn start_host_command(
    state: &mut TuiState,
    command: RuntimeCommand,
    host: Arc<dyn InteractiveHost>,
    event_tx: mpsc::Sender<HostEvent>,
) {
    start_host_command_with_input(state, command, None, host, event_tx);
}

fn start_host_command_with_input(
    state: &mut TuiState,
    command: RuntimeCommand,
    mut submitted_input: Option<String>,
    host: Arc<dyn InteractiveHost>,
    event_tx: mpsc::Sender<HostEvent>,
) {
    if !command.starts_session_work()
        && let Some(input) = submitted_input.take()
    {
        // Research mode can translate a plain input such as `list` into a read-only command.
        persist_display_input(
            state.session_id.clone(),
            input,
            Arc::clone(&host),
            event_tx.clone(),
        );
    }
    state.provider_recovery = None;
    state.operation = Some(OperationKind::Command);
    state.begin_run_usage(command_starts_run_usage(&command));
    state.started_at = Some(Instant::now());
    state.activity = Some(if let RuntimeCommand::Shell { command } = &command {
        state.append_entry(TranscriptEntry {
            sequence: None,
            kind: TranscriptKind::Tool,
            document: PresentationDocument::from_block(PresentationBlock::Verbatim(format!(
                "!{command}"
            ))),
            temporary: false,
        });
        "running shell command".into()
    } else {
        format!("running /{}", runtime_command_name(&command))
    });
    let session_id = state.session_id.clone();
    let sticky_skills = state.sticky_skills.clone();
    let control = if matches!(&command, RuntimeCommand::Known { name, arguments }
        if name == "goal" && arguments.starts_with("resume "))
    {
        RunControl::interruptible()
    } else {
        RunControl::default()
    };
    state.control = Some(control.clone());
    let task_tx = event_tx.clone();
    tokio::spawn(async move {
        let result = host
            .execute_command(
                command,
                &session_id,
                &sticky_skills,
                submitted_input,
                task_tx.clone(),
                control,
            )
            .await
            .map(OperationResult::Command);
        let _ = task_tx
            .send(HostEvent::OperationFinished(Box::new(result)))
            .await;
    });
}

fn handle_plan_command(
    state: &mut TuiState,
    command: PlanCommand,
    host: Arc<dyn InteractiveHost>,
    event_tx: mpsc::Sender<HostEvent>,
) {
    match command {
        PlanCommand::Toggle => {
            state.mode = if state.mode == InteractiveMode::Plan {
                InteractiveMode::Execute
            } else {
                InteractiveMode::Plan
            };
            append_plan_status(state);
        }
        PlanCommand::On => {
            state.mode = InteractiveMode::Plan;
            append_plan_status(state);
        }
        PlanCommand::Off => {
            state.mode = InteractiveMode::Execute;
            append_plan_status(state);
        }
        PlanCommand::Status => append_plan_status(state),
        PlanCommand::New => {
            state.mode = InteractiveMode::Plan;
            state.selected_plan = None;
            append_plan_status(state);
        }
        PlanCommand::List => start_host_command(
            state,
            RuntimeCommand::Plan(PlanHostCommand::List),
            host,
            event_tx,
        ),
        PlanCommand::Use { plan_id } => start_host_command(
            state,
            RuntimeCommand::Plan(PlanHostCommand::Use { plan_id }),
            host,
            event_tx,
        ),
        PlanCommand::Show { plan_id } => {
            let plan_id =
                plan_id.or_else(|| state.selected_plan.as_ref().map(|plan| plan.id.clone()));
            let Some(plan_id) = plan_id else {
                state.append_entry(error_entry(
                    "No plan is selected. Use /plan show PLAN_ID or /plan use PLAN_ID.",
                ));
                return;
            };
            start_host_command(
                state,
                RuntimeCommand::Plan(PlanHostCommand::Show { plan_id }),
                host,
                event_tx,
            );
        }
        PlanCommand::Approve => {
            let Some(plan) = selected_draft(state, "approve") else {
                return;
            };
            state.open_plan_execution_after_approval = true;
            start_host_command(
                state,
                RuntimeCommand::Plan(PlanHostCommand::Approve {
                    plan_id: plan.id,
                    revision: plan.revision,
                }),
                host,
                event_tx,
            );
        }
        PlanCommand::Discard => {
            let Some(plan) = selected_actionable_plan(state, "discard") else {
                return;
            };
            start_host_command(
                state,
                RuntimeCommand::Plan(PlanHostCommand::Discard {
                    plan_id: plan.id,
                    revision: plan.revision,
                }),
                host,
                event_tx,
            );
        }
        PlanCommand::Execute { strategy } => {
            let Some(plan) = selected_approved_plan(state) else {
                return;
            };
            if let Some(strategy) = strategy {
                start_plan_execution(
                    state,
                    InteractivePlanExecutionRequest {
                        session_id: state.session_id.clone(),
                        plan_id: plan.id,
                        revision: plan.revision,
                        strategy,
                    },
                    host,
                    event_tx,
                );
            } else {
                state.overlay = Some(Overlay::PlanExecutionChoice {
                    plan,
                    selected: None,
                });
            }
        }
    }
}

fn handle_research_command(
    state: &mut TuiState,
    command: ResearchCommand,
    submitted_input: Option<String>,
    host: Arc<dyn InteractiveHost>,
    event_tx: mpsc::Sender<HostEvent>,
) {
    match command {
        ResearchCommand::Toggle => {
            state.mode = if state.mode == InteractiveMode::Research {
                InteractiveMode::Execute
            } else {
                InteractiveMode::Research
            };
            append_research_status(state);
        }
        ResearchCommand::On => {
            state.mode = InteractiveMode::Research;
            append_research_status(state);
        }
        ResearchCommand::Off => {
            state.mode = InteractiveMode::Execute;
            append_research_status(state);
        }
        ResearchCommand::Status => append_research_status(state),
        ResearchCommand::List => start_host_command(
            state,
            RuntimeCommand::Known {
                name: "research".into(),
                arguments: "list".into(),
            },
            host,
            event_tx,
        ),
        ResearchCommand::Run { question } => start_host_command_with_input(
            state,
            RuntimeCommand::Known {
                name: "research".into(),
                arguments: question,
            },
            submitted_input,
            host,
            event_tx,
        ),
    }
}

fn selected_draft(state: &mut TuiState, action: &str) -> Option<PlanRecord> {
    let Some(plan) = state.selected_plan.clone() else {
        state.append_entry(error_entry(&format!(
            "No plan is selected. Use /plan use PLAN_ID before /plan {action}."
        )));
        return None;
    };
    if plan.status != PlanStatus::Draft {
        state.append_entry(error_entry(&format!(
            "Plan {} is {} and cannot be used for /plan {action}.",
            short_plan_id(&plan.id),
            plan_status_label(plan.status)
        )));
        return None;
    }
    Some(plan)
}

fn selected_actionable_plan(state: &mut TuiState, action: &str) -> Option<PlanRecord> {
    let Some(plan) = state.selected_plan.clone() else {
        state.append_entry(error_entry(&format!(
            "No plan is selected. Use /plan use PLAN_ID before /plan {action}."
        )));
        return None;
    };
    if !matches!(plan.status, PlanStatus::Draft | PlanStatus::Approved) {
        state.append_entry(error_entry(&format!(
            "Plan {} is {} and cannot be used for /plan {action}.",
            short_plan_id(&plan.id),
            plan_status_label(plan.status)
        )));
        return None;
    }
    Some(plan)
}

fn selected_approved_plan(state: &mut TuiState) -> Option<PlanRecord> {
    let Some(plan) = state.selected_plan.clone() else {
        state.append_entry(error_entry(
            "No plan is selected. Use /plan use PLAN_ID before /plan execute.",
        ));
        return None;
    };
    if plan.status != PlanStatus::Approved {
        state.append_entry(error_entry(&format!(
            "Plan {} is {}. Approve it before execution.",
            short_plan_id(&plan.id),
            plan_status_label(plan.status)
        )));
        return None;
    }
    Some(plan)
}

fn start_plan_execution(
    state: &mut TuiState,
    request: InteractivePlanExecutionRequest,
    host: Arc<dyn InteractiveHost>,
    event_tx: mpsc::Sender<HostEvent>,
) {
    state.operation = Some(OperationKind::Run);
    state.begin_run_usage(true);
    state.started_at = Some(Instant::now());
    state.activity = Some(match request.strategy {
        PlanExecutionStrategy::Direct => "executing approved plan".into(),
        PlanExecutionStrategy::Goal { max_iterations } => {
            format!("running approved plan in Goal Mode ({max_iterations} iterations)")
        }
    });
    let control = RunControl::interruptible();
    state.control = Some(control.clone());
    let task_tx = event_tx.clone();
    tokio::spawn(async move {
        let result = host
            .run_plan_execution(request, task_tx.clone(), control)
            .await
            .map(OperationResult::PlanExecution);
        let _ = task_tx
            .send(HostEvent::OperationFinished(Box::new(result)))
            .await;
    });
}

pub(super) fn append_plan_status(state: &mut TuiState) {
    let document = plan_status_document(state.mode, state.selected_plan.as_ref());
    if state
        .transcript
        .last()
        .is_some_and(|entry| entry.kind == TranscriptKind::Command && entry.document == document)
    {
        return;
    }
    state.append_entry(TranscriptEntry {
        sequence: None,
        kind: TranscriptKind::Command,
        document,
        temporary: false,
    });
}

fn append_research_status(state: &mut TuiState) {
    state.append_entry(TranscriptEntry {
        sequence: None,
        kind: TranscriptKind::Command,
        document: research_status_document(state.mode),
        temporary: false,
    });
}

pub(super) fn handle_local_command(
    state: &mut TuiState,
    command: LocalCommand,
    host: Arc<dyn InteractiveHost>,
    event_tx: mpsc::Sender<HostEvent>,
) {
    match command {
        LocalCommand::Exit => state.should_exit = true,
        LocalCommand::Help => {
            let document = help_document(&state.completions);
            state.append_entry(TranscriptEntry {
                sequence: None,
                kind: TranscriptKind::Command,
                document,
                temporary: false,
            });
        }
        LocalCommand::ModelPicker => crate::model_catalog::open(state, host, event_tx),
        LocalCommand::Preferences => state.append_entry(TranscriptEntry {
            sequence: None,
            kind: TranscriptKind::Command,
            document: preferences_document(&state.preferences),
            temporary: false,
        }),
        LocalCommand::ProviderDiagnostics(enabled) => {
            state.provider_response_diagnostics = enabled;
            state.append_entry(TranscriptEntry {
                sequence: None,
                kind: TranscriptKind::Command,
                document: provider_diagnostics_document(enabled),
                temporary: false,
            });
        }
        LocalCommand::Attach(path) => {
            if state.pending_images.len() >= 16 {
                state.append_entry(error_entry("At most 16 images may be pending."));
                return;
            }
            state.operation = Some(OperationKind::Command);
            state.activity = Some("validating image attachment".into());
            let task_tx = event_tx.clone();
            tokio::spawn(async move {
                let result = host.attach_image(&path).await;
                let _ = task_tx.send(HostEvent::AttachmentFinished(result)).await;
            });
        }
        LocalCommand::Attachments => {
            state.append_entry(TranscriptEntry {
                sequence: None,
                kind: TranscriptKind::Command,
                document: attachments_document(&state.pending_images),
                temporary: false,
            });
        }
        LocalCommand::Detach(target) => {
            let result = match target {
                AttachmentDetach::All => {
                    let count = state.pending_images.len();
                    state.pending_images.clear();
                    format!("Removed {count} pending image attachment(s).")
                }
                AttachmentDetach::Index(index)
                    if index > 0 && index <= state.pending_images.len() =>
                {
                    let image = state.pending_images.remove(index - 1);
                    format!("Removed pending image {index}: {}.", image.file_name)
                }
                AttachmentDetach::Index(_) => {
                    state.append_entry(error_entry("Pending attachment index is out of range."));
                    return;
                }
            };
            state.append_entry(TranscriptEntry {
                sequence: None,
                kind: TranscriptKind::Command,
                document: PresentationDocument::from_block(PresentationBlock::Text(result)),
                temporary: false,
            });
        }
        LocalCommand::SavePreferences | LocalCommand::ResetPreferences => {
            let preferences = if command == LocalCommand::ResetPreferences {
                TerminalPreferences::default()
            } else {
                state.preferences.clone()
            };
            state.operation = Some(OperationKind::Command);
            state.activity = Some("saving terminal preferences".into());
            let control = RunControl::default();
            state.control = Some(control.clone());
            let task_tx = event_tx.clone();
            let session_id = state.session_id.clone();
            tokio::spawn(async move {
                let result = host
                    .save_preferences(&session_id, preferences, task_tx.clone(), control)
                    .await
                    .map(|preferences| {
                        OperationResult::Command(HostCommandResult {
                            document: preferences_document(&preferences),
                            recovery_review: None,
                            session: None,
                            preferences: Some(preferences),
                            completions: None,
                            sticky_skills: None,
                            footer: None,
                            plan_selection: PlanSelectionUpdate::Unchanged,
                            continue_queue: true,
                            clear_transcript: false,
                        })
                    });
                let _ = task_tx
                    .send(HostEvent::OperationFinished(Box::new(result)))
                    .await;
            });
        }
    }
}

pub(super) fn handle_host_event(state: &mut TuiState, event: HostEvent) {
    if matches!(
        &event,
        HostEvent::SessionBrowser(_) | HostEvent::ThemePicker(_)
    ) && matches!(state.overlay, Some(Overlay::ToolDetails(_)))
    {
        state.overlay = None;
        state.text_selection.clear();
    }
    match event {
        HostEvent::NextPrompt {
            session_id,
            generation,
            text,
            auxiliary_tokens,
        } => crate::next_prompt::apply_next_prompt(
            state,
            session_id,
            generation,
            text,
            auxiliary_tokens,
        ),
        HostEvent::Sidebar {
            session_id,
            session_epoch,
            result,
        } => {
            if session_id == state.session_id && session_epoch == state.transcript_epoch {
                state.sidebar.refresh(result);
            }
        }
        HostEvent::ModelCatalogUpdated {
            session_id,
            generation,
            update,
        } => crate::model_catalog::updated(state, session_id, generation, update),
        HostEvent::Dictation {
            generation,
            action,
            result,
        } => crate::dictation::apply(state, generation, action, result),
        HostEvent::DictationSettings(result) => {
            state.dictation.pending = false;
            match result {
                Ok(message) => state.append_plain(TranscriptKind::Command, &message),
                Err(error) => state.append_plain(TranscriptKind::Error, &error),
            }
        }
        HostEvent::Run(envelope) => handle_run_event(state, envelope),
        HostEvent::SessionSaved { session_id } => {
            if session_id == state.session_id {
                state.session_saved = true;
            }
        }
        HostEvent::Subagents {
            session_id,
            revision,
            session_epoch,
            result,
        } => {
            if session_id == state.session_id && session_epoch == state.transcript_epoch {
                state.agents.refresh(&session_id, revision, result);
            }
        }
        HostEvent::Notice(document) => {
            state.append_entry(TranscriptEntry {
                sequence: None,
                kind: TranscriptKind::Command,
                document,
                temporary: false,
            });
        }
        HostEvent::Prompt(request) => receive_prompt(state, request),
        HostEvent::ControlledPrompt { request, control } => {
            if control.is_cancelled() {
                let _ = request.response.send(PromptResponse::Cancelled);
            } else {
                receive_prompt(state, request);
            }
        }
        HostEvent::SessionBrowser(request) => {
            if state.overlay.is_some() {
                let _ = request.response.send(PromptResponse::Cancelled);
            } else {
                state.overlay = Some(Overlay::SessionBrowser(SessionBrowserState::new(request)));
            }
        }
        HostEvent::ThemePicker(request) => {
            if state.overlay.is_some() {
                let _ = request.response.send(PromptResponse::Cancelled);
            } else {
                let picker = ThemePickerState::new(request, state.preferences.clone());
                if let Some(entry) = picker.selected_entry() {
                    state.preferences = entry.preferences.clone();
                }
                state.overlay = Some(Overlay::ThemePicker(picker));
            }
        }
        HostEvent::SkillCompletionsChanged | HostEvent::SendPrepared { .. } => {}
        HostEvent::HistoryWarning(error) => {
            state.append_entry(error_entry(&format!("History was not persisted: {error}")))
        }
        HostEvent::OlderPage {
            before_sequence,
            transcript_epoch,
            result,
        } => {
            if state.loading_older != Some(transcript_epoch)
                || state.before_sequence != Some(before_sequence)
            {
                return;
            }
            if matches!(state.overlay, Some(Overlay::ToolDetails(_))) {
                state.overlay = None;
            }
            state.tool_click = None;
            state.loading_older = None;
            match result {
                Ok(page) => {
                    state.older_page_failed = false;
                    state.prepend_page(page);
                }
                Err(error) => {
                    state.older_page_failed = true;
                    state.append_entry(error_entry(&format!(
                        "Older transcript messages could not be loaded: {error}"
                    )));
                }
            }
        }
        HostEvent::SandboxBoundaryAcknowledgement(result) => {
            state.sandbox_boundary_acknowledgement_in_progress = false;
            state.pending_sandbox_boundary_acknowledgement = None;
            match result {
                Ok(Some(mode)) => state.append_entry(TranscriptEntry {
                    sequence: None,
                    kind: TranscriptKind::Command,
                    document: PresentationDocument::from_block(PresentationBlock::Markdown(
                        format!(
                            "Acknowledged `{}` for this TUI session. Process effects still require normal policy authorization and approvals.",
                            mode.as_backend()
                        ),
                    )),
                    temporary: false,
                }),
                Ok(None) => state.append_entry(error_entry(
                    "Process execution remains blocked because the configured direct-execution boundary was not acknowledged.",
                )),
                Err(error) => state.append_entry(error_entry(&format!(
                    "Sandbox boundary acknowledgement failed: {error}"
                ))),
            }
        }
        HostEvent::OperationFinished(result) => {
            state.cancel_pending_prompts();
            state.sidebar.finish_calls();
            if matches!(
                state.overlay,
                Some(Overlay::Prompt { .. } | Overlay::SessionBrowser(_) | Overlay::ThemePicker(_))
            ) {
                state.cancel_overlay();
            }
            let result = *result;
            let failed_run = state.operation == Some(OperationKind::Run) && result.is_err();
            finish_provider_failure(state, failed_run);
            state.run_recovery_model = None;
            state.operation = None;
            let stop_requested = state
                .control
                .take()
                .is_some_and(|control| control.is_cancelled());
            state.activity = None;
            state.provider_retry = None;
            state.started_at = None;
            let successful = match result {
                Ok(OperationResult::Command(result)) => {
                    let open_execution =
                        std::mem::take(&mut state.open_plan_execution_after_approval);
                    let continue_queue = apply_command_result(state, result);
                    if open_execution {
                        offer_plan_execution_choice(state);
                    }
                    continue_queue
                }
                Ok(OperationResult::Run(HostRunResult {
                    outcome: AgentRunOutcome::Completed { result },
                    footer,
                    plan_selection,
                })) => {
                    state.pending_images.clear();
                    let selection_valid = apply_plan_selection(state, plan_selection);
                    finalize_assistant(state, &result.output);
                    state.next_prompt.completed(&result);
                    state.composer.completion_hidden = false;
                    state.replace_footer(footer);
                    if selection_valid {
                        offer_plan_review(state);
                    }
                    selection_valid
                }
                Ok(OperationResult::Run(HostRunResult {
                    outcome: AgentRunOutcome::Cancelled { .. },
                    footer,
                    plan_selection,
                })) => {
                    state.pending_images.clear();
                    apply_plan_selection(state, plan_selection);
                    state.replace_footer(footer);
                    state.append_entry(TranscriptEntry {
                        sequence: None,
                        kind: TranscriptKind::Command,
                        document: PresentationDocument::from_block(PresentationBlock::Card {
                            title: "Run cancelled".into(),
                            tone: PresentationTone::Warning,
                            body: vec![PresentationBlock::Text(
                                "No new effect will start. Any active effect settled first.".into(),
                            )],
                        }),
                        temporary: false,
                    });
                    false
                }
                Ok(OperationResult::PlanExecution(result)) => {
                    let session_matches = result.plan.session_id == state.session_id;
                    if !session_matches {
                        state.append_entry(error_entry(
                            "The host returned consumed-plan evidence for a different session.",
                        ));
                    }
                    let selection_valid = apply_plan_selection(state, result.plan_selection);
                    state.replace_footer(result.footer);
                    if !result.document.is_empty() {
                        state.append_entry(TranscriptEntry {
                            sequence: None,
                            kind: TranscriptKind::Command,
                            document: result.document,
                            temporary: false,
                        });
                    }
                    match result.outcome {
                        HostPlanExecutionOutcome::CancelledBeforeStart => {
                            state.append_entry(TranscriptEntry {
                                sequence: None,
                                kind: TranscriptKind::Command,
                                document: PresentationDocument::from_block(
                                    PresentationBlock::Card {
                                        title: "Plan execution cancelled".into(),
                                        tone: PresentationTone::Warning,
                                        body: vec![PresentationBlock::Text(
                                            "The plan was not consumed. Plan mode and the current selection remain active.".into(),
                                        )],
                                    },
                                ),
                                temporary: false,
                            });
                            false
                        }
                        HostPlanExecutionOutcome::FailedBeforeConsumption(error) => {
                            state.append_entry(error_entry(&format!(
                                "Plan execution failed before consumption: {error}"
                            )));
                            false
                        }
                        HostPlanExecutionOutcome::Completed => {
                            state.mode = InteractiveMode::Execute;
                            state.selected_plan = None;
                            session_matches && selection_valid
                        }
                        HostPlanExecutionOutcome::CancelledAfterConsumption => {
                            state.mode = InteractiveMode::Execute;
                            state.selected_plan = None;
                            state.append_entry(TranscriptEntry {
                                sequence: None,
                                kind: TranscriptKind::Command,
                                document: PresentationDocument::from_block(
                                    PresentationBlock::Card {
                                        title: "Plan execution cancelled".into(),
                                        tone: PresentationTone::Warning,
                                        body: vec![PresentationBlock::Text(
                                            "The plan was already consumed. Inspect /plans before starting new work.".into(),
                                        )],
                                    },
                                ),
                                temporary: false,
                            });
                            false
                        }
                        HostPlanExecutionOutcome::FailedAfterConsumption(error) => {
                            state.mode = InteractiveMode::Execute;
                            state.selected_plan = None;
                            state.append_entry(error_entry(&format!(
                                "Plan execution failed after consumption: {error}"
                            )));
                            false
                        }
                        HostPlanExecutionOutcome::ConsumedOutcomeUnknown(error) => {
                            state.mode = InteractiveMode::Execute;
                            state.selected_plan = None;
                            state.append_entry(error_entry(&format!(
                                "The plan was consumed, but its execution outcome is unknown: {error}. Inspect /plans and linked run or Goal evidence before retrying."
                            )));
                            false
                        }
                        HostPlanExecutionOutcome::OutcomeUnknown(error) => {
                            state.mode = InteractiveMode::Execute;
                            state.selected_plan = None;
                            state.append_entry(error_entry(&format!(
                                "Plan execution outcome is unknown: {error}. Inspect /plans before retrying."
                            )));
                            false
                        }
                    }
                }
                Err(error) => {
                    state.open_plan_execution_after_approval = false;
                    state.footer.status = "error".into();
                    state.append_entry(error_entry(&format!("Operation failed: {error}")));
                    false
                }
            };
            state.finish_run_usage();
            if successful && !stop_requested && !state.queue_paused {
                // The event loop starts this on its next key/tick iteration through a
                // synthetic queue drain in `draw`; this avoids re-entrant host spawning.
            } else if !state.queue.is_empty() {
                state.queue_paused = true;
                // A guided plan decision must survive the pause. Plan lifecycle work
                // remains eligible to start while ordinary queued prompts stay paused.
                if state.overlay.is_none() {
                    state.overlay = Some(Overlay::QueuePaused);
                }
            }
        }
        HostEvent::AttachmentFinished(result) => {
            state.operation = None;
            state.activity = None;
            state.provider_retry = None;
            state.started_at = None;
            match result {
                Ok(image) => {
                    let combined = state
                        .pending_images
                        .iter()
                        .map(|image| image.size_bytes)
                        .fold(image.size_bytes, u64::saturating_add);
                    if state.pending_images.len() >= 16 || combined > 32 * 1_048_576 {
                        state.append_entry(error_entry(
                            "Pending images exceed the 16-image or 32 MiB bound.",
                        ));
                    } else {
                        state.pending_images.push(image);
                        state.append_entry(TranscriptEntry {
                            sequence: None,
                            kind: TranscriptKind::Command,
                            document: attachments_document(&state.pending_images),
                            temporary: false,
                        });
                    }
                }
                Err(error) => state.append_entry(error_entry(&error)),
            }
        }
        HostEvent::PreviewFinished { image, result } => {
            state.preview_loading.remove(&image.sha256);
            match result {
                Ok(decoded) => state.preview_cache.insert(image.sha256, *decoded),
                Err(error) => {
                    state.preview_failures.insert(image.sha256, error);
                }
            }
        }
    }
}

fn receive_prompt(state: &mut TuiState, request: InteractivePrompt) {
    // Read-only inspection must never postpone an authority decision.
    if matches!(
        state.overlay,
        Some(Overlay::ToolDetails(_) | Overlay::ModelCatalog(_))
    ) {
        state.overlay = None;
        state.text_selection.clear();
    }
    if state.overlay.is_none() {
        show_prompt(state, request);
    } else if state.pending_prompts.len() < MAX_QUEUED_TURNS {
        state.pending_prompts.push_back(request);
    } else {
        let _ = request.response.send(PromptResponse::Cancelled);
    }
}

fn show_prompt(state: &mut TuiState, request: InteractivePrompt) {
    let selected = request
        .initial_choice
        .filter(|index| *index < request.choices.len());
    state.overlay = Some(Overlay::Prompt {
        request,
        input: String::new(),
        selected,
        approval_section: ApprovalSection::Summary,
        document_scroll: 0,
    });
}

pub(super) fn show_queued_prompt(state: &mut TuiState) {
    if state.overlay.is_none()
        && let Some(request) = state.pending_prompts.pop_front()
    {
        show_prompt(state, request);
    }
}

fn offer_plan_review(state: &mut TuiState) {
    if state.mode != InteractiveMode::Plan || state.overlay.is_some() {
        return;
    }
    let Some(plan) = state
        .selected_plan
        .as_ref()
        .filter(|plan| plan.status == PlanStatus::Draft)
        .cloned()
    else {
        return;
    };
    state.overlay = Some(Overlay::PlanReviewChoice {
        plan,
        selected: None,
    });
}

fn offer_plan_execution_choice(state: &mut TuiState) {
    if state.mode != InteractiveMode::Plan || state.overlay.is_some() {
        return;
    }
    let Some(plan) = state
        .selected_plan
        .as_ref()
        .filter(|plan| plan.status == PlanStatus::Approved)
        .cloned()
    else {
        return;
    };
    state.overlay = Some(Overlay::PlanExecutionChoice {
        plan,
        selected: None,
    });
}

pub(super) fn handle_run_event(state: &mut TuiState, envelope: RunEventEnvelope) {
    if let RunEvent::SubagentUpdated { job } = &envelope.event {
        if envelope.session_id != state.session_id
            || job.session_id != state.session_id
            || job.parent_run_id != envelope.run_id
        {
            return;
        }
        state.agents.update(job);
    }
    if state.run_usage.observe(&envelope) {
        state.footer.usage = state.run_usage.current().cloned();
    }
    if envelope.session_id == state.session_id {
        state.sidebar.observe(&envelope.event);
    }
    observe_provider_failure(state, &envelope);
    let event = envelope.event;
    if !matches!(
        &event,
        RunEvent::Provider {
            event: ProviderEvent::Retry { .. }
        }
    ) {
        state.provider_retry = None;
    }
    match &event {
        RunEvent::Provider {
            event: ProviderEvent::Retry { retry },
        } => {
            if state
                .control
                .as_ref()
                .is_some_and(|control| control.is_cancelled())
            {
                return;
            }
            if retry.state == colossus_contracts::ProviderRetryState::Recovered {
                state.provider_retry = None;
                state.activity = Some("waiting for model".into());
            } else if state.operation.is_some()
                && !state
                    .control
                    .as_ref()
                    .is_some_and(|control| control.is_cancelled())
            {
                state.provider_retry = Some(retry.clone());
            }
            return;
        }
        RunEvent::Provider {
            event: ProviderEvent::ModelDelta { text },
        } if state.preferences.stream_mode != colossus_contracts::StreamDisplayMode::Off => {
            update_streaming_assistant(state, text);
            return;
        }
        RunEvent::Provider {
            event: ProviderEvent::FinalOutput { text },
        } => {
            finalize_assistant(state, text);
            return;
        }
        RunEvent::Phase {
            phase,
            action,
            elapsed_seconds,
            ..
        } => {
            state.activity = Some(action.clone().unwrap_or_else(|| {
                format!(
                    "{} ({elapsed_seconds:.1}s)",
                    format!("{phase:?}").to_lowercase()
                )
            }));
            return;
        }
        RunEvent::ToolStarted { call, .. } => {
            finalize_intermediate_assistant_output(state);
            state.activity = Some(format!(
                "running {}",
                colossus_presentation::tool_display_name(&call.name, &call.arguments)
            ));
            state
                .active_calls
                .insert(call.call_id.clone(), call.clone());
            return;
        }
        RunEvent::SubagentUpdated { job } if job.status == SubagentStatus::Running => {
            state.activity = Some(format!("child agent {} running", job.id));
        }
        RunEvent::PlanWritten { plan } => {
            apply_plan_selection(state, PlanSelectionUpdate::Set(Box::new(plan.clone())));
        }
        _ => {}
    }

    let (kind, call) = match &event {
        RunEvent::ToolCompleted { result, .. } => {
            finalize_intermediate_assistant_output(state);
            (
                if result.exit_code == 0 {
                    TranscriptKind::Tool
                } else {
                    TranscriptKind::Error
                },
                state.active_calls.remove(&result.call_id),
            )
        }
        RunEvent::ToolCancelled { call, .. } => {
            finalize_intermediate_assistant_output(state);
            state.active_calls.remove(&call.call_id);
            (TranscriptKind::Tool, None)
        }
        RunEvent::SubagentUpdated { .. } => (TranscriptKind::Tool, None),
        RunEvent::Error { .. } => (TranscriptKind::Error, None),
        RunEvent::PlanWritten { .. } => (TranscriptKind::Command, None),
        RunEvent::Provider {
            event: ProviderEvent::ReasoningSummary { .. },
        } => (TranscriptKind::Assistant, None),
        RunEvent::Provider {
            event: ProviderEvent::Usage { .. },
        } => (TranscriptKind::Command, None),
        RunEvent::Provider { .. } => return,
        RunEvent::Phase { .. } | RunEvent::ToolStarted { .. } => return,
    };
    let source = TranscriptRenderSource::live(event, call);
    let kind = if matches!(
        source.phase(),
        Some(
            colossus_presentation::ToolActivityPhase::Failed
                | colossus_presentation::ToolActivityPhase::OutcomeUnknown
        )
    ) {
        TranscriptKind::Error
    } else {
        kind
    };
    if let Some(document) = source.render(&state.preferences) {
        state.append_entry_with_source(
            TranscriptEntry {
                sequence: None,
                kind,
                document,
                temporary: false,
            },
            Some(source),
        );
    }
}

pub(super) fn apply_command_result(state: &mut TuiState, result: HostCommandResult) -> bool {
    let continue_queue = result.continue_queue;
    if result.clear_transcript {
        state.transcript_mut().clear();
        state.transcript_sources.clear();
        state.security_posture_entry = None;
        state.transcript_epoch = state.transcript_epoch.wrapping_add(1);
        state.native_history_pages_loaded = 0;
        state.loading_older = None;
        state.older_page_failed = false;
        state.end();
    }
    if !result.document.is_empty() {
        state.append_entry(TranscriptEntry {
            sequence: None,
            kind: TranscriptKind::Command,
            document: result.document,
            temporary: false,
        });
    }
    if let Some((session_id, page, pending_sandbox_boundary_acknowledgement)) = result.session {
        state.session_saved = true;
        state.sidebar = crate::sidebar::SidebarState::default();
        if state.session_id != session_id {
            state.next_prompt.clear();
            state.sticky_skills.clear();
            state.agents = crate::agents::AgentTree::default();
            state.run_usage = RunUsageState::restored(&session_id, None);
            state.footer.usage = None;
            state.footer.model_revision = 0;
            if let Some(control) = state.model_catalog_control.take() {
                control.cancel();
            }
        }
        state.session_id = session_id;
        state.provider_recovery = None;
        state.pending_sandbox_boundary_acknowledgement = pending_sandbox_boundary_acknowledgement;
        state.selected_plan = None;
        state.replace_transcript_page(page);
    }
    if let Some(preferences) = result.preferences {
        state.set_preferences(preferences);
    }
    if let Some(completions) = result.completions {
        state.set_completions(completions);
    }
    if let Some(sticky_skills) = result.sticky_skills {
        state.sticky_skills = sticky_skills;
    }
    if let Some(footer) = result.footer {
        state.replace_command_footer(footer);
    }
    if let Some(link) = result.recovery_review
        && link.session_id == state.session_id
        && state.overlay.is_none()
    {
        crate::recovery_review::RecoveryReview::open(state, link, None);
    }
    apply_plan_selection(state, result.plan_selection) && continue_queue
}

fn apply_plan_selection(state: &mut TuiState, update: PlanSelectionUpdate) -> bool {
    if let Err(error) = state.apply_plan_selection(update) {
        state.append_entry(error_entry(&error));
        false
    } else {
        true
    }
}

pub(super) fn update_streaming_assistant(state: &mut TuiState, delta: &str) {
    let old_line_count = if state.scroll_from_bottom > 0 {
        transcript_lines(state, state.transcript_width).len()
    } else {
        0
    };
    if let Some(entry) = state.transcript.last_mut()
        && entry.temporary
        && entry.kind == TranscriptKind::Assistant
        && let Some(PresentationBlock::Text(text)) = entry.document.blocks.first_mut()
    {
        text.push_str(delta);
        state.transcript_layout = None;
        if state.scroll_from_bottom > 0 {
            state.preserve_scroll_after_line_change(old_line_count);
        }
        return;
    }
    state.append_entry(TranscriptEntry {
        sequence: None,
        kind: TranscriptKind::Assistant,
        document: PresentationDocument::from_block(PresentationBlock::Text(delta.into())),
        temporary: true,
    });
}

fn finalize_intermediate_assistant_output(state: &mut TuiState) {
    let old_line_count = if state.scroll_from_bottom > 0 {
        transcript_lines(state, state.transcript_width).len()
    } else {
        0
    };
    let render_as_markdown =
        state.preferences.stream_mode != colossus_contracts::StreamDisplayMode::Raw;
    let mut changed = false;
    for entry in &mut state.transcript {
        if !entry.temporary || entry.kind != TranscriptKind::Assistant {
            continue;
        }
        if render_as_markdown && entry.document.blocks.len() == 1 {
            let markdown = match &entry.document.blocks[0] {
                PresentationBlock::Text(text) => Some(text.clone()),
                _ => None,
            };
            if let Some(markdown) = markdown {
                entry.document.blocks[0] = PresentationBlock::Markdown(markdown);
            }
        }
        entry.temporary = false;
        changed = true;
    }
    if changed {
        state.transcript_layout = None;
        if state.scroll_from_bottom > 0 {
            state.preserve_scroll_after_line_change(old_line_count);
        }
    }
}

pub(super) fn finalize_assistant(state: &mut TuiState, output: &str) {
    let old_line_count = if state.scroll_from_bottom > 0 {
        transcript_lines(state, state.transcript_width).len()
    } else {
        0
    };
    if let Some(entry) = state.transcript.last_mut()
        && entry.temporary
        && entry.kind == TranscriptKind::Assistant
    {
        entry.document =
            if state.preferences.stream_mode == colossus_contracts::StreamDisplayMode::Raw {
                PresentationDocument::from_block(PresentationBlock::Text(output.into()))
            } else {
                PresentationDocument::from_block(PresentationBlock::Markdown(output.into()))
            };
        entry.temporary = false;
        state.transcript_layout = None;
        if state.scroll_from_bottom > 0 {
            state.preserve_scroll_after_line_change(old_line_count);
        }
        return;
    }
    let completed = PresentationDocument::from_block(PresentationBlock::Markdown(output.into()));
    if state.transcript.last().is_some_and(|entry| {
        !entry.temporary && entry.kind == TranscriptKind::Assistant && entry.document == completed
    }) {
        return;
    }
    if !output.is_empty() {
        state.append_entry(TranscriptEntry {
            sequence: None,
            kind: TranscriptKind::Assistant,
            document: completed,
            temporary: false,
        });
    }
}
