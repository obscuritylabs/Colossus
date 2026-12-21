use super::*;
use crate::companion::CompanionView;
use crate::selection::CopyFeedback;

#[cfg(test)]
mod transcript_viewport_tests;

const OBSCURITY_LABS_RED: Color = Color::Rgb(213, 16, 48);
const OBSCURITY_LABS_SEGMENT: &str = "OL //  ";
const WIDE_WELCOME_MIN_WIDTH: usize = 96;
const WIDE_WELCOME_MIN_HEIGHT: usize = 22;

#[cfg(test)]
pub(super) fn render(
    frame: &mut Frame<'_>,
    state: &mut TuiState,
    transcript_start: usize,
    screen_mode: ScreenMode,
) {
    render_with_companion(
        frame,
        state,
        transcript_start,
        screen_mode,
        None,
        frame.area().height,
    );
}

pub(super) fn render_with_companion(
    frame: &mut Frame<'_>,
    state: &mut TuiState,
    transcript_start: usize,
    screen_mode: ScreenMode,
    companion: Option<CompanionView<'_>>,
    screen_height: u16,
) {
    if let Some(recovery) = state.provider_recovery.as_mut() {
        recovery.clear_hit_areas();
    }
    if state.text_selection.render(frame.buffer_mut()) {
        let area = frame.area();
        if area.height > 0 {
            let palette = TerminalPalette::for_preferences(&state.preferences);
            let hint = match state.text_selection.copy_feedback {
                CopyFeedback::Ready => " Selection · Ctrl+C copy · Esc clear ",
                CopyFeedback::Copied => " Selection copied · Esc clear ",
                CopyFeedback::Requested => " Copy requested · F6 terminal selection ",
                CopyFeedback::Failed => " Copy failed · F6 terminal selection ",
            };
            frame.render_widget(
                Paragraph::new(hint).style(ratatui_style(palette.meta_style())),
                Rect::new(area.x, area.bottom() - 1, area.width, 1),
            );
        }
        return;
    }
    state.text_selection.regions.clear();
    render_content(
        frame,
        state,
        transcript_start,
        screen_mode,
        companion,
        screen_height,
    );
    state.text_selection.remember(frame.buffer_mut());
}

fn render_content(
    frame: &mut Frame<'_>,
    state: &mut TuiState,
    transcript_start: usize,
    screen_mode: ScreenMode,
    companion: Option<CompanionView<'_>>,
    screen_height: u16,
) {
    let area = frame.area();
    state.agents.area = None;
    state.workspace_hits.clear();
    state.tool_hits.clear();
    state.companion_area = None;
    state.sidebar_fits = false;
    if state.workspace_center {
        crate::workspace_view::render_center(frame, state, area);
        return;
    }
    let minimum_height = match screen_mode {
        ScreenMode::Alternate => MINIMUM_TERMINAL_HEIGHT,
        ScreenMode::Inline => MINIMUM_INLINE_VIEWPORT_HEIGHT,
    };
    if area.width < MINIMUM_TERMINAL_WIDTH || area.height < minimum_height {
        let notice = Paragraph::new(format!(
            "Colossus needs at least {MINIMUM_TERMINAL_WIDTH}x{MINIMUM_TERMINAL_HEIGHT}. Current: {}x{}.\nYour draft and transcript are preserved.",
            area.width, area.height
        ))
        .alignment(Alignment::Center)
        .block(Block::default().borders(Borders::ALL).title("Resize terminal"))
        .wrap(Wrap { trim: true });
        frame.render_widget(notice, area);
        return;
    }

    if let Some(Overlay::HistorySearch(search)) = state.overlay.as_mut() {
        render_history_search(frame, &state.history, &state.preferences, search, area);
        return;
    }

    if matches!(state.overlay, Some(Overlay::ToolDetails(_))) {
        crate::tool_details::render(frame, state, area);
        return;
    }

    match state.overlay.as_ref() {
        Some(Overlay::Prompt { request, .. })
            if request.kind == InteractivePromptKind::ModelSelection =>
        {
            render_model_picker(frame, state, area);
            return;
        }
        Some(Overlay::SessionBrowser(browser)) => {
            render_session_browser(frame, state, browser, area);
            return;
        }
        Some(Overlay::ModelCatalog(_)) => {
            crate::model_catalog::render(frame, state, area);
            return;
        }
        Some(Overlay::ThemePicker(picker)) => {
            render_theme_picker(frame, state, picker, area);
            return;
        }
        Some(Overlay::SettingsPicker(picker)) => {
            render_settings_picker(frame, state, picker, area);
            return;
        }
        _ => {}
    }

    let header_height = if screen_mode == ScreenMode::Alternate && area.height >= 18 {
        HEADER_HEIGHT
    } else {
        0
    };
    let chrome =
        Layout::vertical([Constraint::Length(header_height), Constraint::Min(0)]).split(area);
    if header_height > 0 {
        render_header(frame, state, chrome[0]);
    }
    state.sidebar_fits = crate::agents::panel_width(chrome[1].width) > 0 && chrome[1].height >= 4;
    let columns = Layout::horizontal([
        Constraint::Min(0),
        Constraint::Length(state.sidebar_width(chrome[1].width)),
    ])
    .split(chrome[1]);
    let content_area = columns[0];
    if let Some(companion) = companion
        .filter(|_| screen_mode == ScreenMode::Alternate && CompanionView::fits(columns[1]))
    {
        state.companion_area = Some(columns[1]);
        state.text_selection.regions.push(columns[1]);
        companion.render(frame, columns[1]);
    } else if columns[1].width > 0 && columns[1].height >= 4 {
        state.agents.area = Some(columns[1]);
        state.text_selection.regions.push(Rect::new(
            columns[1].x + 1,
            columns[1].y + 1,
            columns[1].width.saturating_sub(2),
            columns[1].height.saturating_sub(2),
        ));
        crate::agents::render_agent_tree(frame, state, columns[1]);
    }

    prepare_image_previews(state, content_area);

    let activity_height = u16::from(state.operation.is_some());
    let recovery_height = provider_recovery_height(state);
    let composer_height = if recovery_height > 0 {
        composer_height(state, content_area.width).min(
            content_area
                .height
                .saturating_sub(recovery_height + FOOTER_HEIGHT + 4)
                .max(3),
        )
    } else {
        composer_height(state, content_area.width)
    };
    let approval_height =
        approval_dock_height(state, content_area.height, composer_height, activity_height);
    let plan_execution_height =
        plan_execution_dock_height(state, content_area.height, composer_height, activity_height);
    let decision_height = approval_height.max(plan_execution_height);
    let completion_height = if state.docked_decision_active() {
        0
    } else {
        completion_menu_height(
            state,
            content_area.width,
            content_area.height,
            composer_height.saturating_add(recovery_height),
            activity_height,
        )
    };
    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Min(if screen_mode == ScreenMode::Inline {
                0
            } else {
                3
            }),
            Constraint::Length(activity_height),
            Constraint::Length(completion_height),
            Constraint::Length(decision_height),
            Constraint::Length(recovery_height),
            Constraint::Length(1), // Clear separation above the composer.
            Constraint::Length(composer_height),
            Constraint::Length(FOOTER_HEIGHT),
        ])
        .split(content_area);
    state.text_selection.regions.push(rows[0]);
    state.text_selection.regions.push(Rect::new(
        rows[6].x + 1,
        rows[6].y + 1,
        rows[6].width.saturating_sub(2),
        rows[6].height.saturating_sub(2),
    ));
    let height = usize::from(
        rows[0]
            .height
            .saturating_sub(u16::from(state.new_items > 0)),
    );
    let width = usize::from(rows[0].width).max(20);
    let resize = |state: &mut TuiState| {
        state.transcript_width = width;
        state.transcript_height = height;
    };
    if screen_mode == ScreenMode::Alternate && width != state.transcript_width {
        state.with_transcript_anchor(resize);
    } else {
        resize(state);
    }
    // Inline mode draws into a shorter frame. Use the physical screen height
    // that determined the requested viewport for the welcome breakpoint too.
    render_transcript(
        frame,
        state,
        rows[0],
        transcript_start,
        usize::from(screen_height),
    );
    if screen_mode == ScreenMode::Alternate {
        render_welcome_mark(frame, state, rows[0]);
    }
    if activity_height > 0 {
        render_activity(frame, state, rows[1]);
    }
    if completion_height > 0 {
        render_completion_menu(frame, state, rows[2]);
    }
    if decision_height > 0 {
        if approval_height > 0 {
            render_approval_dock(frame, state, rows[3]);
        } else {
            render_plan_execution_dock(frame, state, rows[3]);
        }
    }
    if recovery_height > 0 {
        render_provider_recovery(frame, state, rows[4]);
    }
    render_composer(frame, state, rows[6]);
    render_footer(frame, state, rows[7], header_height == 0);
    if state.overlay.is_some() && decision_height == 0 {
        render_overlay(frame, state, area);
    }
}

