//! Parse explicit terminal recovery actions and render the owning runtime's response.

use super::*;
use colossus_runtime::{SessionRecoveryAction, SessionRecoveryStatus};

pub(super) struct Command {
    pub(super) action: SessionRecoveryAction,
    open_link: bool,
}

pub(super) fn is_command(arguments: &str) -> bool {
    arguments.split_whitespace().next() == Some("recover")
}

pub(super) fn parse(arguments: &str) -> Result<Command, String> {
    let parts = arguments.split_whitespace().collect::<Vec<_>>();
    let (action, open_link) = match parts.as_slice() {
        ["recover"] => (SessionRecoveryAction::Inspect, false),
        ["recover", "open"] => (SessionRecoveryAction::Inspect, true),
        ["recover", "apply", confirmation]
            if confirmation.len() == 16 && confirmation.bytes().all(|byte| byte.is_ascii_hexdigit()) =>
        {
            (SessionRecoveryAction::Apply { confirmation: confirmation.to_ascii_lowercase() }, false)
        }
        ["recover", "review-effects"] => (SessionRecoveryAction::ReviewEffects, false),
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
            SessionRecoveryStatus::Linked { link } if self.open_link => {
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
        SessionRecoveryStatus::Link { through_sequence, copied_messages, call_ids, confirmation } => {
            let calls = review_call_guidance(&call_ids);
            format!(
                "Continue in a linked conversation with {copied_messages} text messages through validated message {through_sequence}. {calls} The source history remains available. Run /session recover apply {confirmation} to create the continuation."
            )
        }
        SessionRecoveryStatus::Settled => {
            "The recorded tool turn is settled. You can continue this conversation with a new prompt.".into()
        }
        SessionRecoveryStatus::Linked { link } => format!(
            "Continuation {} contains {} text messages through validated message {}. Run /session recover open to switch to it and /session recover there to check effect review.",
            link.session_id, link.copied_messages, link.through_sequence
        ),
        SessionRecoveryStatus::ReviewRequired { link } => {
            let calls = review_call_guidance(&link.call_ids);
            let source = link.source_session_id;
            format!(
                "You can ask a new question with agent tools paused. Open the source with /resume {source}. {calls} Return here and run /session recover review-effects when you are ready to resume normal tool policy."
            )
        }
        SessionRecoveryStatus::Reviewed => "Effect review recorded. Normal tool policy applies to future prompts.".into(),
    };
    result.document = PresentationDocument::from_block(PresentationBlock::Text(text));
    result.continue_queue = false;
}

fn review_call_guidance(call_ids: &[String]) -> String {
    if call_ids.is_empty() {
        "Review the source conversation for effects that may have occurred.".into()
    } else {
        format!(
            "Review the possible effects of tool calls {}.",
            call_ids.join(", ")
        )
    }
}
