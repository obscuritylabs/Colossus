//! Route a prepared prompt before its user message or run enters a session channel.

use super::*;
use crate::recovery_review::{RecoveryReview, restore_unsent};

impl Workspace {
    pub(super) fn receive_send_preparation(
        &mut self,
        source_id: &str,
        mut request: InteractiveRunRequest,
        control: RunControl,
        result: Result<crate::SendPreparation, String>,
        host: Arc<dyn InteractiveHost>,
    ) {
        let was_focused = self.active.session_id == source_id;
        let Some(source) = self.send_state(source_id) else {
            return;
        };
        if source.operation != Some(OperationKind::PreparingSend)
            || request.session_id != source_id
            || !source
                .control
                .as_ref()
                .is_some_and(|active| active.same_run(&control))
        {
            return;
        }
        if control.is_cancelled() {
            restore_unsent(source, &request, "Send cancelled before it started.".into());
            return;
        }
        let preparation = match result {
            Ok(preparation) => preparation,
            Err(error) => {
                restore_unsent(source, &request, error);
                return;
            }
        };
        let (notice, review) = match preparation {
            crate::SendPreparation::Ready => (None, None),
            crate::SendPreparation::Settled(page) => {
                source.replace_transcript_page(page);
                let epoch = source.transcript_epoch;
                self.epoch = self.epoch.max(epoch);
                (
                    Some("Recovered the interrupted tool turn from saved results."),
                    None,
                )
            }
            crate::SendPreparation::ReplaySetupReview { change, transcript } => {
                let mut epoch = 0;
                if let Some(transcript) = transcript {
                    source.replace_transcript_page(transcript);
                    epoch = source.transcript_epoch;
                }
                source.activity = Some("waiting for replay setup review".into());
                RecoveryReview::open_setup(source, change, (Box::new(request), control));
                self.epoch = self.epoch.max(epoch);
                if !was_focused {
                    self.unread.entry(source_id.into()).or_insert(1);
                }
                return;
            }
            crate::SendPreparation::ReviewRequired(link) => (None, Some(link)),
            crate::SendPreparation::Linked {
                snapshot,
                model,
                review,
            } => {
                if let Err(error) = self.open_recovery_target(source_id, *snapshot, &mut request) {
                    if let Some(source) = self.send_state(source_id) {
                        restore_unsent(source, &request, error);
                    }
                    return;
                }
                if was_focused {
                    self.switch(&request.session_id);
                }
                request.recovery_model = Some(model);
                let notice = if review.is_some() {
                    "Continued in a linked conversation. Tool effects need review."
                } else {
                    "Continued in a linked conversation. Normal tool permissions apply."
                };
                (Some(notice), review)
            }
        };
        let target_id = request.session_id.clone();
        let sender = self.channels[&target_id].sender.clone();
        let target = self
            .send_state(&target_id)
            .expect("prepared target is open");
        if source_id != target_id {
            if let Some(input) = &request.submitted_input {
                target.remember_history(input);
            }
            target.pending_images.clone_from(&request.images);
        }
        if let Some(notice) = notice {
            crate::app::handle_host_event(
                target,
                HostEvent::Notice(PresentationDocument::from_block(PresentationBlock::Text(
                    notice.into(),
                ))),
            );
        }
        target.next_prompt.clear();
        if let Some(link) = review {
            if link.session_id != target_id || target.overlay.is_some() {
                restore_unsent(
                    target,
                    &request,
                    "Open the linked conversation to review its recovery before sending.".into(),
                );
            } else {
                target.operation = Some(OperationKind::PreparingSend);
                target.control = Some(control.clone());
                target.activity = Some("waiting for effect review".into());
                RecoveryReview::open(target, link, Some((Box::new(request), control)));
            }
        } else {
            crate::app::start_prepared_run(target, request, host, sender, control);
        }
        if self.active.session_id != target_id {
            self.unread.entry(target_id).or_insert(1);
        }
    }

    fn open_recovery_target(
        &mut self,
        source_id: &str,
        snapshot: InteractiveSnapshot,
        request: &mut InteractiveRunRequest,
    ) -> Result<(), String> {
        let target = snapshot.session_id.clone();
        if !snapshot.session_saved
            || snapshot.workspace != self.active.workspace
            || target == source_id
        {
            return Err("The host returned an invalid linked conversation.".into());
        }
        if self.archive_target.as_deref() == Some(target.as_str()) {
            return Err("Wait for the linked conversation's archive update before sending.".into());
        }
        if let Some(state) = self.send_state(&target) {
            if state.is_busy()
                || state.workspace_archiving
                || state.mode != InteractiveMode::Execute
                || !state.queue.is_empty()
                || !state.composer.draft.is_empty()
                || !state.pending_images.is_empty()
                || state.overlay.is_some()
            {
                return Err("The linked conversation has pending work or attachments. Open it before sending there.".into());
            }
        } else {
            if self.channels.len() >= MAX_OPEN_SESSIONS {
                return Err("This terminal has eight open sessions. Close an unused draft or archive an idle conversation to open the linked session.".into());
            }
            self.observe_approval_mode(
                snapshot.footer.approval_mode.clone(),
                snapshot.footer.approval_mode_revision,
            );
            self.retain_snapshot(snapshot);
            self.last_catalog = None;
        }
        let source = self
            .send_state(source_id)
            .expect("preparing source is still open");
        source.operation = None;
        source.control = None;
        source.activity = None;
        source.started_at = None;
        source
            .pending_images
            .retain(|image| !request.images.contains(image));
        if !source.queue.is_empty() {
            source.queue_paused = true;
        }
        request.session_id = target;
        Ok(())
    }

    fn send_state(&mut self, id: &str) -> Option<&mut TuiState> {
        if id == self.active.session_id {
            Some(&mut self.active)
        } else {
            self.background.get_mut(id)
        }
    }
}
