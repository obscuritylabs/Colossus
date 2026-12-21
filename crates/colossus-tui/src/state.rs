use super::*;
use unicode_segmentation::GraphemeCursor;

mod edits;
use edits::{ComposerEdits, EditDirection};

pub(super) const LARGE_PASTE_CHAR_THRESHOLD: usize = 1_000;

#[derive(Clone, Debug, Eq, PartialEq)]
struct PendingPaste {
    placeholder: String,
    text: Arc<str>,
    start: usize,
    end: usize,
}

#[derive(Clone, Debug, Default)]
struct SavedComposerDraft {
    draft: String,
    cursor: usize,
    pending_pastes: Vec<PendingPaste>,
}

impl SavedComposerDraft {
    fn retained_size(draft: &str, pending_pastes: &[PendingPaste]) -> usize {
        pending_pastes.iter().fold(
            draft.len().saturating_add(std::mem::size_of::<Self>()),
            |bytes, paste| {
                // Charge shared paste text to every snapshot that can restore it.
                bytes
                    .saturating_add(std::mem::size_of::<PendingPaste>())
                    .saturating_add(paste.placeholder.len())
                    .saturating_add(paste.text.len())
            },
        )
    }
}

#[derive(Debug, Default)]
pub(super) struct Composer {
    pub(super) draft: String,
    pub(super) cursor: usize,
    pub(super) history_index: Option<usize>,
    history_draft: Option<SavedComposerDraft>,
    pending_pastes: Vec<PendingPaste>,
    edits: ComposerEdits,
    pub(super) completion_index: Option<usize>,
    pub(super) completion_hidden: bool,
    preferred_column: Option<usize>,
}

pub(super) enum ComposerVerticalDirection {
    Previous,
    Next,
}

impl Composer {
    pub(super) fn insert(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        self.record_edit();
        self.insert_text(text);
    }

    fn insert_text(&mut self, text: &str) {
        let inserted_at = self.cursor;
        let inserted_bytes = text.len();
        self.pending_pastes.retain_mut(|pending| {
            if inserted_at <= pending.start {
                pending.start += inserted_bytes;
                pending.end += inserted_bytes;
                true
            } else {
                inserted_at >= pending.end
            }
        });
        self.draft.insert_str(self.cursor, text);
        self.cursor += inserted_bytes;
        self.prune_edited_pastes();
        self.reset_navigation();
    }

    pub(super) fn insert_paste(&mut self, text: String) {
        let char_count = text.chars().count();
        if char_count <= LARGE_PASTE_CHAR_THRESHOLD {
            self.insert(&text);
            return;
        }

        let placeholder = self.next_large_paste_placeholder(char_count);
        let start = self.cursor;
        self.record_edit();
        self.insert_text(&placeholder);
        let end = start + placeholder.len();
        self.pending_pastes.push(PendingPaste {
            placeholder,
            text: Arc::from(text),
            start,
            end,
        });
    }

    pub(super) fn backspace(&mut self) {
        if self.cursor == 0 {
            return;
        }
        self.record_edit();
        let previous = previous_boundary(&self.draft, self.cursor);
        self.adjust_pending_pastes_for_removal(previous, self.cursor);
        self.draft.drain(previous..self.cursor);
        self.cursor = previous;
        self.prune_edited_pastes();
        self.reset_navigation();
    }

    pub(super) fn delete(&mut self) {
        if self.cursor == self.draft.len() {
            return;
        }
        self.record_edit();
        let next = next_boundary(&self.draft, self.cursor);
        self.adjust_pending_pastes_for_removal(self.cursor, next);
        self.draft.drain(self.cursor..next);
        self.prune_edited_pastes();
        self.reset_navigation();
    }

    pub(super) fn move_left(&mut self) {
        self.cursor = previous_boundary(&self.draft, self.cursor);
        self.completion_index = None;
        self.preferred_column = None;
    }

    pub(super) fn move_right(&mut self) {
        self.cursor = next_boundary(&self.draft, self.cursor);
        self.completion_index = None;
        self.preferred_column = None;
    }

    pub(super) fn move_to(&mut self, cursor: usize) {
        self.cursor = cursor;
        self.completion_index = None;
        self.preferred_column = None;
    }

    pub(super) fn move_vertical(
        &mut self,
        direction: ComposerVerticalDirection,
        width: usize,
    ) -> bool {
        let layout = composer_layout(&self.draft, "", self.cursor, width);
        let target_row = match direction {
            ComposerVerticalDirection::Previous => layout.cursor_row.checked_sub(1),
            ComposerVerticalDirection::Next => Some(layout.cursor_row + 1),
        };
        let Some(target_row) = target_row else {
            return false;
        };
        let column = self.preferred_column.unwrap_or(layout.cursor_column);
        let mut stops = layout
            .cursor_stops
            .iter()
            .filter(|stop| stop.row == target_row);
        let Some(mut selected) = stops.next() else {
            return false;
        };
        for stop in stops {
            if stop.column > column {
                break;
            }
            selected = stop;
        }
        self.cursor = selected.byte;
        self.preferred_column = Some(column);
        self.completion_index = None;
        true
    }

    pub(super) fn take(&mut self) -> String {
        self.clear_edit_history();
        let draft = std::mem::take(&mut self.draft);
        let pending_pastes = std::mem::take(&mut self.pending_pastes);
        self.cursor = 0;
        self.history_index = None;
        self.history_draft = None;
        self.completion_index = None;
        self.completion_hidden = false;
        self.preferred_column = None;
        Self::expand_pending_pastes(&draft, pending_pastes)
    }

    pub(super) fn clear(&mut self) {
        self.clear_edit_history();
        self.draft.clear();
        self.pending_pastes.clear();
        self.cursor = 0;
        self.reset_navigation();
    }

    pub(super) fn set(&mut self, value: String) {
        self.clear_edit_history();
        self.cursor = value.len();
        self.draft = value;
        self.pending_pastes.clear();
        self.history_index = None;
        self.history_draft = None;
        self.completion_index = None;
        self.completion_hidden = true;
        self.preferred_column = None;
    }

