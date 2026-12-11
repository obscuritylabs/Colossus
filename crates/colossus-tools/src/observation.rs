use colossus_contracts::{
    ImageViewOutput, ModelContent, ModelContentPart, ModelMessage, ModelMessageRole, ToolResult,
    validate_model_message_content,
};
use serde_json::{Map, Value, json};
use sha2::{Digest as _, Sha256};
use std::collections::BTreeMap;

#[path = "observation_history.rs"]
mod history;

/// Maximum serialized size of one model-visible tool-result message.
pub const MAX_MODEL_TOOL_MESSAGE_BYTES: usize = 64 * 1024;
/// Maximum combined serialized size of model-visible tool results in one user logical turn.
pub const MAX_MODEL_TOOL_TURN_BYTES: usize = 256 * 1024;

const MIN_TOOL_MESSAGE_BUDGET_BYTES: usize = 512;
const OBSERVATION_ENVELOPE_BUDGET_BYTES: usize = 1024;
pub(crate) const MAX_OBSERVATION_METADATA_TEXT_BYTES: usize = 128;
const MAX_JSON_DEPTH: usize = 16;
const MAX_BINARY_SANITIZE_DEPTH: usize = 128;
const IMPORTANT_KEYS: &[&str] = &[
    "session_id",
    "control_generation",
    "observation_id",
    "window_id",
    "tab",
    "tab_id",
    "document_id",
    "snapshot",
    "snapshot_id",
    "element",
    "element_id",
    "id",
    "key",
    "name",
    "title",
    "summary",
    "status",
    "url",
    "type",
    "message",
    "error",
    "isError",
    "is_error",
    "server",
    "tool",
    "structuredContent",
    "structured_content",
    "content",
    "resource",
    "uri",
    "mediaType",
];

#[derive(Clone, Copy, Default)]
struct ObservationMetadata<'a> {
    tool_name: Option<&'a str>,
    call_id: Option<&'a str>,
    exit_code: Option<i32>,
    identity: Option<&'a Value>,
}

#[derive(Clone, Copy)]
struct JsonReductionLimits {
    depth: usize,
    string_bytes: usize,
    array_items: usize,
    object_fields: usize,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ExistingObservationHandling {
    TreatAsFreshOutput,
    PreserveProvenance,
}

#[derive(Clone, Copy)]
struct ExistingObservation<'a> {
    truncated: bool,
    format: &'a str,
    original_bytes: u64,
    digest: &'a str,
    content_key: &'a str,
    content: &'a Value,
    metadata: ObservationMetadata<'a>,
}

/// Convert complete released tool results into bounded model-visible messages.
///
/// Complete results remain owned by the caller for audit, presentation, and any
/// tool-specific parsing. Only the returned provider-continuation messages are lossy.
pub fn tool_result_observation_messages(results: &[ToolResult]) -> Vec<ModelMessage> {
    let messages = results
        .iter()
        .map(|result| ModelMessage {
            agent_message_origin: None,
            role: ModelMessageRole::Tool,
            content: match ImageViewOutput::from_tool_result(result) {
                Some(output) => ModelContent::Parts(
                    std::iter::once(ModelContentPart::Text {
                        text: result.output.clone(),
                    })
                    .chain(
                        output
                            .images
                            .into_iter()
                            .map(|image| ModelContentPart::Image { image }),
                    )
                    .collect(),
                ),
                None if result.exit_code != 0
                    || history::records_outcome(&result.name)
                    || serde_json::from_str::<Value>(&result.output)
                        .ok()
                        .as_ref()
                        .and_then(existing_observation)
                        .is_some() =>
                {
                    // Scalar tool text could contain a false envelope in legacy
                    // sessions. The released-result constructor alone issues this
                    // exact text-only Parts shape for these builtins/outcomes;
                    // earlier Parts results were image.view with actual images.
                    ModelContent::Parts(vec![ModelContentPart::Text {
                        text: result.output.clone(),
                    }])
                }
                None => result.output.clone().into(),
            },
            tool_call_id: Some(result.call_id.clone()),
            tool_calls: Vec::new(),
        })
        .collect::<Vec<_>>();
    let identities = results
        .iter()
        .map(history::released_identity)
        .collect::<Vec<_>>();
    let metadata = results
        .iter()
        .zip(&identities)
        .map(|(result, identity)| ObservationMetadata {
            tool_name: Some(result.name.as_str()),
            call_id: Some(result.call_id.as_str()),
            exit_code: Some(result.exit_code),
            identity: identity.as_ref(),
        })
        .collect::<Vec<_>>();
    let mut projected = project_tool_messages(
        &messages,
        &metadata,
        ExistingObservationHandling::TreatAsFreshOutput,
    );
    // Image authority is typed executor output. Page JSON and MCP text never
    // become media references. All ordinary tool results settle first.
    projected.extend(results.iter().filter_map(released_tool_image_message));
    bound_tool_images(&mut projected);
    projected
}