fn prepare_image_previews(state: &mut TuiState, area: Rect) {
    let transcript_size = Size::new(
        area.width.saturating_mul(2).saturating_div(3).clamp(1, 80),
        area.height.saturating_div(2).clamp(1, 24),
    );
    state.preview_transcript_size = transcript_size;
    let transcript_images = state
        .recent_transcript_images()
        .iter()
        .map(|image| image.sha256.clone())
        .collect::<Vec<_>>();
    for digest in transcript_images {
        state.preview_cache.prepare(&digest, transcript_size);
    }
    let pending = state
        .pending_images
        .iter()
        .take(3)
        .map(|image| image.sha256.clone())
        .collect::<Vec<_>>();
    for digest in pending {
        state.preview_cache.prepare(&digest, Size::new(18, 5));
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct TranscriptViewport {
    width: usize,
    height: usize,
    start: usize,
    end: usize,
    scroll_from_bottom: usize,
    welcome_rows: usize,
    preview_size: Size,
    preview_revision: u64,
}

/// Wrapped rows and hit locations for one viewport. Scrolling does not retain
/// a second copy of the off-screen transcript.
pub(super) struct TranscriptViewportLayout {
    viewport: TranscriptViewport,
    preferences: TerminalPreferences,
    top: usize,
    rows: Vec<Line<'static>>,
    tool_placements: Vec<(usize, usize)>,
    image_placements: Vec<TranscriptImagePlacement>,
}

impl TuiState {
    /// One additional wrapped line proves there is more loaded history above the viewport.
    pub(super) fn at_transcript_top(&self) -> bool {
        let visible = self
            .transcript_height
            .saturating_add(self.scroll_from_bottom);
        let tail = transcript_tail(
            self,
            self.transcript_width,
            0..self.transcript.len(),
            false,
            self.preview_transcript_size,
            visible.saturating_add(1),
        );
        tail.0.len() <= visible
    }
}

type TranscriptLines = (
    Vec<Line<'static>>,
    Vec<TranscriptImagePlacement>,
    Vec<(usize, usize)>,
);

fn transcript_tail(
    state: &TuiState,
    width: usize,
    range: std::ops::Range<usize>,
    leading_separator: bool,
    preview_size: Size,
    needed: usize,
) -> TranscriptLines {
    // Render backwards from the live edge. A suffix with enough wrapped
    // lines has exactly the same visible rows as the full transcript.
    // Hidden entries can require a larger window. Do not invent a leading
    // separator at a cut, or let it displace a real row.
    let mut span = needed.max(1);
    loop {
        let start = range.end.saturating_sub(span).max(range.start);
        let rendered = transcript_lines_range_with_images(
            state,
            width,
            start,
            range.end,
            start == range.start && leading_separator,
            Some(preview_size),
        );
        if start == range.start || rendered.0.len() >= needed {
            return rendered;
        }
        span = span.saturating_mul(2);
    }
}

impl TranscriptViewportLayout {
    fn new(state: &TuiState, viewport: TranscriptViewport) -> Self {
        let needed = viewport.height.saturating_add(viewport.scroll_from_bottom);
        let (lines, images, tools) = transcript_tail(
            state,
            viewport.width,
            viewport.start..viewport.end,
            viewport.welcome_rows > 0,
            viewport.preview_size,
            needed,
        );
        let top = (viewport.welcome_rows + lines.len())
            .saturating_sub(viewport.height)
            .saturating_sub(viewport.scroll_from_bottom);
        let bottom = top.saturating_add(viewport.height);
        let start = top.saturating_sub(viewport.welcome_rows);
        let end = bottom
            .saturating_sub(viewport.welcome_rows)
            .min(lines.len());
        let tool_placements = tools
            .iter()
            .filter_map(|&(line, index)| {
                let line = line + viewport.welcome_rows;
                (top..bottom).contains(&line).then(|| (line - top, index))
            })
            .collect();
        let image_placements = images
            .iter()
            .filter_map(|image| {
                let line = image.line + viewport.welcome_rows;
                let image_bottom = line.saturating_add(usize::from(viewport.preview_size.height));
                if line < top || image_bottom > bottom {
                    return None;
                }
                Some(TranscriptImagePlacement {
                    line: line - top,
                    indent: image.indent,
                    digest: image.digest.clone(),
                })
            })
            .collect();
        Self {
            viewport,
            preferences: state.preferences.clone(),
            top,
            rows: lines[start..end].to_vec(),
            tool_placements,
            image_placements,
        }
    }
}

pub(super) fn render_transcript(
    frame: &mut Frame<'_>,
    state: &mut TuiState,
    area: Rect,
    transcript_start: usize,
    viewport_height: usize,
) {
    let (badge_area, transcript_area) = if state.new_items > 0 {
        let rows = Layout::default()
            .direction(Direction::Vertical)
            .constraints([Constraint::Length(1), Constraint::Min(1)])
            .split(area);
        (Some(rows[0]), rows[1])
    } else {
        (None, area)
    };
    if let Some(badge_area) = badge_area {
        let palette = TerminalPalette::for_preferences(&state.preferences);
        frame.render_widget(
            Paragraph::new(Span::styled(
                format!(" ↑ {} new · End returns live ", state.new_items),
                ratatui_style(palette.warning_style()),
            ))
            .alignment(Alignment::Right),
            badge_area,
        );
    }
    let width = usize::from(transcript_area.width).max(20);
    let welcome = if state.welcome_visible {
        welcome_lines(state, width, viewport_height)
    } else {
        Vec::new()
    };
    let visible = usize::from(transcript_area.height);
    let viewport = TranscriptViewport {
        width,
        height: visible,
        start: transcript_start.min(state.transcript.len()),
        end: state.transcript.len(),
        scroll_from_bottom: state.scroll_from_bottom,
        welcome_rows: welcome.len(),
        preview_size: state.preview_transcript_size,
        preview_revision: state.preview_cache.layout_revision(),
    };
    if !state.transcript_layout.as_ref().is_some_and(|layout| {
        layout.viewport == viewport && layout.preferences == state.preferences
    }) {
        state.transcript_layout = Some(TranscriptViewportLayout::new(state, viewport));
    }
    let layout = state
        .transcript_layout
        .as_ref()
        .expect("laid out transcript");

    // Slice before rendering: Paragraph's u16 scroll offset cannot address long histories.
    let paragraph = Paragraph::new(
        welcome
            .into_iter()
            .skip(layout.top)
            .chain(layout.rows.iter().cloned())
            .take(visible)
            .collect::<Vec<_>>(),
    )
    .wrap(Wrap { trim: false });
    frame.render_widget(paragraph, transcript_area);
    for &(line, index) in &layout.tool_placements {
        state.tool_hits.push(crate::tool_details::ToolHit::new(
            Rect::new(
                transcript_area.x,
                transcript_area.y + line as u16,
                transcript_area.width,
                1,
            ),
            index,
            state,
        ));
    }

    if state.preview_cache.native_graphics() {
        for placement in &layout.image_placements {
            let area = Rect::new(
                transcript_area
                    .x
                    .saturating_add(u16::try_from(placement.indent).unwrap_or(u16::MAX)),
                transcript_area
                    .y
                    .saturating_add(u16::try_from(placement.line).unwrap_or(u16::MAX)),
                state.preview_transcript_size.width,
                state.preview_transcript_size.height,
            );
            if area.right() <= transcript_area.right() && area.bottom() <= transcript_area.bottom()
            {
                state.preview_cache.render_native(
                    frame,
                    &placement.digest,
                    state.preview_transcript_size,
                    area,
                );
            }
        }
    }
}

pub(super) fn desired_inline_viewport_height(
    state: &TuiState,
    width: u16,
    screen_height: u16,
    transcript_start: usize,
) -> u16 {
    if screen_height == 0 {
        return 0;
    }
    if width < MINIMUM_TERMINAL_WIDTH {
        return MINIMUM_TERMINAL_HEIGHT.min(screen_height);
    }
    if state.overlay.is_some() || state.workspace_center {
        return screen_height;
    }

    let chat_width = width.saturating_sub(state.sidebar_width(width));
    let composer_height = composer_height(state, chat_width);
    let activity_height = u16::from(state.operation.is_some());
    // Inline completion is rendered on a transient alternate screen. The main
    // screen viewport must therefore remain independent of completion chrome.
    let completion_height = 0;
    let chrome_height = activity_height
        .saturating_add(completion_height)
        .saturating_add(provider_recovery_height(state))
        .saturating_add(composer_height)
        .saturating_add(FOOTER_HEIGHT)
        .saturating_add(1);
    let mut transcript_line_count = transcript_lines_range(
        state,
        usize::from(chat_width).max(20),
        transcript_start.min(state.transcript.len()),
        state.transcript.len(),
        false,
    )
    .len();
    if state.welcome_visible {
        if transcript_line_count > 0
            && state.preferences.transcript_density
                == colossus_contracts::TranscriptDensity::Comfortable
        {
            transcript_line_count = transcript_line_count.saturating_add(1);
        }
        transcript_line_count = transcript_line_count.saturating_add(
            welcome_lines(
                state,
                usize::from(chat_width).max(20),
                usize::from(screen_height),
            )
            .len(),
        );
    }
    let transcript_height = u16::try_from(transcript_line_count).unwrap_or(u16::MAX);

    chrome_height
        .saturating_add(transcript_height)
        .max(state.sidebar_inline_height(width))
        .min(screen_height)
}

pub(super) fn welcome_lines(state: &TuiState, width: usize, height: usize) -> Vec<Line<'static>> {
    let palette = TerminalPalette::for_preferences(&state.preferences);
    let brand = obscurity_labs_brand_style(&state.preferences);
    let accent = ratatui_style(palette.assistant_style()).add_modifier(Modifier::BOLD);
    let primary = ratatui_style(palette.user_style()).add_modifier(Modifier::BOLD);
    let secondary = ratatui_style(palette.meta_style());
    let ready =
        ratatui_style(palette.tone_style(PresentationTone::Success)).add_modifier(Modifier::BOLD);
    let warning = ratatui_style(palette.warning_style()).add_modifier(Modifier::BOLD);
    let security_style = if state.security_posture.is_hardened() {
        ready
    } else {
        warning
    };
    let security_state = if state.security_posture.is_hardened() {
        "hardened".to_owned()
    } else {
        format!(
            "{} warning{}",
            state.security_posture.finding_count(),
            if state.security_posture.finding_count() == 1 {
                ""
            } else {
                "s"
            }
        )
    };
    let workspace = welcome_workspace(&state.workspace);
    let route = sanitize_approval_field(
        &state
            .footer
            .route
            .replace(" via ", " · ")
            .replace('@', " · "),
    );
    let sandbox_profile = sanitize_approval_field(&state.sandbox_profile);
    let approval_mode = sanitize_approval_field(&state.footer.approval_mode);
    let readiness = sanitize_approval_field(&state.footer.status);
    let persistence = if state.session_saved {
        "durable"
    } else {
        "unsaved"
    };
    let session_state = format!("{persistence} · {}", readiness.to_lowercase());
    let status_style = if state.session_saved && readiness.eq_ignore_ascii_case("ready") {
        ready
    } else {
        secondary
    };
    let wide = wide_welcome_layout(width, height);
    let roomy = width >= 58 && height >= 20;
    let inset = if roomy { "  " } else { "" };
    let inner = width.saturating_sub(inset.len());
    let mut lines = vec![Line::from(vec![
        Span::styled(OBSCURITY_LABS_SEGMENT, brand),
        Span::styled("COLOSSUS", accent),
        Span::styled(if wide { "    OBSCURITY LABS" } else { "" }, secondary),
    ])];
    if roomy {
        lines.push(Line::default());
    }
    lines.push(Line::styled("What do you want to work on?", primary));
    lines.push(Line::styled(
        crate::header::workspace_tail(&workspace, inner),
        secondary,
    ));
    if roomy {
        lines.push(Line::default());
        for (key, label) in [
            ("Prompt", "Build or change something"),
            ("/plan", "Plan it first"),
            ("/resume", "Resume recent work"),
            ("/tools", "Inspect capabilities"),
        ] {
            lines.push(Line::from(vec![
                Span::styled(format!("{key:<12}"), primary),
                Span::styled(label, if key == "Prompt" { accent } else { secondary }),
            ]));
        }
        lines.push(Line::default());
    } else {
        lines.push(Line::styled("› Build or change something", accent));
        lines.push(Line::styled("/plan · /resume · /tools", primary));
    }
    if wide {
        lines.push(welcome_status_row(
            "RUNTIME",
            &route,
            accent,
            Some(("SANDBOX", &sandbox_profile, accent)),
            inner,
            secondary,
        ));
        lines.push(welcome_status_row(
            "APPROVAL",
            &approval_mode,
            accent,
            Some(("SESSION", &session_state, status_style)),
            inner,
            secondary,
        ));
        lines.push(welcome_status_row(
            "SECURITY",
            &security_state,
            security_style,
            None,
            inner,
            secondary,
        ));
    } else {
        // Approval already has a reserved place in the footer. Give both runtime
        // and sandbox their own width here, even when a route is very long.
        let available = inner.saturating_sub(3);
        let sandbox = truncate_width_with_ellipsis(
            &sandbox_profile,
            available.saturating_sub(12).max(available / 2),
        );
        let route_width = available.saturating_sub(UnicodeWidthStr::width(sandbox.as_str()));
        lines.push(Line::styled(
            format!(
                "{} · {sandbox}",
                truncate_width_with_ellipsis(&route, route_width)
            ),
            secondary,
        ));
        let label = if inner >= 52 { "Session  " } else { "" };
        let status_width = inner.saturating_sub(label.len() + 3 + security_state.len());
        lines.push(Line::from(vec![
            Span::styled(label, secondary),
            Span::styled(
                truncate_width_with_ellipsis(&session_state, status_width),
                status_style,
            ),
            Span::styled(" · ", secondary),
            Span::styled(security_state, security_style),
        ]));
    }
    if roomy {
        for line in &mut lines {
            line.spans.insert(0, Span::raw(inset));
        }
    }
    lines
}

fn wide_welcome_layout(width: usize, height: usize) -> bool {
    width >= WIDE_WELCOME_MIN_WIDTH && height >= WIDE_WELCOME_MIN_HEIGHT
}

fn welcome_status_row(
    left_label: &str,
    left_value: &str,
    left_value_style: Style,
    right: Option<(&str, &str, Style)>,
    width: usize,
    label_style: Style,
) -> Line<'static> {
    let label_width = 10;
    let right_column = width / 2;
    let left_room = if right.is_some() {
        right_column.saturating_sub(2)
    } else {
        width
    };
    let left = truncate_width_with_ellipsis(left_value, left_room.saturating_sub(label_width + 3));
    let mut spans = vec![
        Span::styled(format!("// {left_label:<label_width$}"), label_style),
        Span::styled(left, left_value_style),
    ];
    if let Some((right_label, right_value, right_style)) = right {
        let used: usize = spans.iter().map(Span::width).sum();
        spans.push(Span::raw(" ".repeat(right_column.saturating_sub(used))));
        spans.push(Span::styled(
            format!("// {right_label:<label_width$}"),
            label_style,
        ));
        spans.push(Span::styled(
            truncate_width_with_ellipsis(
                right_value,
                width.saturating_sub(right_column + label_width + 3),
            ),
            right_style,
        ));
    }
    Line::from(spans)
}