    pub(super) fn undo_edit(&mut self) -> bool {
        self.restore_edit(EditDirection::Undo)
    }

    pub(super) fn redo_edit(&mut self) -> bool {
        self.restore_edit(EditDirection::Redo)
    }

    pub(super) fn has_edit_history(&self) -> bool {
        self.history_index.is_none() && !self.edits.is_empty()
    }

    pub(super) fn clear_edit_history(&mut self) {
        self.edits.clear();
    }

    fn record_edit(&mut self) {
        self.edits.discard(EditDirection::Redo);
        // A recall preview is temporary. Editing it replaces the previously unsent draft.
        if let Some(previous) = &self.history_draft {
            let bytes =
                SavedComposerDraft::retained_size(&previous.draft, &previous.pending_pastes);
            self.edits
                .push(EditDirection::Undo, bytes, || previous.clone());
        } else {
            self.snapshot_edit(EditDirection::Undo);
        }
    }

    fn snapshot_edit(&mut self, direction: EditDirection) {
        let bytes = SavedComposerDraft::retained_size(&self.draft, &self.pending_pastes);
        self.edits.push(direction, bytes, || SavedComposerDraft {
            draft: self.draft.clone(),
            cursor: self.cursor,
            pending_pastes: self.pending_pastes.clone(),
        });
    }

    fn restore_edit(&mut self, direction: EditDirection) -> bool {
        if self.history_index.is_some() {
            return false;
        }
        let Some(saved) = self.edits.pop(direction) else {
            return false;
        };
        self.snapshot_edit(direction.opposite());
        self.draft = saved.draft;
        self.cursor = Self::grapheme_boundary(&self.draft, saved.cursor);
        self.pending_pastes = saved.pending_pastes;
        self.reset_navigation();
        true
    }

    fn grapheme_boundary(draft: &str, cursor: usize) -> usize {
        let cursor = draft.floor_char_boundary(cursor);
        let mut grapheme = GraphemeCursor::new(cursor, draft.len(), true);
        if grapheme.is_boundary(draft, 0) == Ok(true) {
            cursor
        } else {
            grapheme.prev_boundary(draft, 0).ok().flatten().unwrap_or(0)
        }
    }

    pub(super) fn reset_navigation(&mut self) {
        self.history_index = None;
        self.history_draft = None;
        self.completion_index = None;
        self.completion_hidden = false;
        self.preferred_column = None;
    }

    fn cursor_is_on_first_line(&self) -> bool {
        !self.draft[..self.cursor].contains('\n')
    }

    fn show_history(&mut self, value: String, index: usize) {
        self.cursor = value.len();
        self.draft = value;
        self.pending_pastes.clear();
        self.history_index = Some(index);
        self.completion_index = None;
        self.completion_hidden = true;
        self.preferred_column = None;
    }

    fn save_history_draft(&mut self) {
        self.history_draft = Some(SavedComposerDraft {
            draft: std::mem::take(&mut self.draft),
            cursor: self.cursor,
            pending_pastes: std::mem::take(&mut self.pending_pastes),
        });
    }

    fn restore_history_draft(&mut self) {
        let saved = self.history_draft.take().unwrap_or_default();
        self.draft = saved.draft;
        self.cursor = saved.cursor;
        self.pending_pastes = saved.pending_pastes;
        self.history_index = None;
        self.completion_index = None;
        self.completion_hidden = false;
        self.preferred_column = None;
    }

    fn next_large_paste_placeholder(&self, char_count: usize) -> String {
        let base = format!("[Pasted Content {char_count} chars]");
        let prefix = format!("[Pasted Content {char_count} chars #");
        let mut max_suffix = 0;

        for pending in &self.pending_pastes {
            if pending.placeholder == base {
                max_suffix = max_suffix.max(1);
            } else if let Some(suffix) = pending
                .placeholder
                .strip_prefix(&prefix)
                .and_then(|suffix| suffix.strip_suffix(']'))
                && let Ok(value) = suffix.parse::<usize>()
            {
                max_suffix = max_suffix.max(value);
            }
        }

        if max_suffix == 0 {
            base
        } else {
            format!("[Pasted Content {char_count} chars #{}]", max_suffix + 1)
        }
    }

    fn prune_edited_pastes(&mut self) {
        self.pending_pastes.retain(|pending| {
            self.draft.get(pending.start..pending.end) == Some(pending.placeholder.as_str())
        });
    }

    fn adjust_pending_pastes_for_removal(&mut self, start: usize, end: usize) {
        let removed_bytes = end.saturating_sub(start);
        self.pending_pastes.retain_mut(|pending| {
            if end <= pending.start {
                pending.start -= removed_bytes;
                pending.end -= removed_bytes;
                true
            } else {
                start >= pending.end
            }
        });
    }

