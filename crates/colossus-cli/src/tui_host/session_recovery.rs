//! Parse explicit terminal recovery actions and render the owning runtime's response.

use super::*;
use colossus_contracts::SessionRecoveryEvidence;
use colossus_runtime::{SessionRecoveryAction, SessionRecoveryStatus};

pub(super) struct Command {
    pub(super) action: SessionRecoveryAction,
    open_link: bool,
}

pub(super) fn is_command(arguments: &str) -> bool {
    arguments.split_whitespace().next() == Some("recover")
}

pub(super) async fn prepare_send(
    host: &dyn InteractiveHost,
    source_id: &str,
    status: SessionRecoveryStatus,
    selection: model_selection::ModelSelection,
    inspect_setup: impl std::future::Future<
        Output = Result<Option<colossus_contracts::ReplaySetupChange>, String>,
    >,
) -> Result<SendPreparation, String> {
    match status {
        SessionRecoveryStatus::Healthy => match inspect_setup.await? {
            Some(change) => Ok(SendPreparation::ReplaySetupReview { change, transcript: None }),
            None => Ok(SendPreparation::Ready),
        },
        SessionRecoveryStatus::Settled => {
            let snapshot = recovery_snapshot(host, source_id).await?;
            match inspect_setup.await? {
                Some(change) => Ok(SendPreparation::ReplaySetupReview {
                    change,
                    transcript: Some(snapshot.transcript),
                }),
                None => Ok(SendPreparation::Settled(snapshot.transcript)),
            }
        }
        SessionRecoveryStatus::ReviewRequired { link } if link.session_id == source_id => {
            Ok(SendPreparation::ReviewRequired(link))
        }
        SessionRecoveryStatus::Linked { link, review_required }
            if link.source_session_id == source_id && link.session_id != source_id =>
        {
            let model = selection.for_linked_send()?;
            let snapshot = recovery_snapshot(host, &link.session_id).await?;
            Ok(SendPreparation::Linked {
                snapshot: Box::new(snapshot),
                model,
                review: review_required.then_some(link),
            })
        }
        _ => Err("Recovery could not prepare this message. Run /session recover to inspect the conversation.".into()),
    }
}

async fn recovery_snapshot(
    host: &dyn InteractiveHost,
    session_id: &str,
) -> Result<InteractiveSnapshot, String> {
    let snapshot = host
        .bootstrap(BootstrapRequest {
            session_id: Some(session_id.into()),
            resume_latest: false,
        })
        .await?;
    if snapshot.session_id != session_id || !snapshot.session_saved {
        return Err("The host returned a different conversation from recovery.".into());
    }
    Ok(snapshot)
}

pub(super) fn parse(arguments: &str) -> Result<Command, String> {
    let parts = arguments.split_whitespace().collect::<Vec<_>>();
    let (action, open_link) = match parts.as_slice() {
        ["recover"] => (SessionRecoveryAction::Inspect {}, false),
        ["recover", "open"] => (SessionRecoveryAction::Inspect {}, true),
        ["recover", "apply", confirmation]
            if confirmation.len() == 16 && confirmation.bytes().all(|byte| byte.is_ascii_hexdigit()) =>
        {
            (SessionRecoveryAction::Apply { confirmation: confirmation.to_ascii_lowercase() }, false)
        }
        ["recover", "review-effects"] => (SessionRecoveryAction::ReviewEffects {}, false),
        _ => return Err("Use /session recover to inspect, /session recover apply CONFIRMATION to apply, or /session recover open to open an existing continuation.".into()),
    };
    Ok(Command { action, open_link })
}

impl Command {
    pub(super) fn open_session(
        &self,
        status: &SessionRecoveryStatus,
        current: &str,
    ) -> Option<String> {
        match status {
            SessionRecoveryStatus::Settled => Some(current.into()),
            SessionRecoveryStatus::Linked { link, .. } if self.open_link => {
                Some(link.session_id.clone())
            }
            _ => None,
        }
    }
}

pub(super) fn present(result: &mut HostCommandResult, status: SessionRecoveryStatus) {
    let text = match status {
        SessionRecoveryStatus::Healthy => "This conversation has no tool turns requiring recovery.".into(),
        SessionRecoveryStatus::Settle { run_id, turn, confirmation } => format!(
            "Run {run_id}, turn {turn}, has complete recorded outcomes and a valid recovery candidate. Run /session recover apply {confirmation} to settle this conversation from the saved evidence."
        ),
        SessionRecoveryStatus::Link { through_sequence, copied_messages, confirmation, evidence, review_required } => {
            let effects = if review_required {
                review_call_guidance(&evidence)
            } else {
                "The recorded effects are verified. Ordinary tool permissions apply in the linked conversation.".into()
            };
            format!(
                "Continue in a linked conversation with {copied_messages} text messages through validated message {through_sequence}. {effects} Run /session recover apply {confirmation} to create the continuation."
            )
        }
        SessionRecoveryStatus::Settled => {
            "The recorded tool turn is settled. You can continue this conversation with a new prompt.".into()
        }
        SessionRecoveryStatus::Linked { link, .. } => format!(
            "Continuation {} contains {} text messages through validated message {}. Run /session recover open to switch to it.",
            link.session_id, link.copied_messages, link.through_sequence
        ),
        SessionRecoveryStatus::ReviewRequired { link } => {
            let calls = review_call_guidance(&link.evidence);
            let source = &link.source_session_id;
            let text =
            format!(
                "Recovery paused agent tools until effect review. Open the original with /resume {source}. {calls}"
            );
            result.recovery_review = Some(link);
            text
        }
        SessionRecoveryStatus::Reviewed => "Effect review recorded. Normal tool policy applies to future prompts.".into(),
    };
    result.document = PresentationDocument::from_block(PresentationBlock::Text(text));
    result.continue_queue = false;
}

fn review_call_guidance(evidence: &SessionRecoveryEvidence) -> String {
    let process_review = "Check the source conversation and audit records for unconfirmed effects, including managed shell work.";
    let origin = match (&evidence.run_id, evidence.turn) {
        (Some(run), Some(turn)) => format!("Run {run}, turn {turn}. "),
        (Some(run), None) => format!("Run {run}. "),
        (None, Some(turn)) => format!("Tool turn {turn}. "),
        (None, None) => String::new(),
    };
    if evidence.calls.is_empty() {
        return format!("{origin}{process_review}");
    }
    let calls = evidence
        .calls
        .iter()
        .map(|call| match &call.name {
            Some(name) => format!("{name} ({})", call.id),
            None => format!("{} (tool name unavailable)", call.id),
        })
        .collect::<Vec<_>>()
        .join(", ");
    format!("{origin}Review the possible effects of {calls}. {process_review}")
}