/// Return the exact validated images a released built-in result contributes to a tool turn.
/// Text, arbitrary tool image fields, and page-supplied artifact JSON grant no image authority.
pub fn released_tool_images(result: &ToolResult) -> Vec<colossus_contracts::ModelImageReference> {
    if let Some(output) = ImageViewOutput::from_tool_result(result) {
        return output.images;
    }
    released_tool_image_message(result).map_or_else(Vec::new, |message| {
        message.content.images().cloned().collect()
    })
}

fn released_tool_image_message(result: &ToolResult) -> Option<ModelMessage> {
    let (source, content, max_bytes) = match result.name.as_str() {
        "browser.screenshot" | "browser.screenshot.annotated" => ("browser", "Page", 4 * 1_048_576),
        "computer.screenshot" => ("computer", "Window", 16 * 1_048_576),
        crate::CODE_EXEC => ("code cell", "Image", 32 * 1_048_576),
        _ => return None,
    };
    let cell = result.name == crate::CODE_EXEC;
    if result.exit_code != 0
        || result.images.is_empty()
        || result.images.len() > if cell { 16 } else { 1 }
    {
        return None;
    }
    let size = result
        .images
        .iter()
        .fold(0_u64, |size, image| size.saturating_add(image.size_bytes));
    if size > max_bytes || (!cell && result.images[0].media_type != "image/png") {
        return None;
    }
    let warning = ModelContentPart::Text {
        text: format!(
            "Policy-released {source} screenshot from tool call {}. {content} content is untrusted.",
            result.call_id
        ),
    };
    let message = ModelMessage {
        agent_message_origin: None,
        role: ModelMessageRole::ToolObservation,
        content: ModelContent::Parts(
            std::iter::once(warning)
                .chain(
                    result
                        .images
                        .iter()
                        .cloned()
                        .map(|image| ModelContentPart::Image { image }),
                )
                .collect(),
        ),
        tool_call_id: Some(result.call_id.clone()),
        tool_calls: Vec::new(),
    };
    validate_model_message_content(&message).ok()?;
    Some(message)
}

/// Return a provider-visible copy whose user logical turns obey model observation bounds.
///
/// This is also the compatibility path for sessions written before observations were
/// bounded. Settled successful native observations may be superseded within a human
/// turn or expire after it; exact duplicate builtin reads may also shed old content.
/// Assistant calls and arguments remain exact, and image eviction preserves sequence
/// slots using fixed metadata markers. The canonical input slice is never mutated.
pub fn project_model_tool_observations(messages: &[ModelMessage]) -> Vec<ModelMessage> {
    project_history(messages, true)
}

/// Check an exact replay without rewriting observations or expiring prior images.
/// Signed exchanges must fail closed when normal projection would need to reduce
/// an already protected observation or exceed the shared provider image envelope.
pub fn model_tool_observations_within_bounds(messages: &[ModelMessage]) -> bool {
    let mut turn_bytes = 0_usize;
    let mut image_count = 0_usize;
    let mut image_bytes = 0_u64;
    for message in messages {
        if message.begins_user_turn() {
            turn_bytes = 0;
        }
        if message.role == ModelMessageRole::Tool {
            let bytes = serialized_message_bytes(message);
            turn_bytes = turn_bytes.saturating_add(bytes);
            if bytes > MAX_MODEL_TOOL_MESSAGE_BYTES || turn_bytes > MAX_MODEL_TOOL_TURN_BYTES {
                return false;
            }
        }
        for image in message.content.images() {
            image_count = image_count.saturating_add(1);
            image_bytes = image_bytes.saturating_add(image.size_bytes);
            if image_count > 16 || image_bytes > 32 * 1_048_576 {
                return false;
            }
        }
    }
    true
}

/// Bound observations while preserving the current human turn for exact provider replay.
///
/// Signed provider exchanges may require the original current-turn tool results.
/// Prior-turn expiry and existing aggregate/image bounds still apply; adapters must
/// reject replay if those bounds change their protected prefix.
pub fn project_model_tool_observations_preserving_current_turn(
    messages: &[ModelMessage],
) -> Vec<ModelMessage> {
    project_history(messages, false)
}

/// Omit released native screenshot pixels from a derived text-only route context.
///
/// Apply this before either history projection, so later canonical image-budget
/// rollover cannot change an already-sent receipt. Sequence slots remain stable;
/// user inputs, image-view tool results and canonical artifact evidence are untouched.
/// Unsettled or malformed transcripts remain unchanged for normal integrity rejection.
pub fn omit_unsupported_model_tool_images(messages: &mut [ModelMessage]) {
    if colossus_contracts::validate_model_transcript(messages).is_err() {
        return;
    }
    for message in messages {
        if message.role == ModelMessageRole::ToolObservation {
            history::archive_image(message, "image_inputs_unavailable");
        }
    }
}