    fn expand_pending_pastes(draft: &str, pending_pastes: Vec<PendingPaste>) -> String {
        let mut replacements = pending_pastes
            .into_iter()
            .filter(|pending| {
                draft.get(pending.start..pending.end) == Some(pending.placeholder.as_str())
            })
            .collect::<Vec<_>>();
        replacements.sort_by_key(|pending| pending.start);

        let additional_bytes = replacements
            .iter()
            .map(|pending| pending.text.len().saturating_sub(pending.placeholder.len()))
            .sum::<usize>();
        let mut expanded = String::with_capacity(draft.len().saturating_add(additional_bytes));
        let mut copied_until = 0;
        for pending in replacements {
            if pending.start < copied_until {
                continue;
            }
            expanded.push_str(&draft[copied_until..pending.start]);
            expanded.push_str(&pending.text);
            copied_until = pending.end;
        }
        expanded.push_str(&draft[copied_until..]);
        expanded
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum CompletionKind {
    Command,
    Skill,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct CompletionContext<'a> {
    pub(super) prefix: &'a str,
    pub(super) kind: CompletionKind,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) enum ApprovalSection {
    #[default]
    Summary,
    Request,
    Protections,
}

impl ApprovalSection {
    pub(super) const fn label(self) -> &'static str {
        match self {
            Self::Summary => "Summary",
            Self::Request => "Exact request",
            Self::Protections => "Protections",
        }
    }

    pub(super) const fn next(self) -> Self {
        match self {
            Self::Summary => Self::Request,
            Self::Request => Self::Protections,
            Self::Protections => Self::Summary,
        }
    }

    pub(super) const fn previous(self) -> Self {
        match self {
            Self::Summary => Self::Protections,
            Self::Request => Self::Summary,
            Self::Protections => Self::Request,
        }
    }
}

pub(super) enum Overlay {
    Prompt {
        request: InteractivePrompt,
        input: String,
        selected: Option<usize>,
        approval_section: ApprovalSection,
        document_scroll: usize,
    },
    ToolDetails(crate::tool_details::ToolDetailsState),
    ModelCatalog(Box<crate::model_catalog::ModelCatalogState>),
    SessionBrowser(SessionBrowserState),
    ThemePicker(ThemePickerState),
    HistorySearch(HistorySearchState),
    SettingsPicker(SettingsPickerState),
    PlanExecutionChoice {
        plan: PlanRecord,
        selected: Option<usize>,
    },
    PlanReviewChoice {
        plan: PlanRecord,
        selected: Option<usize>,
    },
    RecoveryReview(Box<crate::recovery_review::RecoveryReview>),
    QueuePaused,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum OperationKind {
    Command,
    PreparingSend,
    Run,
}

/// Pure reducer state used by the terminal loop and `TestBackend` fixtures.
pub struct TuiState {
    /// Exact active durable session.
    pub session_id: String,
    pub(super) session_saved: bool,
    /// Canonical workspace selected for this terminal process.
    pub(super) workspace: String,
    /// Effective sandbox profile shown as startup boundary context.
    pub(super) sandbox_profile: String,
    /// Retained visible transcript; system messages are never inserted.
    pub transcript: Vec<TranscriptEntry>,
    pub(super) transcript_sources: Vec<Option<TranscriptRenderSource>>,
    pub(super) transcript_layout: Option<TranscriptViewportLayout>,
    pub(super) assistant_output: AssistantOutput,
    pub(super) tool_hits: Vec<crate::tool_details::ToolHit>,
    pub(super) tool_click: Option<(crate::tool_details::ToolHit, Position)>,
    /// Whether an older canonical page remains available.
    pub has_more: bool,
    /// Cursor for the next older page.
    pub before_sequence: Option<u64>,
    /// Persisted presentation preferences.
    pub preferences: TerminalPreferences,
    /// Cached stable footer state.
    pub footer: FooterState,
    pub(super) run_usage: RunUsageState,
    /// Effective non-durable security posture for persistent terminal chrome.
    pub security_posture: SecurityPostureReport,
    /// Process-local terminal behavior; never loaded from or saved to preferences.
    pub mode: InteractiveMode,
    /// Process-local canonical selected plan; cleared on session switches and restart.
    pub selected_plan: Option<PlanRecord>,
    pub(super) composer: Composer,
    pub(super) support_report: crate::support_report::SupportReportState,
    pub(super) next_prompt: crate::next_prompt::NextPromptState,
    pub(super) dictation: crate::dictation::DictationState,
    pub(super) history: Vec<String>,
    pub(super) completions: Vec<String>,
    pub(super) sticky_skills: Vec<String>,
    pub(super) provider_response_diagnostics: bool,
    pub(super) pending_images: Vec<ModelImageReference>,
    pub(super) preview_cache: PreviewCache,
    transcript_images: Option<Vec<ModelImageReference>>,
    pub(super) preview_loading: BTreeSet<String>,
    pub(super) preview_failures: BTreeMap<String, String>,
    pub(super) preview_transcript_size: Size,
    pub(super) active_calls: BTreeMap<String, colossus_contracts::ToolCall>,
    pub(super) agents: crate::agents::AgentTree,
    pub(super) sidebar: crate::sidebar::SidebarState,
    pub(super) sidebar_hidden: bool,
    pub(super) sidebar_fits: bool,
    pub(super) workspace_sessions: Vec<crate::workspace_view::WorkspaceSessionRow>,
    pub(super) background_decisions: usize,
    pub(super) workspace_center: bool,
    pub(super) workspace_selected: usize,
    pub(super) workspace_hits: Vec<(Rect, crate::workspace_view::WorkspaceAction)>,
    pub(super) workspace_action: Option<crate::workspace_view::WorkspaceAction>,
    pub(super) workspace_manager: crate::session_manager::SessionManagerState,
    pub(super) workspace_archiving: bool,
    pub(super) companion_area: Option<Rect>,
    pub(super) queue: VecDeque<String>,
    pub(super) queue_paused: bool,
    pub(super) operation: Option<OperationKind>,
    pub(super) control: Option<RunControl>,
    pub(super) overlay: Option<Overlay>,
    pub(super) pending_prompts: VecDeque<InteractivePrompt>,
    pub(super) pending_plan_command: Option<PlanCommand>,
    pub(super) pending_setting_command: Option<&'static str>,
    pub(super) pending_plan_execution: Option<InteractivePlanExecutionRequest>,
    pub(super) open_plan_execution_after_approval: bool,
    pub(super) pending_sandbox_boundary_acknowledgement: Option<SandboxBoundaryMode>,
    pub(super) sandbox_boundary_acknowledgement_in_progress: bool,
    pub(super) activity: Option<String>,
    pub(super) provider_retry: Option<colossus_contracts::ProviderRetry>,
    pub(super) provider_recovery: Option<ProviderRecovery>,
    pub(super) run_recovery_model: Option<RecoverySendModel>,
    pub(super) started_at: Option<Instant>,
    pub(super) scroll_from_bottom: usize,
    pub(super) new_items: usize,
    pub(super) transcript_height: usize,
    pub(super) transcript_width: usize,
    /// Freeze the rendered view and release captured mouse input for terminal-native selection.
    pub(super) selecting_text: bool,
    pub(super) text_selection: crate::selection::TextSelection,
    pub(super) loading_older: Option<u64>,
    pub(super) older_page_failed: bool,
    pub(super) native_history_pages_loaded: usize,
    pub(super) transcript_epoch: u64,
    pub(super) model_catalog_generation: u64,
    pub(super) model_catalog_control: Option<RunControl>,
    pub(super) welcome_visible: bool,
    pub(super) security_posture_entry: Option<usize>,
    pub(super) should_exit: bool,
}

impl TuiState {
    /// Build reducer state from one bounded host snapshot.
    pub fn from_snapshot(snapshot: InteractiveSnapshot) -> Self {
        let welcome_visible = snapshot.fresh_session
            && !snapshot.transcript.has_more
            && snapshot.transcript.messages.is_empty()
            && snapshot.footer.message_count == 0;
        let (mut transcript, mut transcript_sources) =
            transcript_from_messages(snapshot.transcript.messages, &snapshot.preferences);
        let security_posture_entry = if !snapshot.security_posture.is_hardened() {
            let findings = snapshot
                .security_posture
                .findings
                .iter()
                .map(|finding| format!("- {}\n  - {}", finding.summary, finding.remediation))
                .collect::<Vec<_>>()
                .join("\n");
            let entry_index = transcript.len();
            transcript.push(TranscriptEntry {
                sequence: None,
                kind: TranscriptKind::Command,
                document: PresentationDocument::from_block(PresentationBlock::Card {
                    title: format!(
                        "Security posture · {} warning{}",
                        snapshot.security_posture.finding_count(),
                        if snapshot.security_posture.finding_count() == 1 {
                            ""
                        } else {
                            "s"
                        }
                    ),
                    tone: PresentationTone::Warning,
                    body: vec![PresentationBlock::Markdown(findings)],
                }),
                temporary: welcome_visible,
            });
            transcript_sources.push(None);
            Some(entry_index)
        } else {
            None
        };
        let run_usage =
            RunUsageState::restored(&snapshot.session_id, snapshot.footer.usage.clone());
        let mut footer = snapshot.footer;
        footer.usage = run_usage.current().cloned();
        Self {
            session_id: snapshot.session_id,
            session_saved: snapshot.session_saved,
            workspace: snapshot.workspace,
            sandbox_profile: snapshot.sandbox_profile,
            transcript,
            transcript_sources,
            transcript_layout: None,
            assistant_output: AssistantOutput::default(),
            tool_hits: Vec::new(),
            tool_click: None,
            has_more: snapshot.transcript.has_more,
            before_sequence: snapshot.transcript.before_sequence,
            preferences: snapshot.preferences,
            footer,
            run_usage,
            security_posture: snapshot.security_posture,
            mode: InteractiveMode::Execute,
            selected_plan: None,
            composer: Composer::default(),
            support_report: crate::support_report::SupportReportState::default(),
            next_prompt: crate::next_prompt::NextPromptState::default(),
            dictation: crate::dictation::DictationState::default(),
            history: snapshot.history,
            completions: with_local_completions(snapshot.completions),
            sticky_skills: Vec::new(),
            provider_response_diagnostics: false,
            pending_images: Vec::new(),
            preview_cache: PreviewCache::default(),
            transcript_images: None,
            preview_loading: BTreeSet::new(),
            preview_failures: BTreeMap::new(),
            preview_transcript_size: Size::new(0, 0),
            active_calls: BTreeMap::new(),
            agents: crate::agents::AgentTree::default(),
            sidebar: crate::sidebar::SidebarState::default(),
            sidebar_hidden: false,
            sidebar_fits: true,
            workspace_sessions: Vec::new(),
            background_decisions: 0,
            workspace_center: false,
            workspace_selected: 0,
            workspace_hits: Vec::new(),
            workspace_action: None,
            workspace_manager: crate::session_manager::SessionManagerState::default(),
            workspace_archiving: false,
            companion_area: None,
            queue: VecDeque::new(),
            queue_paused: false,
            operation: None,
            control: None,
            overlay: None,
            pending_prompts: VecDeque::new(),
            pending_plan_command: None,
            pending_setting_command: None,
            pending_plan_execution: None,
            open_plan_execution_after_approval: false,
            pending_sandbox_boundary_acknowledgement: snapshot
                .pending_sandbox_boundary_acknowledgement,
            sandbox_boundary_acknowledgement_in_progress: false,
            activity: None,
            provider_retry: None,
            provider_recovery: None,
            run_recovery_model: None,
            started_at: None,
            scroll_from_bottom: 0,
            new_items: 0,
            transcript_height: 1,
            transcript_width: 80,
            selecting_text: false,
            text_selection: crate::selection::TextSelection::default(),
            loading_older: None,
            older_page_failed: false,
            native_history_pages_loaded: 0,
            transcript_epoch: 0,
            model_catalog_generation: 0,
            model_catalog_control: None,
            welcome_visible,
            security_posture_entry,
            should_exit: false,
        }
    }

