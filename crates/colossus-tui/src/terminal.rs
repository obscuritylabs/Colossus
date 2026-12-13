use super::*;
use crate::companion::CompanionView;
use crate::selection::CopyFeedback;

fn render_terminal_frame(
    frame: &mut Frame<'_>,
    state: &mut TuiState,
    transcript_start: usize,
    mode: ScreenMode,
    monochrome: bool,
    companion: Option<CompanionView<'_>>,
    screen_height: u16,
) {
    render_with_companion(
        frame,
        state,
        transcript_start,
        mode,
        companion,
        screen_height,
    );
    if monochrome {
        // Crossterm's disabled-color SetColors emits an empty SGR sequence,
        // which also resets reverse/bold attributes. Avoid color commands so
        // text selection remains visible while honoring NO_COLOR.
        for cell in &mut frame.buffer_mut().content {
            cell.fg = Color::Reset;
            cell.bg = Color::Reset;
        }
    }
}

pub(super) struct OwnedTerminal {
    terminal: Terminal<CrosstermBackend<Stdout>>,
    mode: ScreenMode,
    inline_area: Option<Rect>,
    inline_screen_size: Option<Size>,
    inline_transient_screen_size: Option<Size>,
    committed_entries: usize,
    committed_epoch: u64,
    has_native_history: bool,
    finished: bool,
    selection_frame_frozen: bool,
    monochrome: bool,
    allow_native_clipboard: bool,
    _guard: TerminalGuard,
}

impl OwnedTerminal {
    pub(super) fn new(mode: ScreenMode, allow_native_clipboard: bool) -> Result<Self, io::Error> {
        let guard = TerminalGuard::enter(mode)?;
        let mut backend = CrosstermBackend::new(io::stdout());
        let (terminal, inline_area, inline_screen_size) = match mode {
            ScreenMode::Alternate => (Terminal::new(backend)?, None, None),
            ScreenMode::Inline => {
                prepare_inline_startup(&mut backend)?;
                let (area, screen_size) =
                    initial_inline_area(&mut backend, MINIMUM_INLINE_VIEWPORT_HEIGHT)?;
                let terminal = Terminal::with_options(
                    backend,
                    TerminalOptions {
                        viewport: Viewport::Fixed(area),
                    },
                )?;
                (terminal, Some(area), Some(screen_size))
            }
        };
        Ok(Self {
            terminal,
            mode,
            inline_area,
            inline_screen_size,
            inline_transient_screen_size: None,
            committed_entries: 0,
            committed_epoch: u64::MAX,
            has_native_history: false,
            finished: false,
            selection_frame_frozen: false,
            monochrome: std::env::var_os("NO_COLOR").is_some_and(|value| !value.is_empty()),
            allow_native_clipboard,
            _guard: guard,
        })
    }

    pub(super) fn draw(
        &mut self,
        state: &mut TuiState,
        companion: Option<CompanionView<'_>>,
    ) -> Result<(), io::Error> {
        if let Some(text) = state.text_selection.take_copy() {
            let allow_native = self.allow_native_clipboard;
            state.text_selection.copy_feedback =
                copy_selected_text(self.terminal.backend_mut(), &text, |text| {
                    try_copy_native(allow_native, text)
                });
        }
        if state.selecting_text && self.selection_frame_frozen {
            return Ok(());
        }
        self.draw_current_frame(state, companion)?;
        self._guard.select_text(state.selecting_text)?;
        self.selection_frame_frozen = state.selecting_text;
        Ok(())
    }