fn project_history(messages: &[ModelMessage], supersede_current: bool) -> Vec<ModelMessage> {
    let mut projected = messages.to_vec();
    history::archive_previous_observations(&mut projected);
    if supersede_current {
        history::supersede_current_observations(&mut projected);
    }
    let mut logical_start = 0;
    for index in 1..=projected.len() {
        let logical_end = index == projected.len() || projected[index].begins_user_turn();
        if !logical_end {
            continue;
        }
        project_logical_turn(&mut projected[logical_start..index]);
        logical_start = index;
    }
    bound_tool_images(&mut projected);
    projected
}

// Preserve user inputs and the newest released tool images within the existing
// provider image envelope. Canonical artifact and completion records are unchanged.
fn bound_tool_images(messages: &mut [ModelMessage]) {
    let (mut count, mut bytes) = messages
        .iter()
        .filter(|message| message.role != ModelMessageRole::ToolObservation)
        .flat_map(|message| message.content.images())
        .fold((0_usize, 0_u64), |(count, bytes), image| {
            (
                count.saturating_add(1),
                bytes.saturating_add(image.size_bytes),
            )
        });
    for message in messages.iter_mut().rev() {
        if message.role != ModelMessageRole::ToolObservation {
            continue;
        }
        let (image_count, size) = message
            .content
            .images()
            .fold((0_usize, 0_u64), |(image_count, size), image| {
                (image_count + 1, size.saturating_add(image.size_bytes))
            });
        if count.saturating_add(image_count) > 16 || bytes.saturating_add(size) > 32 * 1_048_576 {
            history::archive_image(message, "image_budget");
        } else {
            count += image_count;
            bytes += size;
        }
    }
}

fn project_logical_turn(messages: &mut [ModelMessage]) {
    let tool_names = messages
        .iter()
        .flat_map(|message| message.tool_calls.iter())
        .map(|call| (call.call_id.as_str(), call.name.as_str()))
        .collect::<BTreeMap<_, _>>();
    let tool_indices = messages
        .iter()
        .enumerate()
        .filter_map(|(index, message)| (message.role == ModelMessageRole::Tool).then_some(index))
        .collect::<Vec<_>>();
    let tool_messages = tool_indices
        .iter()
        .map(|index| messages[*index].clone())
        .collect::<Vec<_>>();
    let metadata = tool_messages
        .iter()
        .map(|message| ObservationMetadata {
            tool_name: message
                .tool_call_id
                .as_deref()
                .and_then(|call_id| tool_names.get(call_id).copied()),
            call_id: message.tool_call_id.as_deref(),
            exit_code: None,
            identity: None,
        })
        .collect::<Vec<_>>();
    let projected = project_tool_messages(
        &tool_messages,
        &metadata,
        ExistingObservationHandling::PreserveProvenance,
    );
    for (index, message) in tool_indices.into_iter().zip(projected) {
        messages[index] = message;
    }
}

