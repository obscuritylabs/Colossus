use super::*;

pub(super) const HEADER_HEIGHT: u16 = 2;

pub(super) fn render_header(frame: &mut Frame<'_>, state: &mut TuiState, area: Rect) {
    use crate::workspace_view::WorkspaceAction;

    if area.height < HEADER_HEIGHT || area.width < 4 {
        return;
    }
    let palette = TerminalPalette::for_preferences(&state.preferences);
    let band = chrome_band_style(&palette);
    let meta = chrome_text_style(palette.meta_style(), crate::footer::CHROME_BACKGROUND);
    let accent = chrome_text_style(palette.user_style(), crate::footer::CHROME_BACKGROUND)
        .add_modifier(Modifier::BOLD);
    frame.render_widget(
        Block::default()
            .borders(Borders::BOTTOM)
            .border_style(ratatui_style(palette.meta_style()).add_modifier(Modifier::DIM)),
        area,
    );
    frame.render_widget(
        Block::default().style(band),
        Rect::new(area.x, area.y, area.width, 1),
    );
    let mut row = Rect::new(area.x + 1, area.y, area.width - 2, 1);
    let session: String = sanitize_approval_field(&state.session_id)
        .chars()
        .take(8)
        .collect();
    let detail = if area.width >= 76 {
        format!("session {session}  ·  v{}", env!("CARGO_PKG_VERSION"))
    } else {
        format!("{session} · v{}", env!("CARGO_PKG_VERSION"))
    };
    let detail_width = u16::try_from(UnicodeWidthStr::width(detail.as_str())).unwrap_or(row.width);
    let waiting = state.background_decisions;
    // Reserve the same space when a background decision arrives. Moving
    // adjacent controls under the pointer would change the next click.
    let sessions = if state.workspace_sessions.len() > 1 && area.width >= 76 {
        if waiting > 0 {
            format!("F2 Sessions ({waiting} waiting)")
        } else {
            format!("F2 Sessions ({} open)   ", state.workspace_sessions.len())
        }
    } else if area.width >= 52 {
        "F2 Sessions".into()
    } else {
        "F2".into()
    };
    let session_style = if waiting > 0 {
        chrome_chip_style(palette.warning_style())
    } else {
        accent
    };
    let toggle = if state.sidebar_hidden {
        "F1 Show panel"
    } else {
        "F1 Hide panel"
    };
    let show_toggle = state.available_sidebar_width(area.width) > 0 && state.overlay.is_none();
    for (label, action, style) in [
        (sessions.as_str(), WorkspaceAction::Center, session_style),
        (toggle, WorkspaceAction::ToggleSidebar, accent),
    ] {
        if action == WorkspaceAction::ToggleSidebar && !show_toggle {
            continue;
        }
        let width = u16::try_from(UnicodeWidthStr::width(label)).unwrap_or(row.width);
        if row.width < detail_width + width + 16 {
            break;
        }
        let hit = Rect::new(row.right() - width, row.y, width, 1);
        frame.render_widget(Paragraph::new(label).style(style), hit);
        state.workspace_hits.push((hit, action));
        row.width -= width + 3;
    }
    let detail_width = detail_width.min(row.width);
    frame.render_widget(
        Paragraph::new(detail).style(meta),
        Rect::new(row.right() - detail_width, row.y, detail_width, 1),
    );
    let room = usize::from(row.width.saturating_sub(detail_width + 3));
    let title = state
        .workspace_sessions
        .iter()
        .find(|entry| entry.id == state.session_id && !state.welcome_visible)
        .map(|entry| sanitize_approval_field(&entry.title))
        .filter(|title| !title.trim().is_empty() && *title != format!("Session {session}"));
    let path = workspace_display(&state.workspace);
    let path = workspace_tail(
        &path,
        if title.is_some() && room >= 38 {
            room / 2
        } else {
            room
        },
    );
    let spare = room.saturating_sub(UnicodeWidthStr::width(path.as_str()) + 3);
    let mut spans = vec![Span::styled(path, band.add_modifier(Modifier::BOLD))];
    if let Some(title) = title
        && spare >= 12
    {
        spans.push(Span::styled(" / ", meta));
        spans.push(Span::styled(
            truncate_width_with_ellipsis(&title, spare),
            accent,
        ));
    }
    frame.render_widget(Paragraph::new(Line::from(spans)), row);
}

/// Preserve the project name when a long checkout path competes with navigation.
pub(super) fn workspace_tail(path: &str, width: usize) -> String {
    if UnicodeWidthStr::width(path) <= width {
        return path.to_owned();
    }
    if width == 0 {
        return String::new();
    }
    let mut remaining = width - 1;
    let mut start = path.len();
    for (index, grapheme) in path.grapheme_indices(true).rev() {
        let Some(next) = remaining.checked_sub(UnicodeWidthStr::width(grapheme)) else {
            break;
        };
        remaining = next;
        start = index;
    }
    format!("…{}", &path[start..])
}