    /// Keep only the most recent distinct images that can fit in the cache.
    /// Appending text and streaming assistant deltas cannot change this list.
    pub(super) fn recent_transcript_images(&mut self) -> &[ModelImageReference] {
        self.transcript_images.get_or_insert_with(|| {
            let mut digests = BTreeSet::new();
            self.transcript
                .iter()
                .rev()
                .flat_map(|entry| entry.document.blocks.iter().rev())
                .filter_map(|block| match block {
                    PresentationBlock::Image(image) if digests.insert(&image.sha256) => {
                        Some(image.clone())
                    }
                    _ => None,
                })
                .take(crate::preview::PREVIEW_CACHE_ENTRIES)
                .collect()
        })
    }

    pub(super) fn preview_references(&mut self) -> Vec<ModelImageReference> {
        let mut digests = BTreeSet::new();
        let mut references = self
            .pending_images
            .iter()
            .take(3)
            .filter(|image| digests.insert(image.sha256.clone()))
            .cloned()
            .collect::<Vec<_>>();
        for image in self.recent_transcript_images() {
            if digests.insert(image.sha256.clone()) {
                references.push(image.clone());
                if references.len() == crate::preview::PREVIEW_CACHE_ENTRIES {
                    break;
                }
            }
        }
        references
    }