    fn draw_current_frame(
        &mut self,
        state: &mut TuiState,
        companion: Option<CompanionView<'_>>,
    ) -> Result<(), io::Error> {
        if self.mode == ScreenMode::Alternate || state.text_selection.active() {
            // Keep the captured viewport and native history fixed while still
            // redrawing selection highlights and servicing clipboard requests.
            self.terminal.draw(|frame| {
                render_terminal_frame(
                    frame,
                    state,
                    0,
                    self.mode,
                    self.monochrome,
                    companion,
                    frame.area().height,
                )
            })?;
            return Ok(());
        }

        self.synchronize_native_history_progress(state);
        if state.transient_inline_screen_active() {
            self.draw_inline_transient(state)?;
            return Ok(());
        }
        self.leave_inline_transient_screen()?;
        let transcript_start = if state.has_more || state.loading_older.is_some() {
            self.committed_entries
        } else {
            committable_transcript_end(&state.transcript, self.committed_entries)
        };
        let screen_size = self.terminal.backend().size()?;
        state.transcript_width = usize::from(screen_size.width).max(20);
        let viewport_height = desired_inline_viewport_height(
            state,
            screen_size.width,
            screen_size.height,
            transcript_start,
        );
        let committing_after_live_shrink = transcript_start > self.committed_entries
            && self
                .inline_area
                .is_some_and(|area| viewport_height < area.height);
        self.resize_inline_viewport(screen_size, viewport_height, committing_after_live_shrink)?;
        self.commit_native_history(state, transcript_start)?;
        self.terminal.draw(|frame| {
            render_terminal_frame(
                frame,
                state,
                transcript_start,
                ScreenMode::Inline,
                self.monochrome,
                None,
                screen_size.height,
            )
        })?;
        Ok(())
    }

    /// Remove transient interface rows while preserving committed native scrollback.
    pub(super) fn finish(&mut self) -> Result<(), io::Error> {
        if self.finished {
            return Ok(());
        }
        if self.mode == ScreenMode::Inline {
            self.leave_inline_transient_screen()?;
            let screen_size = self.terminal.backend().size()?;
            if screen_size.height > 0 {
                let area = self.inline_area.expect("inline viewport area");
                let top = area.top().min(screen_size.height - 1);
                self.terminal
                    .backend_mut()
                    .set_cursor_position(Position::new(0, top))?;
                self.terminal
                    .backend_mut()
                    .clear_region(ClearType::AfterCursor)?;
                Backend::flush(self.terminal.backend_mut())?;
            }
        }
        self.finished = true;
        Ok(())
    }

    fn draw_inline_transient(&mut self, state: &mut TuiState) -> Result<(), io::Error> {
        if !self._guard.transient_alternate_screen {
            Backend::flush(self.terminal.backend_mut())?;
            self._guard.enter_transient_alternate_screen()?;
            self.inline_transient_screen_size = None;
        }
        let screen_size = self.terminal.backend().size()?;
        if self.inline_transient_screen_size != Some(screen_size) {
            self.terminal
                .resize(Rect::new(0, 0, screen_size.width, screen_size.height))?;
            self.inline_transient_screen_size = Some(screen_size);
        }
        state.transcript_width = usize::from(screen_size.width).max(20);
        self.terminal.draw(|frame| {
            render_terminal_frame(
                frame,
                state,
                0,
                ScreenMode::Alternate,
                self.monochrome,
                None,
                screen_size.height,
            )
        })?;
        Ok(())
    }

    fn leave_inline_transient_screen(&mut self) -> Result<(), io::Error> {
        if !self._guard.transient_alternate_screen {
            return Ok(());
        }
        Backend::flush(self.terminal.backend_mut())?;
        self._guard.leave_transient_alternate_screen()?;
        self.inline_transient_screen_size = None;

        // Leaving the alternate screen restores the main screen byte-for-byte.
        // Re-establish only the app-owned bottom viewport; the next normal draw
        // may then resize it for live transcript or activity without touching
        // terminal rows temporarily covered by completion, approval, or a
        // full-screen browser.
        let screen_size = self.terminal.backend().size()?;
        let current = self.inline_area.expect("inline viewport area");
        let previous_screen = self.inline_screen_size.expect("inline terminal size");
        let (restored, _) = next_inline_area(current, previous_screen, screen_size, current.height);
        self.terminal.resize(restored)?;
        self.inline_area = Some(restored);
        self.inline_screen_size = Some(screen_size);
        Ok(())
    }

    fn synchronize_native_history_progress(&mut self, state: &TuiState) {
        if self.committed_epoch != state.transcript_epoch
            || self.committed_entries > state.transcript.len()
        {
            self.committed_entries = 0;
            self.committed_epoch = state.transcript_epoch;
            self.has_native_history = false;
        }
    }