pub(super) fn welcome_workspace(workspace: &str) -> String {
    format!("{} · new session", workspace_display(workspace))
}

pub(super) fn workspace_display(workspace: &str) -> String {
    let user_home = std::env::var("HOME")
        .or_else(|_| std::env::var("USERPROFILE"))
        .ok();
    let display = user_home
        .as_deref()
        .and_then(|user_home| workspace.strip_prefix(user_home))
        .map_or_else(|| workspace.to_owned(), |relative| format!("~{relative}"));
    sanitize_approval_field(&display)
}

pub(super) fn transcript_lines<'a>(state: &'a TuiState, width: usize) -> Vec<Line<'a>> {
    transcript_lines_range(state, width, 0, state.transcript.len(), false)
}

pub(super) fn transcript_lines_range<'a>(
    state: &'a TuiState,
    width: usize,
    start: usize,
    end: usize,
    leading_separator: bool,
) -> Vec<Line<'a>> {
    transcript_lines_range_with_images(
        state,
        width,
        start,
        end,
        leading_separator,
        Some(state.preview_transcript_size),
    )
    .0
}

pub(super) fn companion_transcript_lines(
    state: &TuiState,
    width: usize,
    start: usize,
) -> Vec<Line<'_>> {
    transcript_lines_range_with_images(state, width, start, state.transcript.len(), false, None).0
}