    pub(super) fn dismiss_welcome(&mut self) {
        self.welcome_visible = false;
        if let Some(index) = self.security_posture_entry
            && let Some(entry) = self.transcript_mut().get_mut(index)
        {
            entry.temporary = false;
        }
    }

    /// Current editable draft, excluding type-ahead ghost text.
    pub fn draft(&self) -> &str {
        &self.composer.draft
    }

    pub(super) fn docked_decision_kind(&self) -> Option<InteractivePromptKind> {
        match self.overlay.as_ref() {
            Some(Overlay::Prompt { request, .. }) if request.kind.uses_decision_dock() => {
                Some(request.kind)
            }
            _ => None,
        }
    }

    pub(super) fn docked_decision_active(&self) -> bool {
        self.docked_decision_kind().is_some() || self.plan_decision_active()
    }

    pub(super) fn plan_decision_active(&self) -> bool {
        self.plan_review_decision_active() || self.plan_execution_decision_active()
    }

    pub(super) fn plan_review_decision_active(&self) -> bool {
        matches!(self.overlay, Some(Overlay::PlanReviewChoice { .. }))
    }

    pub(super) fn plan_execution_decision_active(&self) -> bool {
        matches!(self.overlay, Some(Overlay::PlanExecutionChoice { .. }))
    }

    pub(super) fn transient_inline_screen_active(&self) -> bool {
        self.workspace_center
            || matches!(
                self.overlay,
                Some(
                    Overlay::ToolDetails(_)
                        | Overlay::SessionBrowser(_)
                        | Overlay::ModelCatalog(_)
                        | Overlay::ThemePicker(_)
                        | Overlay::HistorySearch(_)
                        | Overlay::SettingsPicker(_)
                )
            )
            || matches!(self.overlay.as_ref(), Some(Overlay::Prompt {request, ..}) if request.kind == InteractivePromptKind::ModelSelection)
            || self.docked_decision_active()
            || self.structured_completion_context().is_some()
    }

    pub(super) fn run_request(&self, prompt: String) -> Result<InteractiveRunRequest, String> {
        let mode = match self.mode {
            InteractiveMode::Execute => AgentRunMode::Execute,
            InteractiveMode::Plan => AgentRunMode::Plan(match self.selected_plan.as_ref() {
                None => PlanDraftTarget::Create,
                Some(plan) if plan.status == PlanStatus::Draft => PlanDraftTarget::Update {
                    plan_id: plan.id.clone(),
                    revision: plan.revision,
                },
                Some(plan) if plan.status == PlanStatus::Approved => {
                    return Err(format!(
                        "Plan {} is approved and cannot be refined. Use /plan execute, /plan new, or /plan off.",
                        short_plan_id(&plan.id)
                    ));
                }
                Some(plan) => {
                    return Err(format!(
                        "Plan {} is no longer actionable. Use /plan new or /plan use PLAN_ID.",
                        short_plan_id(&plan.id)
                    ));
                }
            }),
            InteractiveMode::Research => {
                return Err(
                    "Research mode questions must run through the research service.".into(),
                );
            }
        };
        Ok(InteractiveRunRequest {
            session_id: self.session_id.clone(),
            submitted_input: None,
            recovery_model: None,
            prompt,
            images: self.pending_images.clone(),
            mode,
            explicit_skills: Vec::new(),
            sticky_skills: self.sticky_skills.clone(),
            include_provider_response_diagnostics: self.provider_response_diagnostics,
        })
    }

    pub(super) fn research_turn_command(&self, question: String) -> Option<RuntimeCommand> {
        (self.mode == InteractiveMode::Research).then_some(RuntimeCommand::Known {
            name: "research".into(),
            arguments: question,
        })
    }

    pub(super) fn set_completions(&mut self, completions: Vec<String>) {
        self.completions = with_local_completions(completions);
    }

    pub(super) fn set_skill_completions(&mut self, skills: &[String]) {
        self.completions
            .retain(|candidate| !candidate.starts_with('@'));
        self.completions
            .extend(skills.iter().map(|skill| format!("@{skill}")));
        if self
            .structured_completion_context()
            .is_some_and(|context| context.kind == CompletionKind::Skill)
        {
            self.composer.completion_index = None;
        }
    }

    pub(super) fn apply_plan_selection(
        &mut self,
        update: PlanSelectionUpdate,
    ) -> Result<(), String> {
        match update {
            PlanSelectionUpdate::Unchanged => {}
            PlanSelectionUpdate::Clear => self.selected_plan = None,
            PlanSelectionUpdate::Set(plan) if plan.session_id == self.session_id => {
                self.selected_plan = Some(*plan);
            }
            PlanSelectionUpdate::Use(plan) if plan.session_id == self.session_id => {
                self.selected_plan = Some(*plan);
                self.mode = InteractiveMode::Plan;
            }
            PlanSelectionUpdate::Set(_) | PlanSelectionUpdate::Use(_) => {
                return Err(
                    "The host returned a plan for a different session; selection was unchanged."
                        .into(),
                );
            }
        }
        Ok(())
    }

    /// UTF-8 byte cursor, always on a character boundary.
    pub const fn cursor(&self) -> usize {
        self.composer.cursor
    }

    /// Number of queued future turns.
    pub fn queued_turns(&self) -> usize {
        self.queue.len()
    }