    fn resize_inline_viewport(
        &mut self,
        screen_size: Size,
        height: u16,
        preserve_top_for_commit: bool,
    ) -> Result<(), io::Error> {
        let current = self.inline_area.expect("inline viewport area");
        let previous_screen = self.inline_screen_size.expect("inline terminal size");
        let (mut next, mut scroll_up) =
            next_inline_area(current, previous_screen, screen_size, height);
        if preserve_top_for_commit && height < current.height {
            next.y = current
                .y
                .min(screen_size.height.saturating_sub(next.height));
            scroll_up = current.y.saturating_sub(next.y);
        }
        if next == current && screen_size == previous_screen {
            return Ok(());
        }

        clear_backend_rows(self.terminal.backend_mut(), current, screen_size.height)?;
        if scroll_up > 0 {
            scroll_screen_up(self.terminal.backend_mut(), screen_size.height, scroll_up)?;
        }
        self.terminal.resize(next)?;
        self.inline_area = Some(next);
        self.inline_screen_size = Some(screen_size);
        Ok(())
    }

    fn commit_native_history(&mut self, state: &mut TuiState, end: usize) -> Result<(), io::Error> {
        if end == self.committed_entries {
            return Ok(());
        }

        let screen_size = self.inline_screen_size.expect("inline terminal size");
        let width = usize::from(screen_size.width).max(20);
        state.transcript_width = width;
        let mut lines = transcript_lines_range(
            state,
            width,
            self.committed_entries,
            end,
            self.has_native_history,
        );
        while lines
            .last()
            .is_some_and(|line| line.to_string().trim().is_empty())
        {
            lines.pop();
        }
        let mut area = self.inline_area.expect("inline viewport area");
        for chunk in lines.chunks(HISTORY_INSERT_CHUNK_LINES) {
            let rendered = chunk.to_vec();
            let height = u16::try_from(rendered.len()).unwrap_or(u16::MAX);
            let mut buffer = Buffer::empty(Rect::new(0, 0, screen_size.width, height));
            let buffer_area = buffer.area;
            Paragraph::new(rendered).render(buffer_area, &mut buffer);
            insert_history_buffer(self.terminal.backend_mut(), &buffer, &mut area, screen_size)?;
        }
        self.terminal.resize(area)?;
        self.inline_area = Some(area);
        self.committed_entries = end;
        self.has_native_history |= !lines.is_empty();
        Ok(())
    }
}

impl Drop for OwnedTerminal {
    fn drop(&mut self) {
        let _ = self.finish();
    }
}

pub(super) fn copy_selected_text(
    terminal: &mut impl io::Write,
    text: &str,
    try_native: impl FnOnce(&str) -> io::Result<bool>,
) -> CopyFeedback {
    use base64::Engine as _;

    if text.is_empty() {
        return CopyFeedback::Failed;
    }
    match try_native(text) {
        Ok(true) => CopyFeedback::Copied,
        Ok(false) => {
            let encoded = base64::engine::general_purpose::STANDARD.encode(text);
            match write!(terminal, "\x1b]52;c;{encoded}\x07").and_then(|()| terminal.flush()) {
                Ok(()) => CopyFeedback::Requested,
                Err(_) => CopyFeedback::Failed,
            }
        }
        Err(_) => CopyFeedback::Failed,
    }
}

#[cfg(windows)]
fn try_copy_native(allowed: bool, text: &str) -> io::Result<bool> {
    if !allowed
        || ["SSH_CONNECTION", "SSH_CLIENT", "SSH_TTY"]
            .iter()
            .any(|name| std::env::var_os(name).is_some_and(|value| !value.is_empty()))
    {
        return Ok(false);
    }
    colossus_windows_native::try_copy_local_text(text).map_err(io::Error::other)
}

#[cfg(not(windows))]
fn try_copy_native(_: bool, _: &str) -> io::Result<bool> {
    Ok(false)
}

pub(super) fn prepare_inline_startup<B: Backend>(backend: &mut B) -> Result<(), B::Error> {
    let screen_size = backend.size()?;
    // Move the existing viewport into native history before clearing it so a new
    // inline session starts clean without purging recoverable shell scrollback.
    scroll_screen_up(backend, screen_size.height, screen_size.height)?;
    backend.clear_region(ClearType::All)?;
    backend.set_cursor_position(Position::ORIGIN)?;
    backend.flush()
}