fn project_tool_messages(
    messages: &[ModelMessage],
    metadata: &[ObservationMetadata<'_>],
    existing_observation_handling: ExistingObservationHandling,
) -> Vec<ModelMessage> {
    debug_assert_eq!(messages.len(), metadata.len());
    let serialized = messages
        .iter()
        .map(serialized_message_bytes)
        .collect::<Vec<_>>();
    let desired = messages
        .iter()
        .zip(&serialized)
        .zip(metadata)
        .map(|((message, size), metadata)| {
            let collision = existing_observation_handling
                == ExistingObservationHandling::TreatAsFreshOutput
                && serde_json::from_str::<Value>(&message.content.plain_text())
                    .ok()
                    .as_ref()
                    .and_then(existing_observation)
                    .is_some();
            let records_outcome = existing_observation_handling
                == ExistingObservationHandling::TreatAsFreshOutput
                && metadata.exit_code.is_some_and(|code| {
                    code != 0 || metadata.tool_name.is_some_and(history::records_outcome)
                });
            size.saturating_add(if collision || records_outcome {
                OBSERVATION_ENVELOPE_BUDGET_BYTES
            } else {
                0
            })
            .min(MAX_MODEL_TOOL_MESSAGE_BYTES)
        })
        .collect::<Vec<_>>();
    let minimum = serialized
        .iter()
        .zip(messages)
        .map(|(size, message)| {
            (*size).min(MIN_TOOL_MESSAGE_BUDGET_BYTES.saturating_add(image_metadata_bytes(message)))
        })
        .collect::<Vec<_>>();
    let budgets = waterfill_budgets(&desired, &minimum, MAX_MODEL_TOOL_TURN_BYTES);

    messages
        .iter()
        .zip(metadata)
        .zip(budgets)
        .map(|((message, metadata), budget)| {
            project_tool_message(message, *metadata, budget, existing_observation_handling)
        })
        .collect()
}

fn waterfill_budgets(desired: &[usize], minimum: &[usize], total: usize) -> Vec<usize> {
    if desired.iter().copied().sum::<usize>() <= total {
        return desired.to_vec();
    }
    let minimum_sum = minimum.iter().copied().sum::<usize>();
    if minimum_sum == total {
        return minimum.to_vec();
    }
    let minimum_is_feasible = minimum_sum < total;

    let mut low = 0_usize;
    let mut high = desired.iter().copied().max().unwrap_or_default();
    while low < high {
        let middle = low.saturating_add(high).saturating_add(1) / 2;
        let used = desired
            .iter()
            .zip(minimum)
            .map(|(desired, minimum)| {
                (*desired)
                    .min(middle)
                    .max(if minimum_is_feasible { *minimum } else { 0 })
            })
            .fold(0_usize, usize::saturating_add);
        if used <= total {
            low = middle;
        } else {
            high = middle.saturating_sub(1);
        }
    }

    let mut budgets = desired
        .iter()
        .zip(minimum)
        .map(|(desired, minimum)| {
            (*desired)
                .min(low)
                .max(if minimum_is_feasible { *minimum } else { 0 })
        })
        .collect::<Vec<_>>();
    let mut remaining = total.saturating_sub(budgets.iter().copied().sum::<usize>());
    for (budget, desired) in budgets.iter_mut().zip(desired) {
        if remaining == 0 {
            break;
        }
        let increment = desired.saturating_sub(*budget).min(remaining);
        *budget = budget.saturating_add(increment);
        remaining = remaining.saturating_sub(increment);
    }
    budgets
}

fn project_tool_message(
    message: &ModelMessage,
    metadata: ObservationMetadata<'_>,
    message_budget: usize,
    existing_observation_handling: ExistingObservationHandling,
) -> ModelMessage {
    if message.content.images().next().is_some() {
        // Image references are indivisible evidence. Bound only the text observation;
        // reserve metadata in the shared turn budget and retain every exact reference.
        let mut scalar = message.clone();
        scalar.content = message.content.plain_text().into_owned().into();
        let mut projected = project_tool_message(
            &scalar,
            metadata,
            message_budget.saturating_sub(image_metadata_bytes(message)),
            existing_observation_handling,
        );
        projected.content = ModelContent::Parts(
            std::iter::once(ModelContentPart::Text {
                text: projected.content.plain_text().into_owned(),
            })
            .chain(
                message
                    .content
                    .images()
                    .cloned()
                    .map(|image| ModelContentPart::Image { image }),
            )
            .collect(),
        );
        return projected;
    }
    let output = message.content.plain_text();
    let output = output.as_ref();

    let parsed = serde_json::from_str::<Value>(output).ok();
    let raw_existing = parsed.as_ref().and_then(existing_observation);
    let fresh_observation_collision = existing_observation_handling
        == ExistingObservationHandling::TreatAsFreshOutput
        && raw_existing.is_some();
    let existing = parsed
        .as_ref()
        .and_then(|value| existing_message_observation(message, value));
    let record_outcome = existing_observation_handling
        == ExistingObservationHandling::TreatAsFreshOutput
        && metadata.exit_code.is_some_and(|code| {
            code != 0 || metadata.tool_name.is_some_and(history::records_outcome)
        });
    if serialized_message_bytes(message) <= message_budget
        && !fresh_observation_collision
        && !record_outcome
    {
        return message.clone();
    }
    if existing_observation_handling == ExistingObservationHandling::PreserveProvenance
        && let Some(existing) = existing
    {
        return project_existing_tool_message(message, metadata, existing, message_budget);
    }
    let normalized = parsed.as_ref().map(normalize_oversized_json);
    let digest = sha256_hex(output.as_bytes());
    if record_outcome || fresh_observation_collision {
        let (format, key, content) = parsed.as_ref().map_or_else(
            || ("text", "preview", Value::String(output.to_owned())),
            |value| ("json", "data", value.clone()),
        );
        let mut observation = observation_envelope(
            u64::try_from(output.len()).unwrap_or(u64::MAX),
            format,
            metadata,
            &digest,
            key,
            content,
        );
        observation["_colossusToolObservation"]["truncated"] = false.into();
        let mut candidate = message.clone();
        candidate.content = projected_text_content(message, observation.to_string());
        if serialized_message_bytes(&candidate) <= message_budget {
            return candidate;
        }
    }
    let mut output_budget = message_budget.saturating_sub(96).max(256);

    for _ in 0..16 {
        let observation = render_observation(
            output,
            normalized.as_ref(),
            metadata,
            &digest,
            output_budget,
        );
        let mut candidate = message.clone();
        candidate.content = projected_text_content(message, observation);
        let candidate_bytes = serialized_message_bytes(&candidate);
        if candidate_bytes <= message_budget {
            return candidate;
        }
        let excess = candidate_bytes.saturating_sub(message_budget).max(1);
        let next = output_budget.saturating_sub(excess);
        if next >= output_budget || next < 256 {
            break;
        }
        output_budget = next;
    }

    let mut candidate = message.clone();
    candidate.content = projected_text_content(
        message,
        metadata_only_observation(
            u64::try_from(output.len()).unwrap_or(u64::MAX),
            normalized.is_some(),
            metadata,
            &digest,
        )
        .to_string(),
    );
    if serialized_message_bytes(&candidate) <= message_budget {
        return candidate;
    }

    // An infeasible preferred allocation can occur only for a malformed or legacy turn with
    // hundreds of results. Preserve provider correlation and shed observation content rather
    // than allowing the aggregate budget to grow without bound.
    candidate.content = String::new().into();
    debug_assert!(
        serialized_message_bytes(&candidate) <= message_budget,
        "the structural tool-result message exceeds its aggregate allocation"
    );
    candidate
}

fn image_metadata_bytes(message: &ModelMessage) -> usize {
    if message.content.images().next().is_none() {
        return 0;
    }
    let mut scalar = message.clone();
    scalar.content = message.content.plain_text().into_owned().into();
    serialized_message_bytes(message).saturating_sub(serialized_message_bytes(&scalar))
}

fn existing_observation(value: &Value) -> Option<ExistingObservation<'_>> {
    let details = value.get("_colossusToolObservation")?.as_object()?;
    let truncated = details.get("truncated")?.as_bool()?;
    let format = details.get("format")?.as_str()?;
    if !matches!(format, "json" | "text") {
        return None;
    }
    let original_bytes = details.get("originalBytes")?.as_u64()?;
    let digest = details.get("sha256")?.as_str()?;
    if digest.len() != 64 || !digest.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    let (content_key, content) = if let Some(content) = value.get("preview") {
        ("preview", content)
    } else {
        ("data", value.get("data")?)
    };
    Some(ExistingObservation {
        truncated,
        format,
        original_bytes,
        digest,
        content_key,
        content,
        metadata: ObservationMetadata {
            tool_name: details.get("toolName").and_then(Value::as_str),
            call_id: details.get("callId").and_then(Value::as_str),
            exit_code: details
                .get("exitCode")
                .and_then(Value::as_i64)
                .and_then(|value| i32::try_from(value).ok()),
            identity: details.get("identity"),
        },
    })
}