    /// Whether a serialized command or run is active.
    pub const fn is_busy(&self) -> bool {
        self.operation.is_some()
            || self.sandbox_boundary_acknowledgement_in_progress
            || self.model_catalog_control.is_some()
    }

    /// Append an older page without duplicating or exposing system messages.
    pub fn prepend_page(&mut self, page: SessionMessagePage) {
        self.tool_click = None;
        self.tool_hits.clear();
        if matches!(self.overlay, Some(Overlay::ToolDetails(_))) {
            self.overlay = None;
        }
        let (mut older, mut older_sources) =
            transcript_from_messages(page.messages, &self.preferences);
        if let Some(index) = self.security_posture_entry.as_mut() {
            *index = index.saturating_add(older.len());
        }
        self.assistant_output.prepend(older.len());
        older.append(self.transcript_mut());
        older_sources.append(&mut self.transcript_sources);
        self.transcript = older;
        self.transcript_sources = older_sources;
        self.has_more = page.has_more;
        self.before_sequence = page.before_sequence;
    }

    /// Scroll the durable transcript upward by one viewport.
    pub fn page_up(&mut self) {
        self.scroll_up_lines(self.transcript_height.max(1));
    }

    /// Scroll toward live output by one viewport.
    pub fn page_down(&mut self) {
        self.scroll_down_lines(self.transcript_height.max(1));
    }

    /// Scroll the durable transcript upward by an exact positive line count.
    pub(super) fn scroll_up_lines(&mut self, lines: usize) {
        self.scroll_from_bottom = self.scroll_from_bottom.saturating_add(lines.max(1));
    }

    /// Scroll toward live output by an exact positive line count.
    pub(super) fn scroll_down_lines(&mut self, lines: usize) {
        self.scroll_from_bottom = self.scroll_from_bottom.saturating_sub(lines.max(1));
        if self.scroll_from_bottom == 0 {
            self.new_items = 0;
        }
    }

    pub(super) fn sidebar_visible(&self) -> bool {
        !self.sidebar_hidden
            && self.sidebar_fits
            && self.companion_area.is_none()
            && !self.workspace_center
    }

    /// Return to live output and clear the new-item badge.
    pub fn end(&mut self) {
        self.scroll_from_bottom = 0;
        self.new_items = 0;
    }

    pub(super) fn append_entry(&mut self, entry: TranscriptEntry) {
        self.append_entry_with_source(entry, None);
    }

    pub(super) fn transcript_mut(&mut self) -> &mut Vec<TranscriptEntry> {
        self.transcript_layout = None;
        self.transcript_images = None;
        &mut self.transcript
    }

    pub(super) fn replace_transcript_page(&mut self, page: SessionMessagePage) {
        self.assistant_output = AssistantOutput::default();
        let (transcript, sources) = transcript_from_messages(page.messages, &self.preferences);
        *self.transcript_mut() = transcript;
        self.transcript_sources = sources;
        self.text_selection.clear();
        self.selecting_text = false;
        self.transcript_epoch = self.transcript_epoch.wrapping_add(1);
        self.native_history_pages_loaded = 0;
        self.loading_older = None;
        self.older_page_failed = false;
        self.before_sequence = page.before_sequence;
        self.has_more = page.has_more;
        self.welcome_visible = false;
        self.security_posture_entry = None;
        self.end();
    }

    pub(super) fn append_entry_with_source(
        &mut self,
        entry: TranscriptEntry,
        source: Option<TranscriptRenderSource>,
    ) {
        if self.scroll_from_bottom > 0 {
            self.new_items = self.new_items.saturating_add(1);
        }
        if entry
            .document
            .blocks
            .iter()
            .any(|block| matches!(block, PresentationBlock::Image(_)))
        {
            self.transcript_images = None;
        }
        self.update_transcript_tail(self.transcript.len(), |state| {
            state.transcript.push(entry);
            state.transcript_sources.push(source);
        });
    }

    /// Appends and streaming edits cannot reflow earlier entries. Measure
    /// only the changed suffix, including its separator and any later metadata.
    pub(super) fn update_transcript_tail(&mut self, start: usize, edit: impl FnOnce(&mut Self)) {
        self.transcript_layout = None;
        if self.scroll_from_bottom == 0 {
            edit(self);
            return;
        }
        let leading = self.transcript[..start]
            .iter()
            .rev()
            .any(|entry| !entry.document.is_empty());
        let count = |state: &Self| {
            crate::render::transcript_lines_range(
                state,
                state.transcript_width,
                start,
                state.transcript.len(),
                leading,
            )
            .len()
        };
        let old = count(self);
        edit(self);
        self.adjust_scroll(old, count(self));
    }

    /// Expand or collapse current-session events without leaving the transcript.
    /// Hold the first visible entry across wrapping and event density changes.
    /// A transcript following live output stays at the bottom.
    pub(super) fn with_transcript_anchor(&mut self, update: impl FnOnce(&mut Self)) {
        let old_scroll = self.scroll_from_bottom;
        let anchor = if old_scroll > 0 {
            let (ranges, total) = self.transcript_entry_line_ranges();
            let top = total
                .saturating_sub(self.transcript_height)
                .saturating_sub(old_scroll);
            ranges
                .into_iter()
                .find_map(|(index, range)| range.contains(&top).then(|| (index, top - range.start)))
        } else {
            None
        };
        self.scroll_from_bottom = 0;
        update(self);
        if old_scroll > 0 {
            let (ranges, total) = self.transcript_entry_line_ranges();
            let maximum = total.saturating_sub(self.transcript_height);
            self.scroll_from_bottom = anchor
                .and_then(|(index, offset)| {
                    ranges.into_iter().find_map(|(entry, range)| {
                        (entry == index && !range.is_empty()).then(|| {
                            let top = range.start + offset.min(range.len() - 1);
                            maximum.saturating_sub(top)
                        })
                    })
                })
                .unwrap_or_else(|| old_scroll.min(maximum));
        }
    }