fn initial_inline_area<B: Backend<Error = io::Error>>(
    backend: &mut B,
    requested_height: u16,
) -> Result<(Rect, Size), io::Error> {
    let screen_size = backend.size()?;
    let cursor = backend.get_cursor_position()?;
    let height = requested_height.min(screen_size.height);
    let lines_after_cursor = height.saturating_sub(1);
    backend.append_lines(lines_after_cursor)?;
    let available_lines = screen_size
        .height
        .saturating_sub(cursor.y)
        .saturating_sub(1);
    let rows_scrolled = lines_after_cursor.saturating_sub(available_lines);
    let y = cursor.y.saturating_sub(rows_scrolled);
    Ok((Rect::new(0, y, screen_size.width, height), screen_size))
}

pub(super) fn next_inline_area(
    current: Rect,
    previous_screen: Size,
    screen: Size,
    requested_height: u16,
) -> (Rect, u16) {
    let height = requested_height.min(screen.height);
    let was_bottom_anchored = current.bottom() >= previous_screen.height;
    let maximum_y = screen.height.saturating_sub(height);
    let y = if was_bottom_anchored {
        maximum_y
    } else {
        current.y.min(maximum_y)
    };
    (
        Rect::new(0, y, screen.width, height),
        current.y.saturating_sub(y),
    )
}

pub(super) fn clear_backend_rows<B: Backend>(
    backend: &mut B,
    area: Rect,
    screen_height: u16,
) -> Result<(), B::Error> {
    for y in area.top()..area.bottom().min(screen_height) {
        backend.set_cursor_position(Position::new(0, y))?;
        backend.clear_region(ClearType::CurrentLine)?;
    }
    Ok(())
}

pub(super) fn insert_history_buffer<B: Backend>(
    backend: &mut B,
    buffer: &Buffer,
    viewport: &mut Rect,
    screen_size: Size,
) -> Result<(), B::Error> {
    let mut first_row = 0_i32;
    let mut drawn_height = i32::from(viewport.top());
    let mut remaining = i32::from(buffer.area.height);
    let viewport_height = i32::from(viewport.height);
    let screen_height = i32::from(screen_size.height);

    while remaining + viewport_height > screen_height {
        let rows = remaining.min(screen_height);
        let scroll_up = 0.max(drawn_height + rows - screen_height);
        scroll_screen_up(
            backend,
            screen_size.height,
            u16::try_from(scroll_up).unwrap_or(u16::MAX),
        )?;
        draw_buffer_rows(
            backend,
            buffer,
            u16::try_from(first_row).unwrap_or(u16::MAX),
            u16::try_from(rows).unwrap_or(u16::MAX),
            u16::try_from(drawn_height - scroll_up).unwrap_or_default(),
        )?;
        first_row += rows;
        drawn_height += rows - scroll_up;
        remaining -= rows;
    }

    let scroll_up = 0.max(drawn_height + remaining + viewport_height - screen_height);
    scroll_screen_up(
        backend,
        screen_size.height,
        u16::try_from(scroll_up).unwrap_or(u16::MAX),
    )?;
    draw_buffer_rows(
        backend,
        buffer,
        u16::try_from(first_row).unwrap_or(u16::MAX),
        u16::try_from(remaining).unwrap_or(u16::MAX),
        u16::try_from(drawn_height - scroll_up).unwrap_or_default(),
    )?;
    viewport.y = u16::try_from(drawn_height + remaining - scroll_up).unwrap_or_default();
    Ok(())
}

pub(super) fn scroll_screen_up<B: Backend>(
    backend: &mut B,
    screen_height: u16,
    rows: u16,
) -> Result<(), B::Error> {
    if rows == 0 {
        return Ok(());
    }
    backend.set_cursor_position(Position::new(0, screen_height.saturating_sub(1)))?;
    backend.append_lines(rows)
}

fn draw_buffer_rows<B: Backend>(
    backend: &mut B,
    buffer: &Buffer,
    first_row: u16,
    row_count: u16,
    destination_y: u16,
) -> Result<(), B::Error> {
    if row_count == 0 {
        return Ok(());
    }
    let width = usize::from(buffer.area.width);
    let start = usize::from(first_row) * width;
    let end = start + usize::from(row_count) * width;
    let cells = &buffer.content()[start..end];
    backend.draw(
        cells
            .iter()
            .enumerate()
            .map(|(index, cell): (usize, &Cell)| {
                (
                    u16::try_from(index % width).unwrap_or(u16::MAX),
                    destination_y + u16::try_from(index / width).unwrap_or(u16::MAX),
                    cell,
                )
            }),
    )?;
    backend.flush()
}