struct TranscriptImagePlacement {
    line: usize,
    indent: usize,
    digest: String,
}

/// Consult the transcript, not just this slice. Inline history can commit
/// commentary, each tool and the final reply in separate draws.
fn compact_tool(state: &TuiState, index: usize) -> Option<&TranscriptRenderSource> {
    if state.preferences.events_mode != colossus_contracts::EventDisplayMode::Compact {
        return None;
    }
    state
        .transcript_sources
        .get(index)?
        .as_ref()
        .filter(|source| {
            source.inspectable()
                && matches!(
                    state.transcript[index].document.blocks.first(),
                    Some(PresentationBlock::Text(_))
                )
        })
}

fn continues_reply(state: &TuiState, index: usize) -> bool {
    // Only cross adjacent tool rows. A user, command, system error or a
    // separate assistant message starts its own block.
    let mut start = index;
    while start > 0 && compact_tool(state, start - 1).is_some() {
        start -= 1;
    }
    start != index
        && start > 0
        && matches!(
            state.transcript[start - 1].kind,
            TranscriptKind::Assistant | TranscriptKind::User
        )
}

fn transcript_lines_range_with_images(
    state: &TuiState,
    width: usize,
    start: usize,
    end: usize,
    leading_separator: bool,
    image_preview_size: Option<Size>,
) -> TranscriptLines {
    let palette = TerminalPalette::for_preferences(&state.preferences);
    let mut lines = Vec::new();
    let mut image_placements = Vec::new();
    let mut tool_placements = Vec::new();
    let mut visible_entries = 0_usize;
    let start = start.min(state.transcript.len());
    let end = end.min(state.transcript.len());
    for (offset, entry) in state.transcript[start..end].iter().enumerate() {
        let entry_index = start.saturating_add(offset);
        if entry.document.is_empty() {
            continue;
        }
        let comfortable = state.preferences.transcript_density
            == colossus_contracts::TranscriptDensity::Comfortable;
        let compact = compact_tool(state, entry_index);
        let previous = entry_index.checked_sub(1);
        let adjacent_tool = previous.is_some_and(|index| compact_tool(state, index).is_some());
        if comfortable
            && (visible_entries > 0 || leading_separator)
            && !(compact.is_some() && adjacent_tool)
        {
            lines.push(Line::default());
        }
        visible_entries += 1;
        let inspectable = state
            .transcript_sources
            .get(entry_index)
            .and_then(Option::as_ref)
            .is_some_and(TranscriptRenderSource::inspectable);
        if let Some(source) = compact
            && let Some(PresentationBlock::Text(summary)) = entry.document.blocks.first()
        {
            if comfortable
                && previous
                    .is_some_and(|index| state.transcript[index].kind == TranscriptKind::User)
            {
                lines.push(Line::styled(
                    "● Colossus",
                    ratatui_style(palette.assistant_style()).add_modifier(Modifier::BOLD),
                ));
            }
            tool_placements.push((lines.len(), entry_index));
            // Render only the already bounded summary. Keep long results behind inspection.
            let style = if entry.kind == TranscriptKind::Error {
                palette.error_style()
            } else {
                palette.tool_style()
            };
            let indent = if comfortable { "  " } else { "" };
            let row = truncate_width_with_ellipsis(
                &format!("{indent}▸ {} {summary}", source.status_marker()),
                width,
            );
            let split = row.find(" · ").unwrap_or(row.len());
            lines.push(Line::from(vec![
                Span::styled(row[..split].to_owned(), ratatui_style(style)),
                Span::styled(row[split..].to_owned(), ratatui_style(palette.meta_style())),
            ]));
            continue;
        }
        if inspectable {
            tool_placements.push((lines.len(), entry_index));
        }
        let (marker, label) = match entry.kind {
            TranscriptKind::User => ("›", "You"),
            TranscriptKind::Assistant => ("●", "Colossus"),
            TranscriptKind::Tool => ("◆", "Tool"),
            TranscriptKind::Command => ("›", "Command"),
            TranscriptKind::Error => ("!", "Error"),
        };
        let label_style = match entry.kind {
            TranscriptKind::User => palette.user_style(),
            TranscriptKind::Command => palette.meta_style(),
            TranscriptKind::Assistant => palette.assistant_style(),
            TranscriptKind::Tool => palette.tool_style(),
            TranscriptKind::Error => palette.error_style(),
        };
        let has_semantic_heading = entry
            .document
            .blocks
            .first()
            .is_some_and(|block| matches!(block, PresentationBlock::Card { .. }));
        let indent_body = comfortable
            && !(has_semantic_heading
                && matches!(
                    entry.kind,
                    TranscriptKind::Tool | TranscriptKind::Command | TranscriptKind::Error
                ));
        if indent_body
            && !(entry.kind == TranscriptKind::Assistant && continues_reply(state, entry_index))
        {
            lines.push(Line::from(vec![
                Span::styled(
                    format!("{marker} "),
                    ratatui_style(label_style).add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    label,
                    ratatui_style(label_style).add_modifier(Modifier::BOLD),
                ),
            ]));
        }
        let content_width = width.saturating_sub(if indent_body { 2 } else { 0 }).max(1);
        let (rendered, images) = if state.security_posture_entry == Some(entry_index) {
            (security_posture_lines(state, content_width), Vec::new())
        } else {
            transcript_document_lines(
                state,
                &entry.document,
                content_width,
                inspectable,
                image_preview_size,
            )
        };
        let rendered_start = lines.len();
        image_placements.extend(images.into_iter().map(|(line, digest)| {
            TranscriptImagePlacement {
                line: rendered_start.saturating_add(line),
                indent: usize::from(indent_body) * 2,
                digest,
            }
        }));
        lines.extend(rendered.into_iter().map(|mut line| {
            if indent_body && !line.spans.is_empty() {
                line.spans
                    .insert(0, Span::styled("  ", ratatui_style(palette.meta_style())));
            }
            line
        }));
    }
    (lines, image_placements, tool_placements)
}

fn transcript_document_lines(
    state: &TuiState,
    document: &PresentationDocument,
    width: usize,
    inline_tool: bool,
    image_preview_size: Option<Size>,
) -> (Vec<Line<'static>>, Vec<(usize, String)>) {
    let mut preferences = state.preferences.clone();
    if inline_tool && preferences.events_mode == colossus_contracts::EventDisplayMode::Verbose {
        // The document retains structured details. Inline source snippets use the
        // existing head/tail preview; click inspection keeps the fuller wrapped view.
        preferences.events_mode = colossus_contracts::EventDisplayMode::Compact;
    }
    let renderer = StyledDocumentRenderer::for_transcript(preferences, width);
    let mut lines = Vec::new();
    let mut images = Vec::new();
    for block in &document.blocks {
        if let Some(size) = image_preview_size
            && let PresentationBlock::Image(image) = block
            && let Some(preview) = state.preview_cache.lines(&image.sha256, size)
        {
            images.push((lines.len(), image.sha256.clone()));
            lines.extend(preview.iter().cloned());
        }
        lines.extend(
            renderer
                .render(&PresentationDocument::from_block(block.clone()))
                .into_iter()
                .map(|line| {
                    Line::from(
                        line.spans
                            .into_iter()
                            .map(|span| Span::styled(span.content, ratatui_style(span.style)))
                            .collect::<Vec<_>>(),
                    )
                }),
        );
    }
    (lines, images)
}

