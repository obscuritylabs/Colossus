//! Read-only view of a direct child's most recent committed activity.

use super::*;
use crate::agents::{AgentNode, AgentTree, agent_status};

pub(crate) struct AgentTranscript {
    pub(crate) job: Arc<AgentNode>,
    entries: Vec<TranscriptEntry>,
    layout: Option<(usize, TerminalPreferences)>,
    lines: Vec<Line<'static>>,
    last_sequence: Option<u64>,
    last_status: Option<SubagentStatus>,
    failed: bool,
    has_more: bool,
    // While reading earlier rows, freeze the page until the user returns to the tail.
    top: Option<usize>,
    bottom: usize,
    height: usize,
}

impl AgentTranscript {
    pub(crate) fn new(job: Arc<AgentNode>) -> Self {
        Self {
            job,
            entries: Vec::new(),
            layout: None,
            lines: Vec::new(),
            last_sequence: None,
            last_status: None,
            failed: false,
            has_more: false,
            top: None,
            bottom: 0,
            height: 0,
        }
    }

    pub(crate) fn status(&self, tree: &AgentTree) -> SubagentStatus {
        tree.get(&self.job.id)
            .filter(|node| node.child_session_id == self.job.child_session_id)
            .map_or(self.job.status, |node| node.status)
    }

    pub(crate) fn needs_page(&self, tree: &AgentTree) -> bool {
        let status = self.status(tree);
        self.top.is_none()
            && status != SubagentStatus::Queued
            && (status == SubagentStatus::Running
                || self.last_status != Some(status)
                || self.failed)
    }

    pub(crate) fn receive(
        &mut self,
        status: SubagentStatus,
        page: Option<SessionMessagePage>,
        preferences: &TerminalPreferences,
    ) {
        if self.top.is_some() {
            return;
        }
        let Some(page) = page.filter(|page| {
            page.messages.len() <= MAX_TRANSCRIPT_PAGE_MESSAGES
                && page
                    .messages
                    .iter()
                    .all(|row| row.session_id == self.job.child_session_id)
                && page.messages.last().map(|row| row.sequence) >= self.last_sequence
        }) else {
            self.failed = true;
            return;
        };
        self.failed = false;
        self.last_status = Some(status);
        let newest = page.messages.last().map(|row| row.sequence);
        if self.last_sequence != newest {
            self.last_sequence = newest;
            self.has_more = page.has_more;
            // Reuse the terminal's released history projection. Drop the original
            // tools and arguments instead of retaining inspector state in this view.
            self.entries = transcript_from_messages(page.messages, preferences).0;
            self.layout = None;
        }
    }

    fn reflow(&mut self, width: usize, preferences: &TerminalPreferences) {
        if self
            .layout
            .as_ref()
            .is_some_and(|(w, p)| *w == width && p == preferences)
        {
            return;
        }
        self.layout = Some((width, preferences.clone()));
        self.lines.clear();
        let palette = TerminalPalette::for_preferences(preferences);
        if self.has_more {
            self.lines.push(Line::styled(
                "Showing recent activity",
                ratatui_style(palette.meta_style()),
            ));
        }
        for entry in &self.entries {
            if entry.document.is_empty() {
                continue;
            }
            let (name, style) = match entry.kind {
                TranscriptKind::User => ("Task", palette.user_style()),
                TranscriptKind::Assistant => ("Subagent", palette.assistant_style()),
                TranscriptKind::Tool => ("Tool", palette.tool_style()),
                _ => continue,
            };
            if let (TranscriptKind::Tool, [PresentationBlock::Text(summary)]) =
                (entry.kind, entry.document.blocks.as_slice())
            {
                self.lines.push(Line::styled(
                    truncate_width_with_ellipsis(&format!("◆ {summary}"), width),
                    ratatui_style(style),
                ));
                continue;
            }
            self.lines.push(Line::styled(
                name,
                ratatui_style(style).add_modifier(Modifier::BOLD),
            ));
            self.lines
                .extend(styled_document_lines(&entry.document, preferences, width));
        }
    }

    pub(crate) fn latest(&mut self) {
        self.top = None;
    }