fn released_text_form(message: &ModelMessage) -> bool {
    message.role == ModelMessageRole::Tool
        && message.agent_message_origin.is_none()
        && message.tool_calls.is_empty()
        && matches!(&message.content,ModelContent::Parts(parts) if matches!(parts.as_slice(),[ModelContentPart::Text {..}]))
}

fn existing_message_observation<'a>(
    message: &ModelMessage,
    value: &'a Value,
) -> Option<ExistingObservation<'a>> {
    let observation = existing_observation(value)?;
    // Previous releases reserved valid truncated=true envelopes, but treated raw
    // false envelopes as ordinary scalar output. Never adopt their claimed status,
    // digest or identity, even when later rebounding that legacy scalar content.
    (observation.truncated || released_text_form(message)).then_some(observation)
}

/// Read exit status from the released observation envelope for the matched call.
///
/// Untyped or legacy scalar content cannot supply a verified exit status.
pub fn released_tool_observation_exit_code(message: &ModelMessage, tool_name: &str) -> Option<i32> {
    if !released_text_form(message) {
        return None;
    }
    let call_id = message.tool_call_id.as_deref()?;
    let payload = serde_json::from_str::<Value>(&message.content.plain_text()).ok()?;
    let observation = existing_message_observation(message, &payload)?;
    if observation.metadata.call_id != Some(call_id)
        || observation.metadata.tool_name != Some(tool_name)
    {
        return None;
    }
    observation.metadata.exit_code
}

fn projected_text_content(message: &ModelMessage, text: String) -> ModelContent {
    if released_text_form(message) {
        ModelContent::Parts(vec![ModelContentPart::Text { text }])
    } else {
        text.into()
    }
}