pub(super) fn security_posture_lines(state: &TuiState, width: usize) -> Vec<Line<'static>> {
    let palette = TerminalPalette::for_preferences(&state.preferences);
    let warning = ratatui_style(palette.warning_style()).add_modifier(Modifier::BOLD);
    let mut primary_style = palette.assistant_style();
    primary_style.bold = true;
    primary_style.dim = false;
    let primary = ratatui_style(primary_style);
    let mut recommendation_style = palette.meta_style();
    recommendation_style.dim = true;
    let recommendation = ratatui_style(recommendation_style);
    let count = state.security_posture.finding_count();
    let mut lines = vec![Line::from(vec![
        Span::styled("! ", warning),
        Span::styled(
            format!(
                "Security posture · {count} warning{}",
                if count == 1 { "" } else { "s" }
            ),
            warning,
        ),
    ])];

    for finding in &state.security_posture.findings {
        let summary = sanitize_approval_field(&finding.summary);
        let summary_prefix = "  • ";
        let summary_continuation = "    ";
        let summary_width = width
            .saturating_sub(UnicodeWidthStr::width(summary_prefix))
            .max(1);
        for (index, segment) in wrap_approval_value(&summary, summary_width)
            .into_iter()
            .enumerate()
        {
            lines.push(Line::from(vec![
                Span::styled(
                    if index == 0 {
                        summary_prefix
                    } else {
                        summary_continuation
                    },
                    warning,
                ),
                Span::styled(segment, primary),
            ]));
        }

        let remediation = sanitize_approval_field(match finding.code.as_str() {
            "sandbox.danger_full_access" => {
                "Use an isolating native, windows_job, or oci boundary."
            }
            _ => &finding.remediation,
        });
        let recommendation_prefix = "    Recommendation: ";
        let recommendation_continuation = "                    ";
        let recommendation_width = width
            .saturating_sub(UnicodeWidthStr::width(recommendation_prefix))
            .max(1);
        for (index, segment) in wrap_approval_value(&remediation, recommendation_width)
            .into_iter()
            .enumerate()
        {
            lines.push(Line::from(vec![
                Span::styled(
                    if index == 0 {
                        recommendation_prefix
                    } else {
                        recommendation_continuation
                    },
                    recommendation,
                ),
                Span::styled(segment, recommendation),
            ]));
        }
    }
    if state.welcome_visible {
        lines.push(Line::default());
    }
    lines
}

pub(super) fn render_activity(frame: &mut Frame<'_>, state: &TuiState, area: Rect) {
    let elapsed = state
        .started_at
        .map_or(0.0, |started| started.elapsed().as_secs_f64());
    let palette = TerminalPalette::for_preferences(&state.preferences);
    let frame_text = palette.activity_frame(elapsed, false);
    let retry_copy = state.provider_retry.as_ref().map(|retry| {
        let next = retry
            .retry_at
            .as_deref()
            .and_then(|value| {
                time::OffsetDateTime::parse(value, &time::format_description::well_known::Rfc3339)
                    .ok()
            })
            .map(|deadline| {
                ((deadline - time::OffsetDateTime::now_utc())
                    .whole_milliseconds()
                    .max(0)
                    + 999)
                    / 1_000
            });
        let detail = match next {
            Some(seconds) if seconds > 0 => format!("next attempt in {seconds}s"),
            _ => "retrying now".into(),
        };
        format!(
            "Reconnecting to provider · Retry {} of {} · {detail}",
            retry.attempt, retry.max_retries
        )
    });
    let cancelling = state.control.as_ref().is_some_and(RunControl::is_cancelled);
    let activity = if state
        .control
        .as_ref()
        .is_some_and(RunControl::is_interrupted)
    {
        "interrupt requested · waiting for the active effect to settle"
    } else if cancelling {
        "cancelling after the current effect settles"
    } else {
        retry_copy
            .as_deref()
            .or(state.activity.as_deref())
            .unwrap_or("working")
    };
    let style = if cancelling || state.provider_retry.is_some() {
        palette.warning_style()
    } else {
        palette.activity_style()
    };
    let queued = if state.queue.is_empty() {
        String::new()
    } else {
        format!(" · {} queued", state.queue.len())
    };
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(format!(" {frame_text} "), ratatui_style(style)),
            Span::styled(
                format!("{activity} · {elapsed:.1}s{queued}"),
                ratatui_style(style),
            ),
        ])),
        area,
    );
}

pub(super) fn render_completion_menu(frame: &mut Frame<'_>, state: &TuiState, area: Rect) {
    let candidates = state.completion_menu_candidates();
    let Some(context) = state.structured_completion_context() else {
        return;
    };
    if candidates.is_empty() || area.height < 3 {
        return;
    }
    let selected = state.composer.completion_index.unwrap_or(0) % candidates.len();
    let visible_rows = usize::from(area.height.saturating_sub(2));
    let first = selected
        .saturating_add(1)
        .saturating_sub(visible_rows)
        .min(candidates.len().saturating_sub(visible_rows));
    let palette = TerminalPalette::for_preferences(&state.preferences);
    let candidate_style = match context.kind {
        CompletionKind::Command => palette.assistant_style(),
        CompletionKind::Skill => palette.tool_style(),
    };
    let visible_candidates = candidates
        .iter()
        .enumerate()
        .skip(first)
        .take(visible_rows)
        .collect::<Vec<_>>();
    let command_width = visible_candidates
        .iter()
        .map(|(_, candidate)| UnicodeWidthStr::width(**candidate))
        .max()
        .unwrap_or(1)
        .min(MAX_COMMAND_COLUMN_WIDTH);
    let description_width = if context.kind == CompletionKind::Command {
        visible_candidates
            .iter()
            .filter_map(|(_, candidate)| command_description(candidate))
            .map(UnicodeWidthStr::width)
            .max()
            .unwrap_or(0)
            .min(MAX_DESCRIPTION_COLUMN_WIDTH)
    } else {
        0
    };
    let label = match context.kind {
        CompletionKind::Command => "Commands",
        CompletionKind::Skill => "Skills",
    };
    let title = if candidates.len() > visible_rows {
        format!(
            " {label} · {}   Showing {}–{} ",
            candidates.len(),
            first + 1,
            first + visible_candidates.len()
        )
    } else {
        format!(" {label} · {} ", candidates.len())
    };
    let controls = " ↑/↓ select · Tab accept · Esc hide ";
    let desired_content_width =
        2 + command_width + usize::from(description_width > 0) * (2 + description_width);
    let desired_width = (desired_content_width + 2)
        .max(UnicodeWidthStr::width(title.as_str()) + 2)
        .max(UnicodeWidthStr::width(controls) + 2);
    let minimum_width = if area.width >= ROOMY_COMPLETION_MENU_WIDTH
        && area.height >= u16::try_from(ROOMY_COMPLETION_MENU_ROWS + 2).unwrap_or(u16::MAX)
    {
        ROOMY_COMPLETION_MENU_WIDTH
    } else {
        MIN_COMPLETION_MENU_WIDTH
    };
    let menu_width = u16::try_from(desired_width)
        .unwrap_or(u16::MAX)
        .max(minimum_width.min(area.width))
        .min(area.width);
    let menu_area = Rect::new(area.x, area.y, menu_width, area.height);
    let content_width = usize::from(menu_width.saturating_sub(2)).max(1);
    let available_after_marker = content_width.saturating_sub(2);
    let show_descriptions = description_width > 0
        && available_after_marker >= command_width + 2 + MIN_DESCRIPTION_COLUMN_WIDTH;
    let command_column_width = if show_descriptions {
        command_width.min(available_after_marker.saturating_sub(2 + MIN_DESCRIPTION_COLUMN_WIDTH))
    } else {
        command_width.min(available_after_marker)
    };
    let description_column_width = available_after_marker
        .saturating_sub(command_column_width)
        .saturating_sub(2);
    let description_style = ratatui_style(palette.meta_style());
    let highlight = browser_selection_style(&palette);
    let lines = visible_candidates
        .into_iter()
        .map(|(index, candidate)| {
            let is_selected = index == selected;
            let marker = if is_selected { "› " } else { "  " };
            let style = if is_selected {
                highlight
            } else {
                ratatui_style(candidate_style)
            };
            let command = truncate_width_with_ellipsis(candidate, command_column_width);
            let pad = command_column_width.saturating_sub(UnicodeWidthStr::width(command.as_str()));
            let mut spans = vec![
                Span::styled(marker, style),
                Span::styled(command, style),
                Span::raw(" ".repeat(pad)),
            ];
            if show_descriptions {
                spans.push(Span::raw("  "));
                spans.push(Span::styled(
                    truncate_width_with_ellipsis(
                        command_description(candidate).unwrap_or_default(),
                        description_column_width,
                    ),
                    if is_selected {
                        highlight
                    } else {
                        description_style
                    },
                ));
            }
            let mut line = Line::from(spans);
            if is_selected {
                line.push_span(Span::raw(
                    " ".repeat(content_width.saturating_sub(line.width())),
                ));
                line = line.style(highlight);
            }
            line
        })
        .collect::<Vec<_>>();
    frame.render_widget(Clear, menu_area);
    frame.render_widget(
        Paragraph::new(lines).block(
            Block::default()
                .borders(Borders::ALL)
                .border_style(ratatui_style(palette.meta_style()))
                .title(Span::styled(
                    title,
                    ratatui_style(palette.user_style()).add_modifier(Modifier::BOLD),
                ))
                .title_bottom(Span::styled(controls, ratatui_style(palette.meta_style()))),
        ),
        menu_area,
    );
}