    pub(super) fn scroll(&mut self, delta: isize) {
        let next = self.top.unwrap_or(self.bottom).saturating_add_signed(delta);
        self.top = (next < self.bottom).then_some(next);
    }

    pub(super) fn handle_key(&mut self, key: KeyEvent) -> Option<WorkspaceAction> {
        let page = self.height.saturating_sub(1).max(1) as isize;
        match key.code {
            KeyCode::Esc => return Some(WorkspaceAction::CloseCenter),
            KeyCode::Left | KeyCode::Backspace => return Some(WorkspaceAction::AgentRoster),
            KeyCode::Up => self.scroll(-1),
            KeyCode::Down => self.scroll(1),
            KeyCode::PageUp => self.scroll(-page),
            KeyCode::PageDown => self.scroll(page),
            KeyCode::Home => self.scroll(isize::MIN),
            KeyCode::End => self.latest(),
            _ => {}
        }
        None
    }
}

pub(super) fn draw(frame: &mut Frame<'_>, state: &mut TuiState, area: Rect) {
    let pending = state.needs_decision();
    let Some(view) = &mut state.workspace_manager.following else {
        return;
    };
    frame.render_widget(Clear, area);
    let palette = TerminalPalette::for_preferences(&state.preferences);
    let muted = ratatui_style(palette.meta_style());
    let inner = area.inner(ratatui::layout::Margin::new(1, 1));
    let rows = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Min(0),
        Constraint::Length(1),
        Constraint::Length(1),
    ])
    .split(inner);
    let width = usize::from(inner.width).max(1);
    let status = view.status(&state.agents);
    let (symbol, label, tone) = agent_status(status);
    let mut heading = format!("Subagent · {symbol} {label} · Read-only");
    if width >= 55
        && let Some(row) = state
            .workspace_sessions
            .iter()
            .find(|row| row.id == state.session_id)
    {
        heading =
            truncate_width_with_ellipsis(&format!("{heading}   Parent · {}", row.title), width);
    }
    frame.render_widget(
        Paragraph::new(heading)
            .style(ratatui_style(palette.tone_style(tone)).add_modifier(Modifier::BOLD)),
        rows[0],
    );
    frame.render_widget(
        Paragraph::new(truncate_width_with_ellipsis(&view.job.label, width))
            .style(ratatui_style(palette.user_style()).add_modifier(Modifier::BOLD)),
        rows[1],
    );
    view.reflow(width, &state.preferences);
    view.height = usize::from(rows[2].height);
    view.bottom = view.lines.len().saturating_sub(view.height);
    if view.lines.is_empty() {
        let notice = match status {
            SubagentStatus::Queued => "Waiting for the child to start",
            _ if view.failed => "Transcript unavailable. Retrying…",
            _ if view.last_status.is_none() => "Loading transcript…",
            _ => "No recorded messages yet",
        };
        frame.render_widget(Paragraph::new(notice).style(muted), rows[2]);
    } else {
        let start = view.top.unwrap_or(view.bottom).min(view.bottom);
        let visible = view
            .lines
            .iter()
            .skip(start)
            .take(view.height)
            .cloned()
            .collect::<Vec<_>>();
        frame.render_widget(Paragraph::new(visible), rows[2]);
    }
    let (hint, style) = if pending {
        (
            "Parent needs a decision · Esc",
            ratatui_style(palette.tone_style(PresentationTone::Warning)),
        )
    } else if view.failed {
        (
            "Transcript stale · Retrying",
            ratatui_style(palette.error_style()),
        )
    } else if view.top.is_some() {
        ("Paused · End to follow", muted)
    } else if matches!(status, SubagentStatus::Running | SubagentStatus::Queued) {
        ("Following · PgUp to scroll", muted)
    } else {
        ("PgUp / PgDn to scroll", muted)
    };
    frame.render_widget(Paragraph::new(hint).style(style), rows[3]);
    crate::workspace_view::render_actions(
        frame,
        state,
        rows[4],
        &palette,
        &[
            ("[Esc] Parent", WorkspaceAction::CloseCenter),
            ("[←] Agents", WorkspaceAction::AgentRoster),
            ("[End] Latest", WorkspaceAction::AgentLatest),
        ],
    );
}