    pub(super) fn toggle_event_details(&mut self) {
        let mut preferences = self.preferences.clone();
        preferences.events_mode = match preferences.events_mode {
            colossus_contracts::EventDisplayMode::Verbose => {
                colossus_contracts::EventDisplayMode::Compact
            }
            colossus_contracts::EventDisplayMode::Compact
            | colossus_contracts::EventDisplayMode::Off => {
                colossus_contracts::EventDisplayMode::Verbose
            }
        };
        self.with_transcript_anchor(|state| state.set_preferences(preferences));
        self.tool_hits.clear();
        self.tool_click = None;
        self.text_selection.clear();
        self.composer.completion_index = None;
        self.composer.completion_hidden = true;
    }

    fn transcript_entry_line_ranges(&self) -> (Vec<(usize, std::ops::Range<usize>)>, usize) {
        let mut ranges = Vec::new();
        let mut total = 0_usize;
        let mut visible_entries = 0_usize;
        for (index, entry) in self.transcript.iter().enumerate() {
            if entry.document.is_empty() {
                continue;
            }
            let count = crate::render::transcript_lines_range(
                self,
                self.transcript_width,
                index,
                index + 1,
                visible_entries > 0,
            )
            .len();
            visible_entries += 1;
            ranges.push((index, total..total.saturating_add(count)));
            total = total.saturating_add(count);
        }
        (ranges, total)
    }

    pub(super) fn set_preferences(&mut self, preferences: TerminalPreferences) {
        let old_line_count = if self.scroll_from_bottom > 0 {
            transcript_lines(self, self.transcript_width).len()
        } else {
            0
        };
        self.transcript_layout = None;
        self.transcript_images = None;
        debug_assert_eq!(self.transcript.len(), self.transcript_sources.len());
        for (entry, source) in self.transcript.iter_mut().zip(&self.transcript_sources) {
            if let Some(source) = source {
                entry.document = source.render(&preferences).unwrap_or_default();
            }
        }
        self.preferences = preferences;
        if self.scroll_from_bottom > 0 {
            self.preserve_scroll_after_line_change(old_line_count);
        }
    }

    pub(super) fn preserve_scroll_after_line_change(&mut self, old_line_count: usize) {
        let new_line_count = transcript_lines(self, self.transcript_width).len();
        self.adjust_scroll(old_line_count, new_line_count);
    }

    fn adjust_scroll(&mut self, old_line_count: usize, new_line_count: usize) {
        if new_line_count >= old_line_count {
            self.scroll_from_bottom = self
                .scroll_from_bottom
                .saturating_add(new_line_count - old_line_count);
        } else {
            self.scroll_from_bottom = self
                .scroll_from_bottom
                .saturating_sub(old_line_count - new_line_count);
        }
    }

    pub(super) fn structured_completion_context(&self) -> Option<CompletionContext<'_>> {
        if self.composer.completion_hidden
            || self.composer.cursor != self.composer.draft.len()
            || self.composer.draft.is_empty()
            || self.composer.draft.trim_start().starts_with('!')
        {
            return None;
        }
        if self.composer.draft.starts_with('/') {
            return Some(CompletionContext {
                prefix: &self.composer.draft,
                kind: CompletionKind::Command,
            });
        }
        let token_start = self
            .composer
            .draft
            .char_indices()
            .rev()
            .find(|(_, character)| character.is_whitespace())
            .map_or(0, |(index, character)| index + character.len_utf8());
        let token = &self.composer.draft[token_start..];
        token.starts_with('@').then_some(CompletionContext {
            prefix: token,
            kind: CompletionKind::Skill,
        })
    }

    pub(super) fn completion_menu_candidates(&self) -> Vec<&str> {
        let Some(context) = self.structured_completion_context() else {
            return Vec::new();
        };
        self.completions
            .iter()
            .map(String::as_str)
            .filter(|candidate| {
                candidate.starts_with(context.prefix)
                    && *candidate != context.prefix
                    && (context.kind != CompletionKind::Command
                        || setting_completion_visible(candidate, context.prefix))
            })
            .collect()
    }

    pub(super) fn completion_candidates(&self) -> Vec<&str> {
        if self.composer.draft.is_empty() && !self.composer.completion_hidden {
            return self.suggested_next_prompt().into_iter().collect();
        }
        if self.composer.completion_hidden
            || self.composer.cursor != self.composer.draft.len()
            || self.composer.draft.is_empty()
        {
            return Vec::new();
        }
        if self.structured_completion_context().is_some() {
            return self.completion_menu_candidates();
        }
        self.completions
            .iter()
            .map(String::as_str)
            .chain(self.history.iter().rev().map(String::as_str))
            .filter(|candidate| {
                candidate.starts_with(&self.composer.draft)
                    && *candidate != self.composer.draft.as_str()
            })
            .collect()
    }

    pub(super) fn ghost_text(&self) -> Option<&str> {
        let candidates = self.completion_candidates();
        let index = self.composer.completion_index.unwrap_or(0) % candidates.len().max(1);
        let prefix = self
            .structured_completion_context()
            .map_or(self.composer.draft.as_str(), |context| context.prefix);
        candidates
            .get(index)
            .and_then(|candidate| candidate.strip_prefix(prefix))
    }

    pub(super) fn advance_completion(&mut self) {
        let count = self.completion_candidates().len();
        if count == 0 {
            self.composer.completion_index = None;
        } else {
            self.composer.completion_index = Some(
                self.composer
                    .completion_index
                    .map_or(1 % count, |index| (index + 1) % count),
            );
        }
    }

    pub(super) fn previous_completion(&mut self) {
        let count = self.completion_candidates().len();
        if count == 0 {
            self.composer.completion_index = None;
        } else {
            self.composer.completion_index = Some(
                self.composer
                    .completion_index
                    .map_or(count - 1, |index| (index + count - 1) % count),
            );
        }
    }