fn obscurity_labs_brand_style(preferences: &TerminalPreferences) -> Style {
    let style = Style::default().add_modifier(Modifier::BOLD);
    if preferences.theme == colossus_contracts::ThemeName::Mono {
        style
    } else {
        style.fg(OBSCURITY_LABS_RED)
    }
}

fn render_overlay(frame: &mut Frame<'_>, state: &TuiState, area: Rect) {
    if state.docked_decision_kind().is_some() {
        render_approval_dock(frame, state, area);
        return;
    }
    if state.plan_decision_active() {
        render_plan_execution_dock(frame, state, area);
        return;
    }
    let overlay_area = match state.overlay.as_ref() {
        Some(Overlay::RecoveryReview(_)) => crate::recovery_review::area(area),
        Some(Overlay::Prompt { request, .. })
            if request.document.is_empty() && !request.choices.is_empty() =>
        {
            picker_rect(area, &request.choices)
        }
        _ => centered_rect(80, 60, area),
    };
    frame.render_widget(Clear, overlay_area);
    let (title, mut lines) = match state.overlay.as_ref() {
        Some(Overlay::Prompt {
            request,
            input,
            selected,
            ..
        }) => {
            let inner_width = usize::from(overlay_area.width.saturating_sub(2)).max(1);
            let inner_height = usize::from(overlay_area.height.saturating_sub(2)).max(1);
            let lines = prompt_lines(
                request,
                input,
                *selected,
                &state.preferences,
                inner_width,
                inner_height,
            );
            let title = selected.map_or_else(
                || request.title.clone(),
                |selected| {
                    format!(
                        "{} · {}/{}",
                        request.title,
                        selected + 1,
                        request.choices.len()
                    )
                },
            );
            (title, lines)
        }
        Some(Overlay::QueuePaused) => (
            "Queued turns paused".into(),
            vec![
                Line::from("The previous operation failed or was cancelled."),
                Line::from(format!("{} queued turn(s) remain.", state.queue.len())),
                Line::default(),
                Line::from("Enter/R: resume queue · C: clear queue · Esc: keep paused"),
            ],
        ),
        Some(Overlay::RecoveryReview(review)) => (
            "Recovery · Review tool effects".into(),
            crate::recovery_review::lines(review),
        ),
        Some(
            Overlay::ToolDetails(_)
            | Overlay::SessionBrowser(_)
            | Overlay::ModelCatalog(_)
            | Overlay::ThemePicker(_)
            | Overlay::HistorySearch(_)
            | Overlay::SettingsPicker(_)
            | Overlay::PlanReviewChoice { .. }
            | Overlay::PlanExecutionChoice { .. },
        ) => return,
        None => return,
    };
    if lines.is_empty() {
        lines.push(Line::default());
    }
    frame.render_widget(
        Paragraph::new(lines)
            .block(
                Block::default()
                    .borders(Borders::ALL)
                    .title(title)
                    .style(Style::default().bg(Color::Reset)),
            )
            .wrap(Wrap { trim: false }),
        overlay_area,
    );
}

pub(super) fn approval_dock_height(
    state: &TuiState,
    total_height: u16,
    composer_height: u16,
    activity_height: u16,
) -> u16 {
    if state.docked_decision_kind().is_none() {
        return 0;
    }
    let available = total_height
        .saturating_sub(MINIMUM_APPROVAL_TRANSCRIPT_ROWS)
        .saturating_sub(activity_height)
        .saturating_sub(composer_height)
        .saturating_sub(FOOTER_HEIGHT);
    if available < MIN_APPROVAL_DOCK_ROWS {
        return 0;
    }
    available.min(MAX_APPROVAL_DOCK_ROWS)
}

fn render_approval_dock(frame: &mut Frame<'_>, state: &TuiState, area: Rect) {
    let Some(Overlay::Prompt {
        request,
        selected,
        approval_section,
        document_scroll,
        ..
    }) = state.overlay.as_ref()
    else {
        return;
    };
    let palette = TerminalPalette::for_preferences(&state.preferences);
    let title = selected.map_or_else(
        || format!(" {} · {} ", request.title, approval_section.label()),
        |index| {
            format!(
                " {} · {} · {}/{} ",
                request.title,
                approval_section.label(),
                index + 1,
                request.choices.len()
            )
        },
    );
    let block = Block::default()
        .borders(Borders::ALL)
        .title(Span::styled(title, ratatui_style(palette.warning_style())));
    let inner = block.inner(area);
    frame.render_widget(Clear, area);
    frame.render_widget(block, area);
    if inner.width == 0 || inner.height == 0 {
        return;
    }

    let controls = inner.height.min(3);
    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Min(0),
            Constraint::Length(u16::from(controls >= 3)),
            Constraint::Length(u16::from(controls >= 2)),
            Constraint::Length(u16::from(controls >= 1)),
        ])
        .split(inner);
    let document_lines = approval_section_lines(
        &request.document,
        request.kind,
        *approval_section,
        &state.preferences,
        &palette,
        usize::from(rows[0].width).max(1),
    );
    let visible = usize::from(rows[0].height);
    let document_line_count = document_lines.len();
    let maximum_scroll = document_line_count.saturating_sub(visible);
    let scroll = (*document_scroll).min(maximum_scroll);
    // Lines are already wrapped. Slice with the full usize offset before handing
    // the viewport to Ratatui, whose Paragraph scroll offsets are only u16.
    let document_viewport = document_lines
        .into_iter()
        .skip(scroll)
        .take(visible)
        .collect::<Vec<_>>();
    frame.render_widget(
        Paragraph::new(document_viewport).wrap(Wrap { trim: false }),
        rows[0],
    );

    if rows[1].height > 0 {
        frame.render_widget(
            Paragraph::new(approval_section_line(
                *approval_section,
                &palette,
                rows[1].width,
            )),
            rows[1],
        );
    }
    if rows[2].height > 0 {
        frame.render_widget(
            Paragraph::new(approval_choice_line(
                request,
                *selected,
                &palette,
                rows[2].width,
            )),
            rows[2],
        );
    }
    if rows[3].height > 0 {
        let dismissal = if request.kind == InteractivePromptKind::SandboxBoundaryAcknowledgement {
            "Esc keep blocked"
        } else {
            "Esc deny"
        };
        let mut hint = format!("{dismissal} · ↑/↓ choose · Enter confirm · Tab sections");
        if maximum_scroll > 0 {
            let first = scroll.saturating_add(1);
            let last = scroll.saturating_add(visible).min(document_line_count);
            hint.push_str(&format!(
                " · PgUp/PgDn details {first}-{last}/{}",
                document_line_count
            ));
        }
        frame.render_widget(
            Paragraph::new(Span::styled(
                truncate_width(&hint, usize::from(rows[3].width)),
                ratatui_style(palette.warning_style()),
            )),
            rows[3],
        );
    }
}

fn approval_section_lines(
    document: &PresentationDocument,
    kind: InteractivePromptKind,
    section: ApprovalSection,
    preferences: &TerminalPreferences,
    palette: &TerminalPalette,
    width: usize,
) -> Vec<Line<'static>> {
    if section == ApprovalSection::Summary && kind == InteractivePromptKind::Approval {
        let mut entries = Vec::new();
        collect_approval_summary_entries(&document.blocks, &mut entries);
        if !entries.is_empty() {
            return compact_approval_summary_lines(&entries, palette, width);
        }
    }
    styled_document_lines(
        &approval_section_document(document, kind, section),
        preferences,
        width,
    )
}

