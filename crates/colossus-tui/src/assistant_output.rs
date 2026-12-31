//! The provider stream and the operation result can both publish the same
//! answer. Follow its row across usage events, reasoning and page prepends.

use super::*;

#[derive(Default)]
pub(super) struct AssistantOutput {
    run_id: Option<String>,
    row: Option<usize>,
    partial: bool,
}

impl AssistantOutput {
    pub(super) fn prepend(&mut self, count: usize) {
        if let Some(row) = &mut self.row {
            *row += count;
        }
    }

    pub(super) fn belongs_to(&self, run_id: &str) -> bool {
        self.run_id.as_deref() == Some(run_id)
    }

    pub(super) fn has_partial_reply(&self, run_id: &str) -> bool {
        self.partial && self.belongs_to(run_id)
    }
}

pub(super) fn bind_assistant_output(state: &mut TuiState, run_id: &str) {
    if !state.assistant_output.belongs_to(run_id) {
        finalize_intermediate_assistant_output(state);
        state.assistant_output.run_id = Some(run_id.into());
    }
}

fn pending_row(state: &TuiState) -> Option<usize> {
    let index = state.assistant_output.row?;
    let entry = state.transcript.get(index)?;
    (entry.temporary && entry.kind == TranscriptKind::Assistant).then_some(index)
}

fn append_output(state: &mut TuiState, block: PresentationBlock, temporary: bool) {
    state.assistant_output.row = Some(state.transcript.len());
    state.append_entry(TranscriptEntry {
        sequence: None,
        kind: TranscriptKind::Assistant,
        document: PresentationDocument::from_block(block),
        temporary,
    });
}

pub(super) fn update_streaming_assistant(state: &mut TuiState, delta: &str) {
    if delta.is_empty() {
        return;
    }
    // Track released text even when the operator hides live rendering.
    state.assistant_output.partial = true;
    if state.preferences.stream_mode == colossus_contracts::StreamDisplayMode::Off {
        return;
    }
    if let Some(index) = pending_row(state) {
        state.update_transcript_tail(index, |state| {
            if let [PresentationBlock::Text(text)] =
                state.transcript[index].document.blocks.as_mut_slice()
            {
                text.push_str(delta);
            }
        });
    } else {
        append_output(state, PresentationBlock::Text(delta.into()), true);
    }
}

/// Settle visible partial output on interruption and tool boundaries so one
/// unfinished row cannot hold all subsequent inline scrollback in memory.
pub(super) fn finalize_intermediate_assistant_output(state: &mut TuiState) {
    if let Some(index) = pending_row(state) {
        state.update_transcript_tail(index, |state| {
            let entry = &mut state.transcript[index];
            if state.preferences.stream_mode != colossus_contracts::StreamDisplayMode::Raw
                && let [PresentationBlock::Text(text)] = entry.document.blocks.as_mut_slice()
            {
                entry.document.blocks[0] = PresentationBlock::Markdown(std::mem::take(text));
            }
            entry.temporary = false;
        });
    }
    state.assistant_output = AssistantOutput::default();
}

pub(super) fn finalize_assistant(state: &mut TuiState, output: &str) {
    state.assistant_output.partial = false;
    if output.is_empty() {
        finalize_intermediate_assistant_output(state);
        return;
    }
    if let Some(row) = state
        .assistant_output
        .row
        .and_then(|index| state.transcript.get(index))
        && !row.temporary
        && matches!(row.document.blocks.as_slice(),
            [PresentationBlock::Text(text) | PresentationBlock::Markdown(text)] if text == output)
    {
        return;
    }
    let block = if state.preferences.stream_mode == colossus_contracts::StreamDisplayMode::Raw {
        PresentationBlock::Text(output.into())
    } else {
        PresentationBlock::Markdown(output.into())
    };
    if let Some(index) = pending_row(state) {
        state.update_transcript_tail(index, |state| {
            let entry = &mut state.transcript[index];
            entry.document = PresentationDocument::from_block(block);
            entry.temporary = false;
        });
    } else {
        append_output(state, block, false);
    }
}