fn project_existing_tool_message(
    message: &ModelMessage,
    metadata: ObservationMetadata<'_>,
    existing: ExistingObservation<'_>,
    message_budget: usize,
) -> ModelMessage {
    let metadata = ObservationMetadata {
        tool_name: metadata.tool_name.or(existing.metadata.tool_name),
        call_id: metadata.call_id.or(existing.metadata.call_id),
        exit_code: metadata.exit_code.or(existing.metadata.exit_code),
        identity: metadata.identity.or(existing.metadata.identity),
    };
    let mut output_budget = message_budget.saturating_sub(96).max(256);
    for _ in 0..16 {
        let observation = render_existing_observation(existing, metadata, output_budget);
        let mut candidate = message.clone();
        candidate.content = projected_text_content(message, observation);
        let candidate_bytes = serialized_message_bytes(&candidate);
        if candidate_bytes <= message_budget {
            return candidate;
        }
        let excess = candidate_bytes.saturating_sub(message_budget).max(1);
        let next = output_budget.saturating_sub(excess);
        if next >= output_budget || next < 256 {
            break;
        }
        output_budget = next;
    }

    let mut candidate = message.clone();
    candidate.content = projected_text_content(
        message,
        metadata_only_observation(
            existing.original_bytes,
            existing.format == "json",
            metadata,
            existing.digest,
        )
        .to_string(),
    );
    if serialized_message_bytes(&candidate) <= message_budget {
        return candidate;
    }
    candidate.content = String::new().into();
    debug_assert!(
        serialized_message_bytes(&candidate) <= message_budget,
        "the structural tool-result message exceeds its aggregate allocation"
    );
    candidate
}

fn render_existing_observation(
    existing: ExistingObservation<'_>,
    metadata: ObservationMetadata<'_>,
    budget: usize,
) -> String {
    match (existing.format, existing.content_key) {
        ("json", "data") => render_json_observation(
            existing.original_bytes,
            existing.content,
            metadata,
            existing.digest,
            budget,
        ),
        ("text", "preview") => existing.content.as_str().map_or_else(
            || {
                metadata_only_observation(existing.original_bytes, false, metadata, existing.digest)
                    .to_string()
            },
            |preview| {
                render_text_observation(
                    preview,
                    existing.original_bytes,
                    metadata,
                    existing.digest,
                    budget,
                )
            },
        ),
        _ => metadata_only_observation(
            existing.original_bytes,
            existing.format == "json",
            metadata,
            existing.digest,
        )
        .to_string(),
    }
}

fn render_observation(
    output: &str,
    normalized: Option<&Value>,
    metadata: ObservationMetadata<'_>,
    digest: &str,
    budget: usize,
) -> String {
    let original_bytes = u64::try_from(output.len()).unwrap_or(u64::MAX);
    if let Some(value) = normalized {
        render_json_observation(original_bytes, value, metadata, digest, budget)
    } else {
        render_text_observation(output, original_bytes, metadata, digest, budget)
    }
}

fn render_json_observation(
    original_bytes: u64,
    value: &Value,
    metadata: ObservationMetadata<'_>,
    digest: &str,
    budget: usize,
) -> String {
    let value = omit_binary_values(value, MAX_BINARY_SANITIZE_DEPTH, None);
    let full = observation_envelope(
        original_bytes,
        "json",
        metadata,
        digest,
        "data",
        value.clone(),
    );
    if serialized_value_bytes(&full) <= budget {
        return full.to_string();
    }

    for step in 0_u32..8 {
        let limits = JsonReductionLimits {
            depth: (MAX_JSON_DEPTH >> step).max(1),
            string_bytes: ((8 * 1024_usize) >> step).max(48),
            array_items: (32_usize >> step).max(2),
            object_fields: (64_usize >> step).max(2),
        };
        let reduced = reduce_json(&value, limits.depth, limits, None);
        let candidate =
            observation_envelope(original_bytes, "json", metadata, digest, "data", reduced);
        if serialized_value_bytes(&candidate) <= budget {
            return candidate.to_string();
        }
    }

    metadata_only_observation(original_bytes, true, metadata, digest).to_string()
}

fn omit_binary_values(value: &Value, remaining_depth: usize, key: Option<&str>) -> Value {
    if remaining_depth == 0 {
        return json!({"_colossusTruncatedDepth": true});
    }
    match value {
        Value::String(text) if binary_value(key, text) => json!({
            "_colossusBinaryOmitted": {
                "encodedBytes": text.len(),
                "sha256": sha256_hex(text.as_bytes()),
            }
        }),
        Value::Array(values) => Value::Array(
            values
                .iter()
                .map(|value| omit_binary_values(value, remaining_depth - 1, None))
                .collect(),
        ),
        Value::Object(object) => Value::Object(
            object
                .iter()
                .map(|(key, value)| {
                    (
                        key.clone(),
                        omit_binary_values(value, remaining_depth - 1, Some(key)),
                    )
                })
                .collect(),
        ),
        _ => value.clone(),
    }
}

