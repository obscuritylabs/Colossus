//! Operator review of a recovered conversation before it enters a provider turn.

use super::*;
use colossus_contracts::{ReplaySetupChange, SessionRecoveryLink, ToolInterface};
use state::{OperationKind, Overlay, TuiState};
use workspace_view::WorkspaceAction;

enum RecoveryReason {
    Effects(SessionRecoveryLink),
    Setup(ReplaySetupChange),
}

pub(super) struct RecoveryReview {
    reason: RecoveryReason,
    pub(super) send: Option<(Box<InteractiveRunRequest>, RunControl)>,
    restore_tools: bool,
}

impl RecoveryReview {
    pub(super) fn open(
        state: &mut TuiState,
        link: SessionRecoveryLink,
        send: Option<(Box<InteractiveRunRequest>, RunControl)>,
    ) {
        state.overlay = Some(Overlay::RecoveryReview(Box::new(Self {
            reason: RecoveryReason::Effects(link),
            send,
            restore_tools: false,
        })));
    }

    pub(super) fn open_setup(
        state: &mut TuiState,
        change: ReplaySetupChange,
        send: (Box<InteractiveRunRequest>, RunControl),
    ) {
        state.overlay = Some(Overlay::RecoveryReview(Box::new(Self {
            reason: RecoveryReason::Setup(change),
            send: Some(send),
            restore_tools: false,
        })));
    }
}

pub(super) fn key(
    state: &mut TuiState,
    key: KeyEvent,
    host: Arc<dyn InteractiveHost>,
    events: mpsc::Sender<HostEvent>,
) {
    let Some(Overlay::RecoveryReview(review)) = state.overlay.as_mut() else {
        return;
    };
    let RecoveryReason::Effects(link) = &review.reason else {
        if matches!(key.code, KeyCode::Enter | KeyCode::Esc) {
            state.cancel_overlay();
        }
        return;
    };
    match key.code {
        KeyCode::Up | KeyCode::Down | KeyCode::Tab => review.restore_tools = !review.restore_tools,
        KeyCode::Home => review.restore_tools = false,
        KeyCode::End => review.restore_tools = true,
        KeyCode::Char('o' | 'O') => {
            state.workspace_action = Some(WorkspaceAction::Switch(link.source_session_id.clone()));
        }
        KeyCode::Esc => {
            state.cancel_overlay();
        }
        KeyCode::Enter => {
            let Some(Overlay::RecoveryReview(review)) = state.overlay.take() else {
                unreachable!("recovery review overlay");
            };
            let RecoveryReason::Effects(link) = review.reason else {
                unreachable!("effects review")
            };
            let target = link.session_id;
            if target != state.session_id {
                dismiss_send(
                    state,
                    review.send,
                    "Recovery review belongs to another conversation.",
                );
                return;
            }
            if let Some((request, control)) = review.send {
                if request.session_id != target
                    || state.operation != Some(OperationKind::PreparingSend)
                    || state
                        .control
                        .as_ref()
                        .is_none_or(|active| !active.same_run(&control))
                {
                    return;
                }
                if control.is_cancelled() {
                    restore_unsent(state, &request, "Send cancelled before it started.".into());
                } else if review.restore_tools {
                    state.activity = Some("recording effect review".into());
                    let sticky_skills = state.sticky_skills.clone();
                    tokio::spawn(async move {
                        let result = host
                            .execute_command(
                                review_command(),
                                &target,
                                &sticky_skills,
                                None,
                                events.clone(),
                                control.clone(),
                            )
                            .await
                            .map(|_| SendPreparation::Ready);
                        let _ = events
                            .send(HostEvent::SendPrepared {
                                request,
                                control,
                                result,
                            })
                            .await;
                    });
                } else {
                    crate::app::start_prepared_run(
                        state,
                        *request,
                        host,
                        events,
                        control.with_tools_paused(),
                    );
                }
            } else if review.restore_tools {
                crate::app::start_host_command(state, review_command(), host, events);
            } else if state.queue_paused && !state.queue.is_empty() {
                state.overlay = Some(Overlay::QueuePaused);
            }
        }
        _ => {}
    }
}

fn review_command() -> RuntimeCommand {
    RuntimeCommand::Known {
        name: "session".into(),
        arguments: "recover review-effects".into(),
    }
}