    pub(super) fn accept_completion(&mut self) -> bool {
        let kind = self
            .structured_completion_context()
            .map(|context| context.kind);
        let Some(mut suffix) = self.ghost_text().map(str::to_owned) else {
            return false;
        };
        if kind == Some(CompletionKind::Skill)
            && !suffix.chars().next_back().is_some_and(char::is_whitespace)
        {
            suffix.push(' ');
        }
        self.composer.insert(&suffix);
        true
    }

    pub(super) fn hide_completion(&mut self) -> bool {
        if self.completion_menu_candidates().is_empty() && self.suggested_next_prompt().is_none() {
            return false;
        }
        self.composer.completion_index = None;
        self.composer.completion_hidden = true;
        if self.composer.draft.is_empty() {
            self.next_prompt.dismiss();
        }
        true
    }

    pub(super) fn previous_history(&mut self) {
        if self.history.is_empty()
            || (self.composer.history_index.is_none() && !self.composer.cursor_is_on_first_line())
        {
            return;
        }
        let index = if let Some(index) = self.composer.history_index {
            index.saturating_sub(1)
        } else {
            self.composer.save_history_draft();
            self.history.len() - 1
        };
        self.composer
            .show_history(self.history[index].clone(), index);
    }

    pub(super) fn next_history(&mut self) {
        let Some(index) = self.composer.history_index else {
            return;
        };
        if index + 1 < self.history.len() {
            self.composer
                .show_history(self.history[index + 1].clone(), index + 1);
        } else {
            self.composer.restore_history_draft();
        }
    }

    pub(super) fn remember_history(&mut self, entry: &str) {
        if self.history.last().is_some_and(|last| last == entry) {
            return;
        }
        self.history.push(entry.to_owned());
        if self.history.len() > 1_000 {
            let excess = self.history.len() - 1_000;
            self.history.drain(..excess);
        }
    }

    pub(super) fn cancel_focus(&mut self) -> bool {
        if self.cancel_overlay() {
            return true;
        }
        if !self.composer.draft.is_empty() {
            self.composer.clear();
            return true;
        }
        if let Some(control) = &self.control {
            control.cancel();
            self.provider_retry = None;
            self.activity = Some("cancelling after the current effect settles".into());
            return true;
        }
        false
    }

    pub(super) fn interrupt_or_exit(&mut self) {
        if !self.composer.draft.is_empty() {
            self.composer.clear();
            return;
        }
        if self.is_busy()
            && let Some(control) = &self.control
            && control.allows_interrupt()
            && control.is_cancelled()
        {
            control.interrupt();
            self.activity = Some("interrupting active turn".into());
            return;
        }
        if self.is_busy()
            && [&self.control, &self.model_catalog_control]
                .into_iter()
                .any(|control| {
                    control
                        .as_ref()
                        .is_some_and(|control| !control.is_cancelled())
                })
        {
            if let Some(control) = &self.control {
                control.cancel();
            }
            if let Some(control) = &self.model_catalog_control {
                control.cancel();
            }
            self.cancel_overlay();
            self.cancel_pending_prompts();
            self.provider_retry = None;
            self.activity = Some("cancelling after the current effect settles".into());
            return;
        }
        self.cancel_overlay();
        self.cancel_pending_prompts();
        self.should_exit = true;
    }

    pub(super) fn cancel_pending_prompts(&mut self) {
        for prompt in self.pending_prompts.drain(..) {
            let _ = prompt.response.send(PromptResponse::Cancelled);
        }
    }

    pub(super) fn cancel_overlay(&mut self) -> bool {
        let Some(overlay) = self.overlay.take() else {
            return false;
        };
        let restore_queue_pause = matches!(
            overlay,
            Overlay::PlanReviewChoice { .. } | Overlay::PlanExecutionChoice { .. }
        ) && self.queue_paused
            && !self.queue.is_empty();
        match overlay {
            Overlay::Prompt { request, .. } => {
                let _ = request.response.send(PromptResponse::Cancelled);
            }
            Overlay::SessionBrowser(browser) => {
                let _ = browser.request.response.send(PromptResponse::Cancelled);
            }
            Overlay::ThemePicker(picker) => {
                self.preferences = picker.original_preferences;
                let _ = picker.request.response.send(PromptResponse::Cancelled);
            }
            Overlay::RecoveryReview(review) => {
                crate::recovery_review::dismiss_send(
                    self,
                    review.send,
                    "Send cancelled before it started.",
                );
            }
            _ => {}
        }
        if restore_queue_pause {
            self.overlay = Some(Overlay::QueuePaused);
        }
        true
    }
}

const PLAN_COMPLETIONS: &[&str] = &[
    "/plan",
    "/plan on",
    "/plan off",
    "/plan status",
    "/plan new",
    "/plan list",
    "/plan use",
    "/plan show",
    "/plan approve",
    "/plan discard",
    "/plan execute",
    "/plan execute direct",
    "/plan execute goal",
    "/plans",
    "/goal resume",
];

const RESEARCH_COMPLETIONS: &[&str] = &[
    "/research",
    "/research on",
    "/research off",
    "/research status",
    "/research list",
];

fn with_local_completions(mut completions: Vec<String>) -> Vec<String> {
    for completion in PLAN_COMPLETIONS.iter().chain(RESEARCH_COMPLETIONS.iter()) {
        if !completions.iter().any(|candidate| candidate == completion) {
            completions.push((*completion).into());
        }
    }
    if !completions
        .iter()
        .any(|command| command == crate::support_report::COMMAND)
    {
        completions.push(crate::support_report::COMMAND.into());
    }
    completions
}

pub(super) fn short_plan_id(id: &str) -> String {
    id.chars().take(8).collect()
}

pub(super) const fn plan_status_label(status: PlanStatus) -> &'static str {
    match status {
        PlanStatus::Draft => "draft",
        PlanStatus::Approved => "approved",
        PlanStatus::Executed => "executed",
        PlanStatus::Discarded => "discarded",
    }
}