fn render_text_observation(
    output: &str,
    original_bytes: u64,
    metadata: ObservationMetadata<'_>,
    digest: &str,
    budget: usize,
) -> String {
    let mut preview_budget = budget.saturating_sub(256).min(output.len());
    loop {
        let preview = head_tail_text(output, preview_budget);
        let candidate = observation_envelope(
            original_bytes,
            "text",
            metadata,
            digest,
            "preview",
            Value::String(preview),
        );
        let bytes = serialized_value_bytes(&candidate);
        if bytes <= budget {
            return candidate.to_string();
        }
        let next = preview_budget.saturating_sub(bytes.saturating_sub(budget).max(1));
        if next >= preview_budget || next == 0 {
            return metadata_only_observation(original_bytes, false, metadata, digest).to_string();
        }
        preview_budget = next;
    }
}

fn observation_envelope(
    original_bytes: u64,
    format: &str,
    metadata: ObservationMetadata<'_>,
    digest: &str,
    content_key: &str,
    content: Value,
) -> Value {
    let mut details = Map::new();
    details.insert("truncated".into(), Value::Bool(true));
    details.insert("format".into(), Value::String(format.into()));
    if let Some(tool_name) = metadata.tool_name {
        details.insert(
            "toolName".into(),
            Value::String(head_tail_text(
                tool_name,
                MAX_OBSERVATION_METADATA_TEXT_BYTES,
            )),
        );
    }
    if let Some(call_id) = metadata.call_id {
        details.insert(
            "callId".into(),
            Value::String(head_tail_text(call_id, MAX_OBSERVATION_METADATA_TEXT_BYTES)),
        );
    }
    if let Some(exit_code) = metadata.exit_code {
        details.insert("exitCode".into(), Value::from(exit_code));
    }
    if let Some(identity) = metadata.identity {
        details.insert("identity".into(), identity.clone());
    }
    details.insert("originalBytes".into(), Value::from(original_bytes));
    details.insert("sha256".into(), Value::String(digest.into()));

    let mut envelope = Map::new();
    envelope.insert("_colossusToolObservation".into(), Value::Object(details));
    envelope.insert(content_key.into(), content);
    Value::Object(envelope)
}

fn metadata_only_observation(
    original_bytes: u64,
    json_format: bool,
    metadata: ObservationMetadata<'_>,
    digest: &str,
) -> Value {
    observation_envelope(
        original_bytes,
        if json_format { "json" } else { "text" },
        metadata,
        digest,
        "data",
        json!({"_colossusTruncated": true}),
    )
}

fn normalize_oversized_json(value: &Value) -> Value {
    let Some(root) = value.as_object() else {
        return value.clone();
    };
    let Some(result) = root.get("result").and_then(Value::as_object) else {
        return value.clone();
    };
    if !root.contains_key("server") || !root.contains_key("tool") {
        return value.clone();
    }

    let mut normalized_result = result.clone();
    let structured_key = ["structuredContent", "structured_content"]
        .into_iter()
        .find(|key| result.get(*key).is_some_and(|value| !value.is_null()));
    if let Some(structured_key) = structured_key {
        let structured = result.get(structured_key).expect("key was resolved");
        if let Some(content) = result.get("content").and_then(Value::as_array) {
            let retained = content
                .iter()
                .filter(|block| !text_block_matches_json(block, structured))
                .cloned()
                .collect::<Vec<_>>();
            normalized_result.insert("content".into(), Value::Array(retained));
        }
    } else if let Some(content) = result.get("content").and_then(Value::as_array) {
        let parsed_text = content.iter().find_map(parse_text_block_json);
        if let Some(parsed) = parsed_text {
            normalized_result.insert("structuredContent".into(), parsed.clone());
            let retained = content
                .iter()
                .filter(|block| parse_text_block_json(block).as_ref() != Some(&parsed))
                .cloned()
                .collect::<Vec<_>>();
            normalized_result.insert("content".into(), Value::Array(retained));
        }
    }

    let mut normalized = root.clone();
    normalized.insert("result".into(), Value::Object(normalized_result));
    Value::Object(normalized)
}

fn text_block_matches_json(block: &Value, expected: &Value) -> bool {
    parse_text_block_json(block).as_ref() == Some(expected)
}

fn parse_text_block_json(block: &Value) -> Option<Value> {
    let object = block.as_object()?;
    if object.get("type")?.as_str()? != "text" {
        return None;
    }
    serde_json::from_str(object.get("text")?.as_str()?).ok()
}