fn collect_approval_summary_entries(
    blocks: &[PresentationBlock],
    entries: &mut Vec<(String, String)>,
) {
    for block in blocks {
        match block {
            PresentationBlock::KeyValue(values) => entries.extend(values.iter().cloned()),
            PresentationBlock::Card { body, .. } => {
                collect_approval_summary_entries(body, entries);
            }
            _ => {}
        }
    }
}

pub(super) fn compact_approval_summary_lines(
    entries: &[(String, String)],
    palette: &TerminalPalette,
    width: usize,
) -> Vec<Line<'static>> {
    let label_width = entries
        .iter()
        .map(|(label, _)| UnicodeWidthStr::width(label.as_str()))
        .max()
        .unwrap_or(1)
        .min((width / 3).clamp(8, 18));
    let value_width = width.saturating_sub(label_width.saturating_add(2)).max(1);
    let mut label_style = palette.meta_style();
    label_style.bold = true;
    label_style.dim = false;
    let mut value_style = palette.meta_style();
    value_style.dim = false;

    let mut lines = Vec::new();
    for (label, value) in entries {
        let label = sanitize_approval_field(label);
        let label = truncate_width_with_ellipsis(&label, label_width);
        let padding = label_width.saturating_sub(UnicodeWidthStr::width(label.as_str()));
        let value = sanitize_approval_field(value);
        for (index, segment) in wrap_approval_value(&value, value_width)
            .into_iter()
            .enumerate()
        {
            let gutter = if index == 0 {
                format!("{label}{}", " ".repeat(padding))
            } else {
                " ".repeat(label_width)
            };
            lines.push(Line::from(vec![
                Span::styled(gutter, ratatui_style(label_style)),
                Span::raw("  "),
                Span::styled(segment, ratatui_style(value_style)),
            ]));
        }
    }
    lines
}

/// Wraps a sanitized approval value to `width` display columns without
/// discarding any character, so authorization-relevant detail stays legible and
/// scrollable instead of being replaced by an ellipsis.
pub(super) fn wrap_approval_value(value: &str, width: usize) -> Vec<String> {
    let width = width.max(1);
    let mut lines = Vec::new();
    let mut current = String::new();
    let mut current_width = 0;
    let mut break_at = None;
    for character in value.chars() {
        let character_width = UnicodeWidthChar::width(character).unwrap_or(0);
        if !current.is_empty() && current_width + character_width > width {
            match break_at.filter(|index| *index < current.len()) {
                Some(index) => {
                    let remainder = current.split_off(index);
                    lines.push(std::mem::take(&mut current));
                    current_width = UnicodeWidthStr::width(remainder.as_str());
                    current = remainder;
                }
                None => {
                    lines.push(std::mem::take(&mut current));
                    current_width = 0;
                }
            }
            break_at = None;
        }
        current.push(character);
        current_width += character_width;
        if character == ' ' {
            break_at = Some(current.len());
        }
    }
    if !current.is_empty() || lines.is_empty() {
        lines.push(current);
    }
    lines
}

pub(super) fn sanitize_approval_field(value: &str) -> String {
    value
        .chars()
        .filter_map(|character| match character {
            '\n' | '\r' | '\t' => Some(' '),
            '\u{200b}' | '\u{200c}' | '\u{200d}' | '\u{feff}' => None,
            character if character.is_control() => None,
            character => Some(character),
        })
        .take(1024 * 1024)
        .collect()
}

pub(super) fn truncate_width_with_ellipsis(value: &str, maximum: usize) -> String {
    if UnicodeWidthStr::width(value) <= maximum {
        return value.to_owned();
    }
    if maximum == 0 {
        return String::new();
    }
    let mut truncated = truncate_width(value, maximum.saturating_sub(1));
    truncated.push('…');
    truncated
}

pub(super) fn styled_document_lines(
    document: &PresentationDocument,
    preferences: &TerminalPreferences,
    width: usize,
) -> Vec<Line<'static>> {
    StyledDocumentRenderer::for_transcript(preferences.clone(), width)
        .render(document)
        .into_iter()
        .map(|line| {
            Line::from(
                line.spans
                    .into_iter()
                    .map(|span| Span::styled(span.content, ratatui_style(span.style)))
                    .collect::<Vec<_>>(),
            )
        })
        .collect()
}

pub(super) fn approval_section_document(
    document: &PresentationDocument,
    kind: InteractivePromptKind,
    section: ApprovalSection,
) -> PresentationDocument {
    match section {
        ApprovalSection::Summary => PresentationDocument {
            blocks: approval_summary_blocks(&document.blocks),
        },
        ApprovalSection::Request => {
            let mut blocks = Vec::new();
            let mut scope = Vec::new();
            collect_approval_summary_entries(&document.blocks, &mut scope);
            if !scope.is_empty() {
                blocks.push(PresentationBlock::KeyValue(
                    scope
                        .into_iter()
                        .map(|(label, value)| {
                            (
                                sanitize_approval_field(&label),
                                sanitize_approval_field(&value),
                            )
                        })
                        .collect(),
                ));
            }
            collect_approval_request_blocks(&document.blocks, &mut blocks);
            if blocks.is_empty() {
                blocks.push(PresentationBlock::Text(
                    "No additional prepared-request body was released.".into(),
                ));
            }
            PresentationDocument { blocks }
        }
        ApprovalSection::Protections
            if kind == InteractivePromptKind::SandboxBoundaryAcknowledgement =>
        {
            PresentationDocument::from_block(PresentationBlock::KeyValue(vec![
                (
                    "Fail closed".into(),
                    "Process execution stays blocked unless this acknowledgement is confirmed."
                        .into(),
                ),
                (
                    "Scope".into(),
                    "This acknowledgement covers only this TUI session and is retained only by the current Colossus process."
                        .into(),
                ),
                (
                    "Policy".into(),
                    "Effect policy and separate approval obligations remain active.".into(),
                ),
                (
                    "Isolation".into(),
                    "Acknowledgement does not add filesystem or network isolation.".into(),
                ),
                (
                    "Audit".into(),
                    "The selected boundary mode and acknowledgement remain auditable.".into(),
                ),
            ]))
        }
        ApprovalSection::Protections => {
            PresentationDocument::from_block(PresentationBlock::KeyValue(vec![
                (
                    "Exact scope".into(),
                    "The approval proof is bound to this prepared request.".into(),
                ),
                (
                    "One use".into(),
                    "Replay against another request is rejected.".into(),
                ),
                (
                    "Policy re-check".into(),
                    "Approval satisfies an obligation; it cannot reverse a denial.".into(),
                ),
                (
                    "Containment".into(),
                    "Permit, sandbox, output quarantine, release policy, and audit remain active."
                        .into(),
                ),
            ]))
        }
    }
}

fn approval_summary_blocks(blocks: &[PresentationBlock]) -> Vec<PresentationBlock> {
    let mut summary = Vec::new();
    for block in blocks {
        match block {
            PresentationBlock::Code { .. }
            | PresentationBlock::Verbatim(_)
            | PresentationBlock::Diff(_) => {}
            PresentationBlock::Card { body, .. } => {
                summary.extend(approval_summary_blocks(body));
            }
            block => summary.push(block.clone()),
        }
    }
    summary
}

fn collect_approval_request_blocks(
    blocks: &[PresentationBlock],
    request: &mut Vec<PresentationBlock>,
) {
    for block in blocks {
        match block {
            PresentationBlock::Code { .. }
            | PresentationBlock::Verbatim(_)
            | PresentationBlock::Diff(_) => {
                request.push(block.clone());
            }
            PresentationBlock::Card { body, .. } => {
                collect_approval_request_blocks(body, request);
            }
            _ => {}
        }
    }
}

pub(super) fn approval_section_line(
    selected: ApprovalSection,
    palette: &TerminalPalette,
    width: u16,
) -> Line<'static> {
    let mut spans = Vec::new();
    for (index, (section, shortcut)) in [
        (ApprovalSection::Summary, "S"),
        (ApprovalSection::Request, "R"),
        (ApprovalSection::Protections, "P"),
    ]
    .into_iter()
    .enumerate()
    {
        if index > 0 {
            spans.push(Span::raw(if width < 56 { " " } else { "  " }));
        }
        let style = if section == selected {
            filled_approval_control_style(palette.warning_style(), true)
        } else {
            filled_approval_control_style(palette.meta_style(), false)
        };
        let label = if width < 56 {
            match section {
                ApprovalSection::Summary => "Summary",
                ApprovalSection::Request => "Request",
                ApprovalSection::Protections => "Protect",
            }
        } else {
            section.label()
        };
        let content = if width < 56 {
            format!("[{shortcut}] {label}")
        } else {
            format!(" [{shortcut}] {label} ")
        };
        spans.push(Span::styled(
            truncate_width(&content, usize::from(width)),
            style,
        ));
    }
    Line::from(spans)
}