pub(super) fn dismiss_send(
    state: &mut TuiState,
    send: Option<(Box<InteractiveRunRequest>, RunControl)>,
    notice: &str,
) {
    if let Some((request, control)) = send {
        if state.operation == Some(OperationKind::PreparingSend)
            && state
                .control
                .as_ref()
                .is_some_and(|active| active.same_run(&control))
        {
            let notice = restore_draft(state, &request, notice.into());
            let mut result = HostCommandResult::document(PresentationDocument::from_block(
                PresentationBlock::Text(notice),
            ));
            result.continue_queue = false;
            crate::app::handle_host_event(
                state,
                HostEvent::OperationFinished(Box::new(Ok(OperationResult::Command(result)))),
            );
        }
    } else if state.queue_paused && !state.queue.is_empty() {
        state.overlay = Some(Overlay::QueuePaused);
    }
}

pub(super) fn restore_unsent(state: &mut TuiState, request: &InteractiveRunRequest, error: String) {
    let error = restore_draft(state, request, error);
    crate::app::handle_host_event(state, HostEvent::OperationFinished(Box::new(Err(error))));
}

fn restore_draft(
    state: &mut TuiState,
    request: &InteractiveRunRequest,
    mut notice: String,
) -> String {
    let input = request
        .submitted_input
        .as_deref()
        .unwrap_or(&request.prompt);
    // The queue can send again later. Restore the interrupted submission to
    // the composer with its attachments so it stays editable.
    if !state.composer.draft.is_empty() {
        let newer = state.composer.draft.clone();
        state.remember_history(&newer);
        state.composer.clear();
        notice.push_str(" The newer draft is in input history.");
    }
    if !request.images.is_empty() {
        state.pending_images.clone_from(&request.images);
    }
    state.composer.insert(input);
    notice
}

pub(super) fn area(available: Rect) -> Rect {
    let width = available.width.min(78);
    let height = available.height.min(14);
    Rect::new(
        available.x + (available.width - width) / 2,
        available.y + (available.height - height) / 2,
        width,
        height,
    )
}

pub(super) fn lines(review: &RecoveryReview) -> Vec<Line<'static>> {
    let link = match &review.reason {
        RecoveryReason::Effects(link) => link,
        RecoveryReason::Setup(change) => return setup_lines(change),
    };
    let choice = |text: &'static str, selected| {
        if selected {
            Line::from(Span::styled(
                format!("› {text}"),
                Style::default().add_modifier(Modifier::BOLD | Modifier::REVERSED),
            ))
        } else {
            Line::from(format!("  {text}"))
        }
    };
    let paused = if review.send.is_some() {
        "Send with tools paused"
    } else {
        "Keep tools paused"
    };
    let cancel = if review.send.is_some() {
        "Esc keeps the message as a draft"
    } else {
        "Esc closes"
    };
    let mut lines = vec![
        choice(paused, !review.restore_tools),
        choice("I reviewed effects. Restore tools", review.restore_tools),
        Line::from("↑/↓ then Enter · O original · Esc"),
        Line::from("Colossus could not verify every tool outcome."),
        Line::from(cancel),
        Line::from(format!("Original: {}", link.source_session_id)),
    ];
    let evidence = &link.evidence;
    let calls = evidence
        .calls
        .iter()
        .take(3)
        .map(|call| {
            let label = call.name.as_deref().unwrap_or(&call.id);
            crate::render::sanitize_approval_field(&label.chars().take(34).collect::<String>())
        })
        .collect::<Vec<_>>();
    if !calls.is_empty() {
        let more = if evidence.calls.len() > calls.len() {
            ", …"
        } else {
            ""
        };
        lines.push(Line::from(format!(
            "Calls to check: {}{more}",
            calls.join(", ")
        )));
    }
    lines
}

fn setup_lines(change: &ReplaySetupChange) -> Vec<Line<'static>> {
    let interface = |choice| match choice {
        Some(ToolInterface::Direct) => "Direct",
        Some(ToolInterface::Hybrid) => "Hybrid",
        Some(ToolInterface::CodeOnly) => "Code-only",
        Some(ToolInterface::WorkspaceOnly) => "Workspace-only",
        None => "Unknown",
    };
    let mut lines = vec![Line::from("Enter or Esc · Back to draft")];
    if change.route_changed {
        lines.push(Line::from("Provider route or reasoning changed."));
    }
    if change.tools_changed || change.saved_interface != change.requested_interface {
        lines.push(Line::from(format!(
            "Tools: {} → {}",
            interface(change.saved_interface),
            interface(change.requested_interface)
        )));
    }
    if change.saved_interface_unavailable {
        lines.push(Line::from("Saved tool interface is unavailable."));
    } else if change.tools_changed {
        lines.push(Line::from("Saved tool schemas could not be verified."));
    }
    lines.push(Line::from(
        "Restore the saved setup or start a new conversation.",
    ));
    lines
}