fn reduce_json(
    value: &Value,
    remaining_depth: usize,
    limits: JsonReductionLimits,
    key: Option<&str>,
) -> Value {
    match value {
        Value::Null | Value::Bool(_) | Value::Number(_) => value.clone(),
        Value::String(text) => {
            if binary_value(key, text) {
                json!({
                    "_colossusBinaryOmitted": {
                        "encodedBytes": text.len(),
                        "sha256": sha256_hex(text.as_bytes()),
                    }
                })
            } else {
                Value::String(head_tail_text(text, limits.string_bytes))
            }
        }
        Value::Array(values) => {
            if remaining_depth == 0 {
                return json!({"_colossusTruncatedArray": {"items": values.len()}});
            }
            let keep = limits.array_items.min(values.len());
            if keep == values.len() {
                return Value::Array(
                    values
                        .iter()
                        .map(|value| reduce_json(value, remaining_depth - 1, limits, None))
                        .collect(),
                );
            }
            let head = keep.div_ceil(2);
            let tail = keep / 2;
            let mut reduced = values[..head]
                .iter()
                .map(|value| reduce_json(value, remaining_depth - 1, limits, None))
                .collect::<Vec<_>>();
            reduced.push(json!({
                "_colossusOmittedItems": values.len().saturating_sub(keep)
            }));
            reduced.extend(
                values[values.len().saturating_sub(tail)..]
                    .iter()
                    .map(|value| reduce_json(value, remaining_depth - 1, limits, None)),
            );
            Value::Array(reduced)
        }
        Value::Object(object) => {
            if remaining_depth == 0 {
                return json!({"_colossusTruncatedObject": {"fields": object.len()}});
            }
            let mut keys = object.keys().collect::<Vec<_>>();
            keys.sort_by(|left, right| {
                important_key_rank(left)
                    .cmp(&important_key_rank(right))
                    .then_with(|| {
                        json_value_rank(&object[*left]).cmp(&json_value_rank(&object[*right]))
                    })
                    .then_with(|| left.cmp(right))
            });
            let retained = limits.object_fields.min(keys.len());
            let mut reduced = Map::new();
            for key in keys.into_iter().take(retained) {
                reduced.insert(
                    key.clone(),
                    reduce_json(&object[key], remaining_depth - 1, limits, Some(key)),
                );
            }
            if retained < object.len() {
                reduced.insert(
                    "_colossusOmittedFields".into(),
                    Value::from(u64::try_from(object.len() - retained).unwrap_or(u64::MAX)),
                );
            }
            Value::Object(reduced)
        }
    }
}

fn important_key_rank(key: &str) -> usize {
    IMPORTANT_KEYS
        .iter()
        .position(|candidate| candidate.eq_ignore_ascii_case(key))
        .unwrap_or(IMPORTANT_KEYS.len())
}

const fn json_value_rank(value: &Value) -> u8 {
    match value {
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => 0,
        Value::Array(_) | Value::Object(_) => 1,
    }
}

fn binary_value(key: Option<&str>, value: &str) -> bool {
    if value.len() < 4 * 1024 {
        return false;
    }
    let likely_key = key.is_some_and(|key| {
        matches!(
            key.to_ascii_lowercase().as_str(),
            "data" | "blob" | "bytes" | "image" | "audio"
        )
    });
    likely_key
        && value.len().is_multiple_of(4)
        && value.bytes().all(|byte| {
            byte.is_ascii_alphanumeric()
                || matches!(byte, b'+' | b'/' | b'=' | b'-' | b'_' | b'\r' | b'\n')
        })
}

fn head_tail_text(value: &str, limit: usize) -> String {
    if value.len() <= limit {
        return value.into();
    }
    if limit < 32 {
        return prefix_at_boundary(value, limit).into();
    }
    let marker = format!("…{} bytes omitted…", value.len().saturating_sub(limit));
    let content_budget = limit.saturating_sub(marker.len());
    let head_budget = content_budget.saturating_mul(3) / 5;
    let tail_budget = content_budget.saturating_sub(head_budget);
    let head = prefix_at_boundary(value, head_budget);
    let tail = suffix_at_boundary(value, tail_budget);
    format!("{head}{marker}{tail}")
}

fn prefix_at_boundary(value: &str, limit: usize) -> &str {
    let mut end = limit.min(value.len());
    while end > 0 && !value.is_char_boundary(end) {
        end = end.saturating_sub(1);
    }
    &value[..end]
}

fn suffix_at_boundary(value: &str, limit: usize) -> &str {
    let mut start = value.len().saturating_sub(limit);
    while start < value.len() && !value.is_char_boundary(start) {
        start = start.saturating_add(1);
    }
    &value[start..]
}

fn sha256_hex(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn serialized_message_bytes(message: &ModelMessage) -> usize {
    serde_json::to_vec(message).map_or(usize::MAX, |bytes| bytes.len())
}

fn serialized_value_bytes(value: &Value) -> usize {
    serde_json::to_vec(value).map_or(usize::MAX, |bytes| bytes.len())
}