fn approval_choice_line(
    request: &InteractivePrompt,
    selected: Option<usize>,
    palette: &TerminalPalette,
    width: u16,
) -> Line<'static> {
    let mut spans = Vec::new();
    if width >= 72 {
        spans.push(Span::styled(
            "Decision  ",
            ratatui_style(palette.meta_style()).add_modifier(Modifier::BOLD),
        ));
    }
    for (index, choice) in request.choices.iter().enumerate() {
        if index > 0 {
            spans.push(Span::raw("  "));
        }
        let shortcut = match (request.kind, index, choice.as_str()) {
            (InteractivePromptKind::SandboxBoundaryAcknowledgement, 0, _) => "A",
            (InteractivePromptKind::SandboxBoundaryAcknowledgement, 1, _) => "D",
            (_, _, "Allow once") => "A",
            (_, _, "Deny") => "D",
            _ => " ",
        };
        let style = if selected == Some(index) {
            filled_approval_control_style(palette.warning_style(), true)
        } else {
            filled_approval_control_style(palette.meta_style(), false)
        };
        let content = if width < 56 {
            format!("[{shortcut}] {choice}")
        } else {
            format!(" [{shortcut}] {choice} ")
        };
        spans.push(Span::styled(
            truncate_width(&content, usize::from(width)),
            style,
        ));
    }
    if selected.is_none() {
        let prompt = if width >= 72 {
            "  No decision selected"
        } else {
            " · Select one"
        };
        spans.push(Span::styled(
            prompt,
            ratatui_style(palette.warning_style()).add_modifier(Modifier::BOLD),
        ));
    }
    Line::from(spans)
}

pub(super) fn filled_approval_control_style(base: ThemeTextStyle, selected: bool) -> Style {
    let mut style = ratatui_style(base);
    let Some(accent) = base.foreground else {
        style = style.add_modifier(Modifier::REVERSED);
        if !selected {
            style = style.add_modifier(Modifier::DIM);
        }
        return style;
    };

    let accent_color = Color::Rgb(accent.red, accent.green, accent.blue);
    if selected {
        style
            .fg(contrasting_terminal_color(accent))
            .bg(accent_color)
            .add_modifier(Modifier::BOLD)
    } else {
        style.fg(accent_color).bg(Color::Rgb(
            subdued_approval_channel(accent.red),
            subdued_approval_channel(accent.green),
            subdued_approval_channel(accent.blue),
        ))
    }
}

const fn subdued_approval_channel(value: u8) -> u8 {
    (value / 10) * 3 + ((value % 10) * 3) / 10
}

fn contrasting_terminal_color(background: colossus_contracts::ThemeColor) -> Color {
    let luminance = u32::from(background.red) * 299
        + u32::from(background.green) * 587
        + u32::from(background.blue) * 114;
    if luminance >= 150_000 {
        Color::Black
    } else {
        Color::White
    }
}

pub(super) fn picker_rect(area: Rect, choices: &[String]) -> Rect {
    let width = if area.width <= 60 {
        area.width
    } else {
        area.width.saturating_sub(8).min(96)
    };
    let choice_rows = choices
        .iter()
        .map(|choice| choice.lines().count().max(1))
        .sum::<usize>();
    let desired_height = u16::try_from(choice_rows.min(14).saturating_add(3))
        .unwrap_or(u16::MAX)
        .min(area.height);
    Rect::new(
        area.x.saturating_add(area.width.saturating_sub(width) / 2),
        area.y
            .saturating_add(area.height.saturating_sub(desired_height) / 2),
        width,
        desired_height,
    )
}

pub(super) fn prompt_lines(
    request: &InteractivePrompt,
    input: &str,
    selected: Option<usize>,
    preferences: &TerminalPreferences,
    width: usize,
    height: usize,
) -> Vec<Line<'static>> {
    let palette = TerminalPalette::for_preferences(preferences);
    let document = StyledDocumentRenderer::new(preferences.clone(), width)
        .render(&request.document)
        .into_iter()
        .map(|line| {
            Line::from(
                line.spans
                    .into_iter()
                    .map(|span| Span::styled(span.content, ratatui_style(span.style)))
                    .collect::<Vec<_>>(),
            )
        })
        .collect::<Vec<_>>();
    let choice_rows = request
        .choices
        .iter()
        .map(|choice| choice.lines().count().max(1))
        .sum::<usize>();
    let footer_rows = usize::from(height > 0);
    let minimum_document_rows = if document.is_empty() {
        0
    } else {
        document.len().min(3)
    };
    let choice_budget = choice_rows.min(
        height
            .saturating_sub(footer_rows)
            .saturating_sub(minimum_document_rows),
    );
    let document_budget = height
        .saturating_sub(footer_rows)
        .saturating_sub(choice_budget);
    let mut lines = document
        .into_iter()
        .take(document_budget)
        .collect::<Vec<_>>();

    if choice_budget > 0 {
        let focus = selected
            .unwrap_or(0)
            .min(request.choices.len().saturating_sub(1));
        let (start, end) = visible_choice_range(&request.choices, focus, choice_budget);
        let mut remaining = choice_budget;
        for (index, choice) in request
            .choices
            .iter()
            .enumerate()
            .skip(start)
            .take(end.saturating_sub(start))
        {
            let is_selected = selected == Some(index);
            let marker = if is_selected { "› " } else { "  " };
            let prefix = format!("{marker}{}. ", index + 1);
            let continuation = " ".repeat(prefix.chars().count());
            for (line_index, content) in choice.lines().enumerate() {
                if remaining == 0 {
                    break;
                }
                let prefix = if line_index == 0 {
                    prefix.as_str()
                } else {
                    continuation.as_str()
                };
                let available = width.saturating_sub(UnicodeWidthStr::width(prefix));
                let base_style = if line_index == 0 {
                    palette.assistant_style()
                } else {
                    palette.meta_style()
                };
                let style = if is_selected {
                    ratatui_style(base_style)
                        .add_modifier(Modifier::BOLD)
                        .add_modifier(Modifier::REVERSED)
                } else {
                    ratatui_style(base_style)
                };
                lines.push(Line::from(Span::styled(
                    format!("{prefix}{}", truncate_width(content, available)),
                    style,
                )));
                remaining -= 1;
            }
        }
    }

    if footer_rows > 0 {
        let hint = if !input.is_empty() {
            format!("Choice: {input} · Enter submit · Esc cancel")
        } else if selected.is_some() && !request.choices.is_empty() {
            "↑/↓ move · Enter select · Esc cancel".into()
        } else if !request.choices.is_empty() {
            "↑/↓ move · type a number · Esc cancel".into()
        } else if request.allow_free_form {
            "Type an answer · Enter submit · Esc cancel".into()
        } else {
            "Enter submit · Esc cancel".into()
        };
        lines.push(Line::from(Span::styled(
            truncate_width(&hint, width),
            ratatui_style(palette.warning_style()),
        )));
    }
    lines
}

pub(super) fn visible_choice_range(
    choices: &[String],
    selected: usize,
    row_budget: usize,
) -> (usize, usize) {
    if choices.is_empty() || row_budget == 0 {
        return (0, 0);
    }
    let selected = selected.min(choices.len() - 1);
    let row_count = |choice: &String| choice.lines().count().max(1);
    let mut start = 0;
    let mut used = choices[..=selected].iter().map(row_count).sum::<usize>();
    while start < selected && used > row_budget {
        used = used.saturating_sub(row_count(&choices[start]));
        start += 1;
    }
    let mut end = selected + 1;
    while end < choices.len() {
        let next = row_count(&choices[end]);
        if used.saturating_add(next) > row_budget {
            break;
        }
        used += next;
        end += 1;
    }
    while start > 0 {
        let previous = row_count(&choices[start - 1]);
        if used.saturating_add(previous) > row_budget {
            break;
        }
        start -= 1;
        used += previous;
    }
    (start, end)
}