pub(super) fn committable_transcript_end(
    transcript: &[TranscriptEntry],
    committed_entries: usize,
) -> usize {
    let committed_entries = committed_entries.min(transcript.len());
    transcript[committed_entries..]
        .iter()
        .position(|entry| entry.temporary)
        .map_or(transcript.len(), |offset| committed_entries + offset)
}

struct TerminalGuard {
    mode: ScreenMode,
    transient_alternate_screen: bool,
    mouse_capture: bool,
}

impl TerminalGuard {
    fn enter(mode: ScreenMode) -> Result<Self, io::Error> {
        enable_raw_mode()?;
        let mut stdout = io::stdout();
        if let Err(error) = execute!(stdout, Hide, EnableBracketedPaste) {
            let _ = disable_raw_mode();
            return Err(error);
        }
        if mode == ScreenMode::Alternate
            && let Err(error) = execute!(stdout, EnterAlternateScreen, EnableMouseCapture)
        {
            let _ = execute!(
                stdout,
                DisableMouseCapture,
                LeaveAlternateScreen,
                Show,
                DisableBracketedPaste
            );
            let _ = disable_raw_mode();
            return Err(error);
        }
        // Kitty keyboard flag stacks are screen-local. Enable the mode on the
        // active screen so Shift+Enter can be distinguished from Enter.
        #[cfg(unix)]
        if let Err(error) = execute!(
            stdout,
            PushKeyboardEnhancementFlags(KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES)
        ) {
            if mode == ScreenMode::Alternate {
                let _ = execute!(stdout, DisableMouseCapture, LeaveAlternateScreen);
            }
            let _ = execute!(stdout, Show, DisableBracketedPaste);
            let _ = disable_raw_mode();
            return Err(error);
        }
        Ok(Self {
            mode,
            transient_alternate_screen: false,
            mouse_capture: mode == ScreenMode::Alternate,
        })
    }

    fn select_text(&mut self, selecting: bool) -> Result<(), io::Error> {
        let capture =
            !selecting && (self.mode == ScreenMode::Alternate || self.transient_alternate_screen);
        if self.mouse_capture != capture {
            if capture {
                execute!(io::stdout(), EnableMouseCapture)?;
            } else {
                execute!(io::stdout(), DisableMouseCapture)?;
            }
            self.mouse_capture = capture;
        }
        Ok(())
    }

    fn enter_transient_alternate_screen(&mut self) -> Result<(), io::Error> {
        debug_assert_eq!(self.mode, ScreenMode::Inline);
        if self.transient_alternate_screen {
            return Ok(());
        }
        let mut stdout = io::stdout();
        if let Err(error) = execute!(stdout, EnterAlternateScreen, EnableMouseCapture) {
            let _ = execute!(stdout, DisableMouseCapture, LeaveAlternateScreen);
            return Err(error);
        }
        #[cfg(unix)]
        if let Err(error) = execute!(
            stdout,
            PushKeyboardEnhancementFlags(KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES)
        ) {
            let _ = execute!(stdout, DisableMouseCapture, LeaveAlternateScreen);
            return Err(error);
        }
        self.transient_alternate_screen = true;
        self.mouse_capture = true;
        Ok(())
    }

    fn leave_transient_alternate_screen(&mut self) -> Result<(), io::Error> {
        if !self.transient_alternate_screen {
            return Ok(());
        }
        let mut stdout = io::stdout();
        #[cfg(unix)]
        execute!(stdout, PopKeyboardEnhancementFlags)?;
        execute!(stdout, DisableMouseCapture, LeaveAlternateScreen)?;
        self.transient_alternate_screen = false;
        self.mouse_capture = false;
        Ok(())
    }

    fn restore(&mut self) {
        let mut stdout = io::stdout();
        if self.mode == ScreenMode::Alternate || self.transient_alternate_screen {
            #[cfg(unix)]
            let _ = execute!(stdout, PopKeyboardEnhancementFlags);
            let _ = execute!(stdout, DisableMouseCapture, LeaveAlternateScreen);
        }
        self.transient_alternate_screen = false;
        #[cfg(unix)]
        if self.mode == ScreenMode::Inline {
            let _ = execute!(stdout, PopKeyboardEnhancementFlags);
        }
        let _ = execute!(stdout, Show, DisableBracketedPaste);
        let _ = stdout.flush();
        let _ = disable_raw_mode();
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        self.restore();
    }
}
