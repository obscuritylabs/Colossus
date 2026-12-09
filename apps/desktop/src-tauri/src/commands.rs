use colossus_sdk::{
    ApprovalInteraction, ArtifactPurpose, Colossus, CreateRunRequest, GetRunRequest,
    IdempotencyKey, InteractionAnswer, UploadArtifactRequest,
};
use sha2::{Digest as _, Sha256};
use std::{fs::File, io::Read as _, path::Path};
use tauri::{AppHandle, State, ipc::Channel};
use tauri_plugin_dialog::DialogExt as _;

#[cfg(all(windows, debug_assertions))]
#[path = "commands/image_preview_timing.rs"]
mod image_preview_timing;

use crate::{
    conversation_runs::ConversationSource,
    desktop_dto::CODE_MODE_CAPABILITY,
    desktop_settings::{AsideSetting, SettingsStore},
    dto::{
        ActivityStatisticsDto, ActivityStatisticsInput, ArtifactContentDto, ArtifactReferenceDto,
        AsideDto, CancelRunInput, CommandErrorDto, CreateRunInput, GetRunDto, GetRunInput,
        InteractionDto, ListAsidesInput, ListRunsDto, ListRunsInput, ListSessionActivityDto,
        ListSessionActivityInput, RespondInteractionInput, RunDto, ThreadLifecycleDto,
        ThreadLifecycleInput, WatchEventDto, WatchRunInput,
    },
    run_list::Listing,
    space_search,
    state::{AppState, SelectedTargetLease, TargetConsentContext, TargetHandle},
};

const MAX_ATTACHMENT_BYTES: usize = 16 * 1_048_576;
const MAX_RENDERED_ARTIFACT_BYTES: usize = 1_048_576;

#[tauri::command(rename_all = "camelCase")]
pub(crate) async fn read_image_artifact(
    state: State<'_, AppState>,
    target_id: String,
    artifact_id: String,
    thumbnail: bool,
) -> Result<String, CommandErrorDto> {
    use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
    #[cfg(all(windows, debug_assertions))]
    let mut timing = image_preview_timing::Probe::begin(thumbnail);
    let target = target(&state, &target_id).await?;
    let _unary_slot = unary_slot(&target.target)?;
    #[cfg(all(windows, debug_assertions))]
    timing.advance(image_preview_timing::Phase::Download);
    let download = target
        .target
        .client
        .download_artifact(&artifact_id)
        .await
        .map_err(CommandErrorDto::from_api)?;
    #[cfg(all(windows, debug_assertions))]
    timing.advance(image_preview_timing::Phase::Validation);
    if download.artifact.size_bytes == 0
        || download.artifact.size_bytes > 16 * 1_048_576
        || !matches!(
            download.artifact.media_type.as_str(),
            "image/png" | "image/jpeg" | "image/webp"
        )
    {
        return Err(CommandErrorDto::invalid(
            "artifactId",
            "This artifact is not a supported image.",
        ));
    }
    #[cfg(all(windows, debug_assertions))]
    timing.advance(image_preview_timing::Phase::Preview);
    let bytes = tauri::async_runtime::spawn_blocking(move || {
        colossus_media::image_preview(
            &download.artifact.file_name,
            &download.artifact.media_type,
            &download.bytes,
            thumbnail,
        )
    })
    .await
    .map_err(|_| CommandErrorDto::invalid("artifactId", "Image preview is unavailable."))?
    .map_err(|_| CommandErrorDto::invalid("artifactId", "Image preview is unavailable."))?;
    #[cfg(all(windows, debug_assertions))]
    timing.advance(image_preview_timing::Phase::Encoding);
    let source = format!("data:image/png;base64,{}", BASE64.encode(bytes));
    #[cfg(all(windows, debug_assertions))]
    timing.advance(image_preview_timing::Phase::Complete);
    Ok(source)
}

#[tauri::command(rename_all = "camelCase")]
pub(crate) async fn choose_run_attachment(
    app: AppHandle,
    state: State<'_, AppState>,
    target_id: String,
) -> Result<Option<ArtifactReferenceDto>, CommandErrorDto> {
    let selected = app.dialog().file().blocking_pick_file();
    let Some(selected) = selected else {
        return Ok(None);
    };
    let path = selected.into_path().map_err(|_| {
        CommandErrorDto::invalid("attachment", "The selected attachment is unavailable.")
    })?;
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|name| !name.is_empty() && name.len() <= 255)
        .ok_or_else(|| CommandErrorDto::invalid("attachment", "The attachment name is invalid."))?
        .to_owned();
    let media_type = attachment_media_type(&path).ok_or_else(|| {
        CommandErrorDto::invalid(
            "attachment",
            "Supported attachments are PNG, JPEG, static WebP, UTF-8 text, and source code.",
        )
    })?;
    let file = File::open(&path).map_err(|_| {
        CommandErrorDto::invalid("attachment", "The selected attachment could not be opened.")
    })?;
    let metadata = file.metadata().map_err(|_| {
        CommandErrorDto::invalid("attachment", "The selected attachment is unavailable.")
    })?;
    if !metadata.is_file() || metadata.len() > MAX_ATTACHMENT_BYTES as u64 {
        return Err(CommandErrorDto::invalid(
            "attachment",
            "Attachments must be regular files no larger than 16 MiB.",
        ));
    }
    let capacity = usize::try_from(metadata.len()).map_err(|_| {
        CommandErrorDto::invalid(
            "attachment",
            "Attachments must be regular files no larger than 16 MiB.",
        )
    })?;
    let mut bytes = Vec::with_capacity(capacity);
    file.take((MAX_ATTACHMENT_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|_| CommandErrorDto::invalid("attachment", "The attachment could not be read."))?;
    if bytes.len() > MAX_ATTACHMENT_BYTES {
        return Err(CommandErrorDto::invalid(
            "attachment",
            "Attachments must be no larger than 16 MiB.",
        ));
    }
    if media_type.starts_with("image/") {
        colossus_media::validate_image_bytes(&file_name, Some(media_type), &bytes).map_err(
            |_| {
                CommandErrorDto::invalid(
                    "attachment",
                    "Images must be valid static PNG, JPEG, or WebP files within the image limits.",
                )
            },
        )?;
    } else if std::str::from_utf8(&bytes).is_err() {
        return Err(CommandErrorDto::invalid(
            "attachment",
            "Text attachments must contain bounded UTF-8 text.",
        ));
    }
    let idempotency_key = attachment_idempotency_key(&file_name, media_type, &bytes)?;
    let target = target(&state, &target_id).await?;
    let _unary_slot = unary_slot(&target.target)?;
    let artifact = target
        .target
        .client
        .upload_artifact(UploadArtifactRequest {
            file_name,
            media_type: media_type.into(),
            purpose: ArtifactPurpose::RunInput,
            bytes,
            idempotency_key,
        })
        .await
        .map_err(CommandErrorDto::from_api)?;
    Ok(Some(artifact.into()))
}

#[tauri::command(rename_all = "camelCase")]
pub(crate) async fn read_artifact_content(
    state: State<'_, AppState>,
    target_id: String,
    artifact_id: String,
) -> Result<ArtifactContentDto, CommandErrorDto> {
    let target = target(&state, &target_id).await?;
    let _unary_slot = unary_slot(&target.target)?;
    let download = target
        .target
        .client
        .download_artifact(&artifact_id)
        .await
        .map_err(CommandErrorDto::from_api)?;
    if download.bytes.len() > MAX_RENDERED_ARTIFACT_BYTES {
        return Err(CommandErrorDto::invalid(
            "artifactId",
            "This artifact is too large for the read-only preview.",
        ));
    }
    let text = String::from_utf8(download.bytes).map_err(|_| {
        CommandErrorDto::invalid(
            "artifactId",
            "This artifact does not contain previewable UTF-8 text.",
        )
    })?;
    Ok(ArtifactContentDto {
        artifact: download.artifact.into(),
        text,
    })
}

fn attachment_idempotency_key(
    file_name: &str,
    media_type: &str,
    bytes: &[u8],
) -> Result<IdempotencyKey, CommandErrorDto> {
    let mut digest = Sha256::new();
    digest.update(b"colossus-desktop-attachment-v1\0");
    digest.update(file_name.as_bytes());
    digest.update(b"\0");
    digest.update(media_type.as_bytes());
    digest.update(b"\0");
    digest.update(bytes);
    IdempotencyKey::new(format!(
        "desktop-attachment-{}",
        hex::encode(digest.finalize())
    ))
    .map_err(CommandErrorDto::from_api)
}

fn attachment_media_type(path: &Path) -> Option<&'static str> {
    match path
        .extension()
        .and_then(|extension| extension.to_str())
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("json") => Some("application/json"),
        Some("yaml" | "yml") => Some("application/yaml"),
        Some("toml") => Some("application/toml"),
        Some("xml") => Some("application/xml"),
        Some("png") => Some("image/png"),
        Some("jpg" | "jpeg") => Some("image/jpeg"),
        Some("webp") => Some("image/webp"),
        Some(
            "txt" | "md" | "rs" | "ts" | "tsx" | "js" | "jsx" | "py" | "go" | "java" | "c" | "h"
            | "cpp" | "hpp" | "cs" | "rb" | "php" | "sh" | "zsh" | "fish" | "css" | "scss" | "html"
            | "sql" | "graphql" | "proto",
        ) => Some("text/plain"),
        _ => None,
    }
}

#[cfg(test)]
mod attachment_tests {
    use super::attachment_idempotency_key;

    #[test]
    fn attachment_replay_identity_includes_safe_metadata_and_content() {
        let first =
            attachment_idempotency_key("first.md", "text/markdown", b"same").expect("first key");
        let replay =
            attachment_idempotency_key("first.md", "text/markdown", b"same").expect("replay key");
        let renamed =
            attachment_idempotency_key("second.md", "text/markdown", b"same").expect("renamed key");
        assert_eq!(first, replay);
        assert_ne!(first, renamed);
    }
}

#[tauri::command(rename_all = "camelCase")]
pub(crate) async fn create_run(
    state: State<'_, AppState>,
    target_id: String,
    request: CreateRunInput,
) -> Result<RunDto, CommandErrorDto> {
    let branch = request.branch_link();
    let thread_fork = request.is_thread_fork();
    let settings = SettingsStore::open_application()?.load()?;
    if branch.is_some() {
        require_selected_space(&settings, &target_id)?;
    }
    let target = target(&state, &target_id).await?;
    let request = prepare_run_request(&target.target.client, request).await?;
    let managed_run_creation = if matches!(
        target.target.consent,
        TargetConsentContext::ManagedLocal
    ) {
        let space = settings.space(&target_id).ok_or_else(|| {
            CommandErrorDto::invalid("targetId", "The managed Workspace is unknown.")
        })?;
        if space.configuration.accepted_global_revision < settings.global_configuration.revision {
            return Err(CommandErrorDto::busy(
                "This Workspace has a saved settings update. It will apply automatically when idle; check Settings if confirmation or a retry is needed.",
            ));
        }
        if state.configuration_draining_for(&target_id).await {
            return Err(CommandErrorDto::busy(
                "This Workspace is draining active work before applying configuration. Wait for the restart to finish.",
            ));
        }
        let guard = state.run_creation_guard_for(&target_id).await;
        if state.configuration_draining_for(&target_id).await {
            return Err(CommandErrorDto::busy(
                "This Workspace is draining active work before applying configuration. Wait for the restart to finish.",
            ));
        }
        Some(guard)
    } else {
        None
    };
    let _external_run_creation = if managed_run_creation.is_none() {
        Some(state.run_creation_guard().await)
    } else {
        None
    };
    let _unary_slot = unary_slot(&target.target)?;
    let source = if let Some(source_run_id) = branch.as_ref() {
        Some(
            target
                .target
                .client
                .get_run(GetRunRequest {
                    run_id: source_run_id.clone(),
                })
                .await
                .map_err(CommandErrorDto::from_api)?
                .run,
        )
    } else {
        None
    };
    let response = target
        .target
        .client
        .create_run(request)
        .await
        .map_err(CommandErrorDto::from_api)?;
    target
        .target
        .remember_primary_conversation(&response.run)
        .map_err(CommandErrorDto::from_api)?;
    state
        .bind_runs(&target, vec![response.run.run_id.clone()])
        .await;
    let run: RunDto = response.run.into();
    register_or_advance_aside(
        &target_id,
        if thread_fork { None } else { branch },
        source.as_ref(),
        &run,
    )?;
    index_released_runs(&target_id, std::slice::from_ref(&run));
    Ok(run)
}

async fn prepare_run_request(
    client: &Colossus,
    mut request: CreateRunInput,
) -> Result<CreateRunRequest, CommandErrorDto> {
    if request.has_leading_mention()
        && let Some(plugins) = client.plugins()
    {
        let available = plugins
            .list()
            .await
            .map_err(CommandErrorDto::from_api)?
            .into_iter()
            .filter(|plugin| plugin.available)
            .flat_map(|plugin| plugin.skills.into_iter().map(|skill| skill.id))
            .collect::<Vec<_>>();
        request.resolve_mentions(&available);
    }
    let request = request.into_sdk()?;
    if request
        .tool_interface
        .is_some_and(|interface| interface != colossus_sdk::ToolInterface::Direct)
        && !client.capabilities().contains(CODE_MODE_CAPABILITY)
    {
        return Err(CommandErrorDto::tool_interface_unavailable());
    }
    Ok(request)
}

#[tauri::command(rename_all = "camelCase")]
pub(crate) async fn get_run(
    state: State<'_, AppState>,
    target_id: String,
    request: GetRunInput,
) -> Result<GetRunDto, CommandErrorDto> {
    let proofs = crate::conversation_runs::ConversationProofs {
        discovery: request.discovery_proof.clone(),
        continuation: request.continuation_proof.clone(),
    };
    let request = request.into_sdk()?;
    let target = target(&state, &target_id).await?;
    let _unary_slot = unary_slot(&target.target)?;
    ensure_run_target(&state, &target, &request.run_id).await?;
    let verified = target
        .target
        .get_conversation_with_proofs(request, proofs)
        .await
        .map_err(CommandErrorDto::from_api)?;
    let read_only = !verified.source.can_control();
    let source = verified.source;
    let continuable = verified.continuable;
    let mut response = verified.response;
    let initial_prompt = if read_only {
        crate::conversation_runs::initial_prompt(verified.reader.as_ref(), &response.run).await
    } else {
        None
    };
    state
        .bind_runs(&target, vec![response.run.run_id.clone()])
        .await;
    for interaction in &mut response.pending_interactions {
        if read_only {
            interaction.respondable_by_caller = false;
        }
        if !read_only
            && let Some(resolved) = crate::remembered_approvals::apply_saved(
                &state,
                &target.target,
                &target_id,
                interaction,
            )
            .await
        {
            *interaction = resolved;
        }
    }
    response
        .pending_interactions
        .retain(|interaction| interaction.status == colossus_sdk::InteractionStatus::Pending);
    let mut run = conversation_dto(response.run, source, continuable);
    run.discovery_proof = verified.discovery_proof;
    index_released_runs(&target_id, std::slice::from_ref(&run));
    Ok(GetRunDto {
        initial_prompt,
        run,
        pending_interactions: response
            .pending_interactions
            .into_iter()
            .map(Into::into)
            .collect(),
    })
}

#[tauri::command(rename_all = "camelCase")]
pub(crate) async fn list_runs(
    state: State<'_, AppState>,
    target_id: String,
    request: ListRunsInput,
) -> Result<ListRunsDto, CommandErrorDto> {
    list_history(state, target_id, request, Listing::Runs).await
}

#[tauri::command(rename_all = "camelCase")]
pub(crate) async fn list_threads(
    state: State<'_, AppState>,
    target_id: String,
    request: ListRunsInput,
) -> Result<ListRunsDto, CommandErrorDto> {
    list_history(state, target_id, request, Listing::Threads).await
}

async fn list_history(
    state: State<'_, AppState>,
    target_id: String,
    request: ListRunsInput,
    listing: Listing,
) -> Result<ListRunsDto, CommandErrorDto> {
    let history_replacement = request.history_replacement;
    let mut request = request.into_sdk()?;
    if listing == Listing::Threads && request.session_id.is_some() {
        return Err(CommandErrorDto::invalid(
            "sessionId",
            "Thread discovery lists the Workspace.",
        ));
    }
    if let Some(page) = &mut request.page {
        page.page_size = listing.page_limit();
    }
    let target = target(&state, &target_id).await?;
    let _unary_slot = unary_slot(&target.target)?;
    let response = target
        .target
        .list_conversations(request, listing, history_replacement)
        .await
        .map_err(CommandErrorDto::from_api)?;
    state
        .bind_runs(
            &target,
            response.runs.iter().map(|run| run.run_id.clone()).collect(),
        )
        .await;
    let aside_sessions = aside_session_ids(&target_id);
    let runs = response
        .runs
        .into_iter()
        .map(|run| {
            let source = response.sources[&run.run_id];
            let continuable =
                source.can_control() || target.target.can_continue_conversation(&run.session_id);
            let proof = response.proofs.get(&run.run_id).cloned();
            let title_revision = run.title_revision;
            let mut run = conversation_dto(run, source, continuable);
            if response.listing == Listing::Threads {
                run.thread_title_revision = Some(title_revision);
                run.tool_interface = None;
            }
            run.discovery_proof = proof;
            run
        })
        .filter(|run: &RunDto| !aside_sessions.contains(&run.session_id))
        .collect::<Vec<_>>();
    index_released_runs(&target_id, &runs);
    Ok(ListRunsDto {
        runs,
        next_page_token: response.next_page_token.unwrap_or_default(),
    })
}

#[tauri::command(rename_all = "camelCase")]
pub(crate) async fn get_activity_statistics(
    state: State<'_, AppState>,
    target_id: String,
    request: ActivityStatisticsInput,
) -> Result<ActivityStatisticsDto, CommandErrorDto> {
    let discovery_proof = request.discovery_proof.clone();
    let request = request.into_sdk()?;
    let target = target(&state, &target_id).await?;
    let _unary_slot = unary_slot(&target.target)?;
    let result = if let Some(run_id) = request.source_run_id.as_deref() {
        let source =
            require_run_binding_with_proof(&state, &target, run_id, discovery_proof).await?;
        let reader = target
            .target
            .conversation_reader(source)
            .map_err(CommandErrorDto::from_api)?;
        reader.get_activity_statistics(request).await
    } else {
        if target.target.consent != TargetConsentContext::ManagedLocal {
            return Err(CommandErrorDto::invalid(
                "targetId",
                "Lifetime statistics require a Managed Local workspace.",
            ));
        }
        target.target.client.get_activity_statistics(request).await
    };
    result.map(Into::into).map_err(CommandErrorDto::from_api)
}

#[tauri::command(rename_all = "camelCase")]
pub(crate) async fn list_session_activity(
    state: State<'_, AppState>,
    target_id: String,
    request: ListSessionActivityInput,
) -> Result<ListSessionActivityDto, CommandErrorDto> {
    let discovery_proof = request.discovery_proof.clone();
    let request = request.into_sdk()?;
    let target = target(&state, &target_id).await?;
    let _unary_slot = unary_slot(&target.target)?;
    let source = require_run_binding_with_proof(
        &state,
        &target,
        &request.source_run_id,
        discovery_proof.clone(),
    )
    .await?;
    let reader = target
        .target
        .conversation_reader(source)
        .map_err(CommandErrorDto::from_api)?;
    let response = reader
        .list_session_activity(request)
        .await
        .map_err(CommandErrorDto::from_api)?;
    Ok(ListSessionActivityDto {
        activities: response.activities.into_iter().map(Into::into).collect(),
        next_page_token: response
            .page
            .map_or_else(String::new, |page| page.next_page_token),
        head_sequence: response.head_sequence,
        projected_through_sequence: response.projected_through_sequence,
        caught_up: response.caught_up,
    })
}

#[tauri::command(rename_all = "camelCase")]
pub(crate) async fn list_asides(
    state: State<'_, AppState>,
    target_id: String,
    request: ListAsidesInput,
) -> Result<Vec<AsideDto>, CommandErrorDto> {
    validate_aside_parent(&request.parent_session_id)?;
    let target = target(&state, &target_id).await?;
    let store = SettingsStore::open_application()?;
    let settings = store.load()?;
    require_selected_space(&settings, &target_id)?;
    let records = settings
        .asides
        .iter()
        .filter(|aside| {
            aside.space_id == target_id && aside.parent_session_id == request.parent_session_id
        })
        .take(32)
        .cloned()
        .collect::<Vec<_>>();
    let _unary_slot = unary_slot(&target.target)?;
    let mut asides = Vec::with_capacity(records.len());
    for record in records {
        ensure_run_target(&state, &target, &record.latest_run_id).await?;
        let verified = target
            .target
            .get_conversation(GetRunRequest {
                run_id: record.latest_run_id,
            })
            .await
            .map_err(CommandErrorDto::from_api)?;
        state
            .bind_runs(&target, vec![verified.response.run.run_id.clone()])
            .await;
        asides.push(AsideDto {
            parent_session_id: record.parent_session_id,
            source_run_id: record.source_run_id,
            created_at: record.created_at,
            closed: record.closed,
            run: conversation_dto(verified.response.run, verified.source, verified.continuable),
        });
    }
    asides.sort_by(|left, right| right.created_at.cmp(&left.created_at));
    Ok(asides)
}

fn validate_aside_parent(parent_session_id: &str) -> Result<(), CommandErrorDto> {
    if parent_session_id.is_empty() || parent_session_id.len() > 128 {
        return Err(CommandErrorDto::invalid(
            "parentSessionId",
            "The parent thread is invalid.",
        ));
    }
    Ok(())
}

fn require_selected_space(
    settings: &crate::desktop_settings::DesktopSettings,
    target_id: &str,
) -> Result<(), CommandErrorDto> {
    if settings.selected_space_id.as_deref() == Some(target_id)
        && settings
            .spaces
            .iter()
            .any(|space| space.id == target_id && !space.archived)
    {
        Ok(())
    } else {
        Err(CommandErrorDto::local_sanitized(
            "space_not_selected",
            "Select this Workspace before using its Asides.",
            true,
        ))
    }
}

fn aside_session_ids(target_id: &str) -> std::collections::HashSet<String> {
    SettingsStore::open_application()
        .and_then(|store| store.load())
        .map(|settings| {
            settings
                .asides
                .into_iter()
                .filter(|aside| aside.space_id == target_id)
                .map(|aside| aside.session_id)
                .collect()
        })
        .unwrap_or_default()
}

fn register_or_advance_aside(
    target_id: &str,
    branch: Option<String>,
    source: Option<&colossus_sdk::Run>,
    run: &RunDto,
) -> Result<bool, CommandErrorDto> {
    let store = SettingsStore::open_application()?;
    let mut settings = store.load()?;
    if let Some(existing) = settings
        .asides
        .iter_mut()
        .find(|aside| aside.space_id == target_id && aside.session_id == run.session_id)
    {
        existing.latest_run_id.clone_from(&run.run_id);
        existing.closed = false;
        store.save(&settings)?;
        return Ok(true);
    }
    let Some(source_run_id) = branch else {
        return Ok(false);
    };
    require_selected_space(&settings, target_id)?;
    let source = source.ok_or_else(|| {
        CommandErrorDto::local_sanitized(
            "aside_source_unavailable",
            "The parent thread is unavailable for this Aside.",
            false,
        )
    })?;
    if settings.asides.len() >= 256 {
        return Err(CommandErrorDto::busy(
            "This Desktop has reached the Aside history limit. Archive older work first.",
        ));
    }
    settings.asides.push(AsideSetting {
        space_id: target_id.into(),
        parent_session_id: source.session_id.clone(),
        source_run_id,
        session_id: run.session_id.clone(),
        latest_run_id: run.run_id.clone(),
        created_at: run.created_at.clone(),
        closed: false,
    });
    store.save(&settings)?;
    Ok(true)
}

fn require_desktop_control(source: ConversationSource) -> Result<(), CommandErrorDto> {
    if !source.can_control() {
        return Err(CommandErrorDto::local_sanitized(
            "permission_denied",
            "Desktop could not verify ownership of this run. Reopen it to refresh access, or use its owning application to control it.",
            false,
        ));
    }
    Ok(())
}

fn conversation_dto(
    run: colossus_sdk::Run,
    source: ConversationSource,
    continuable: bool,
) -> RunDto {
    let mut dto: RunDto = run.into();
    dto.controllable = source.can_control();
    dto.continuable = continuable;
    dto
}

fn index_released_runs(target_id: &str, runs: &[RunDto]) {
    if runs.is_empty() {
        return;
    }
    let Ok(store) = SettingsStore::open_application() else {
        return;
    };
    let Ok(settings) = store.load() else {
        return;
    };
    let _ = space_search::index_runs(&settings, target_id, runs);
}

#[tauri::command(rename_all = "camelCase")]
pub(crate) async fn watch_run(
    state: State<'_, AppState>,
    target_id: String,
    request: WatchRunInput,
    on_event: Channel<WatchEventDto>,
) -> Result<(), CommandErrorDto> {
    let discovery_proof = request.discovery_proof.clone();
    let request = request.into_sdk()?;
    let run_id = request.run_id.clone();
    let target = target(&state, &target_id).await?;
    let source = {
        let _unary_slot = unary_slot(&target.target)?;
        require_run_binding_with_proof(&state, &target, &run_id, discovery_proof.clone()).await?
    };
    let _watch_slot = target.target.try_watch_slot().ok_or_else(|| {
        CommandErrorDto::busy("The desktop watch limit is active. Close another run and retry.")
    })?;
    let epoch = target.epoch();
    let mut selection = state.subscribe_selection();
    let read_only = !source.can_control();
    let mut updates = if source.uses_connector() {
        target.target.client.watch_connector_run(request).await
    } else {
        target.target.client.watch_run(request).await
    }
    .map_err(CommandErrorDto::from_api)?;
    drop(target);

    loop {
        tokio::select! {
            changed = selection.changed() => {
                if changed.is_err() || !state.selection_is_current(&target_id, epoch) {
                    let error = target_selection_changed();
                    let _ = on_event.send(WatchEventDto::Error {
                        error: error.clone(),
                    });
                    return Err(error);
                }
            }
            item = updates.next_update() => {
                if !state.selection_is_current(&target_id, epoch) {
                    let error = target_selection_changed();
                    let _ = on_event.send(WatchEventDto::Error {
                        error: error.clone(),
                    });
                    return Err(error);
                }
                match item {
                    Some(Ok(mut update)) => {
                        if read_only && let colossus_sdk::RunUpdateKind::Interaction(interaction) = &mut update.update {
                            interaction.respondable_by_caller = false;
                        }
                        if !read_only && let colossus_sdk::RunUpdateKind::Interaction(interaction) = &mut update.update
                            && let Ok(selected) = crate::commands::target(&state, &target_id).await
                            && selected.epoch() == epoch
                            && let Some(resolved) = crate::remembered_approvals::apply_saved(
                                &state, &selected.target, &target_id, interaction,
                            ).await {
                            *interaction = resolved;
                        }
                        send_event(&on_event, WatchEventDto::Update { update: Box::new(update.into()) })?;
                    },
                    Some(Err(error)) => {
                        let error = CommandErrorDto::from_api(error);
                        let _ = on_event.send(WatchEventDto::Error {
                            error: error.clone(),
                        });
                        return Err(error);
                    }
                    None => break,
                }
            }
        }
    }

    if !state.selection_is_current(&target_id, epoch) {
        let error = target_selection_changed();
        let _ = on_event.send(WatchEventDto::Error {
            error: error.clone(),
        });
        return Err(error);
    }
    send_event(&on_event, WatchEventDto::Complete { run_id })
}

#[tauri::command(rename_all = "camelCase")]
pub(crate) async fn cancel_run(
    state: State<'_, AppState>,
    target_id: String,
    request: CancelRunInput,
) -> Result<RunDto, CommandErrorDto> {
    let discovery_proof = request.discovery_proof.clone();
    let request = request.into_sdk()?;
    let run_id = request.run_id.clone();
    let target = target(&state, &target_id).await?;
    let _unary_slot = unary_slot(&target.target)?;
    let source =
        require_run_binding_with_proof(&state, &target, &run_id, discovery_proof.clone()).await?;
    require_desktop_control(source)?;
    let response = target
        .target
        .client
        .cancel_run(request)
        .await
        .map_err(CommandErrorDto::from_api)?;
    target
        .target
        .remember_primary_conversation(&response.run)
        .map_err(CommandErrorDto::from_api)?;
    state
        .bind_runs(&target, vec![response.run.run_id.clone()])
        .await;
    Ok(response.run.into())
}

#[tauri::command(rename_all = "camelCase")]
pub(crate) async fn archive_thread(
    state: State<'_, AppState>,
    target_id: String,
    request: ThreadLifecycleInput,
) -> Result<ThreadLifecycleDto, CommandErrorDto> {
    let discovery_proof = request.discovery_proof.clone();
    let request = request.into_archive_sdk()?;
    let target = target(&state, &target_id).await?;
    let _unary_slot = unary_slot(&target.target)?;
    let source =
        require_run_binding_with_proof(&state, &target, &request.run_id, discovery_proof.clone())
            .await?;
    require_desktop_control(source)?;
    let lifecycle = target
        .target
        .client
        .archive_thread(request)
        .await
        .map_err(CommandErrorDto::from_api)?;
    set_indexed_thread_archived(&target_id, &lifecycle.session_id, true);
    set_aside_closed(&target_id, &lifecycle.session_id, true)?;
    Ok(ThreadLifecycleDto {
        session_id: lifecycle.session_id,
        archived: lifecycle.archived,
    })
}

#[tauri::command(rename_all = "camelCase")]
pub(crate) async fn restore_thread(
    state: State<'_, AppState>,
    target_id: String,
    request: ThreadLifecycleInput,
) -> Result<ThreadLifecycleDto, CommandErrorDto> {
    let discovery_proof = request.discovery_proof.clone();
    let request = request.into_restore_sdk()?;
    let target = target(&state, &target_id).await?;
    let _unary_slot = unary_slot(&target.target)?;
    let source =
        require_run_binding_with_proof(&state, &target, &request.run_id, discovery_proof.clone())
            .await?;
    require_desktop_control(source)?;
    let lifecycle = target
        .target
        .client
        .restore_thread(request)
        .await
        .map_err(CommandErrorDto::from_api)?;
    set_indexed_thread_archived(&target_id, &lifecycle.session_id, false);
    set_aside_closed(&target_id, &lifecycle.session_id, false)?;
    Ok(ThreadLifecycleDto {
        session_id: lifecycle.session_id,
        archived: lifecycle.archived,
    })
}

fn set_aside_closed(
    target_id: &str,
    session_id: &str,
    closed: bool,
) -> Result<(), CommandErrorDto> {
    let store = SettingsStore::open_application()?;
    let mut settings = store.load()?;
    if let Some(aside) = settings
        .asides
        .iter_mut()
        .find(|aside| aside.space_id == target_id && aside.session_id == session_id)
    {
        aside.closed = closed;
        store.save(&settings)?;
    }
    Ok(())
}

fn set_indexed_thread_archived(target_id: &str, session_id: &str, archived: bool) {
    let Ok(store) = SettingsStore::open_application() else {
        return;
    };
    let Ok(settings) = store.load() else {
        return;
    };
    let _ = space_search::set_thread_archived(&settings, target_id, session_id, archived);
}

#[tauri::command(rename_all = "camelCase")]
pub(crate) async fn respond_interaction(
    app: AppHandle,
    state: State<'_, AppState>,
    target_id: String,
    request: RespondInteractionInput,
) -> Result<InteractionDto, CommandErrorDto> {
    let discovery_proof = request.discovery_proof.clone();
    let mut request = request.into_sdk()?;
    let target = target(&state, &target_id).await?;
    let _unary_slot = unary_slot(&target.target)?;
    let source =
        require_run_binding_with_proof(&state, &target, &request.run_id, discovery_proof.clone())
            .await?;
    require_desktop_control(source)?;
    let target_epoch = target.epoch();
    let handle = target.target.clone();
    // Do not hold a selection read lease while the operator reviews a command.
    drop(target);
    let is_allow = matches!(
        &request.response,
        InteractionAnswer::Approval { approved: true, .. }
    );
    let _approval_guard = if is_allow {
        Some(
            state
                .try_approval_guard()
                .ok_or_else(|| CommandErrorDto::busy("Another approval review is already open."))?,
        )
    } else {
        None
    };
    let mut remembered = None;
    let mut settings_guard = None;
    if is_allow {
        let review =
            confirm_effect_approval(&app, &state, &handle, &target_id, target_epoch, &request)
                .await?;
        if let InteractionAnswer::Approval { approved, .. } = &mut request.response {
            *approved = review.choice != crate::command_review::ApprovalChoice::Deny;
        }
        if review.choice == crate::command_review::ApprovalChoice::AlwaysAllow {
            // Serialize the final configuration check, one-use answer, and saving
            // consent with settings edits. Never rebind old consent to new settings.
            settings_guard = Some(crate::desktop_commands::connect_guard(&state)?);
            let store = SettingsStore::open_application()?;
            let rule = crate::remembered_approvals::revalidate_reviewed_allowance(
                &store.load()?,
                &target_id,
                &review.approval,
                review.allowance.as_ref(),
            )?;
            remembered = Some((store, rule));
        }
    }
    let target = crate::commands::target(&state, &target_id).await?;
    if target.epoch() != target_epoch {
        return Err(CommandErrorDto::invalid(
            "approval",
            "The selected target changed during approval. Refresh the run.",
        ));
    }
    ensure_run_target(&state, &target, &request.run_id).await?;
    require_desktop_control(source)?;
    state.bind_runs(&target, vec![request.run_id.clone()]).await;
    let response = target
        .target
        .client
        .respond_interaction(request)
        .await
        .map_err(CommandErrorDto::from_api)?;
    if let Some((store, rule)) = remembered {
        crate::remembered_approvals::remember(&store, rule).map_err(|_| CommandErrorDto::local_sanitized(
            "remember_approval", "The command was approved once, but its Always allow preference could not be saved.", false,
        ))?;
    }
    drop(settings_guard);
    Ok(response.interaction.into())
}

struct ReviewedCommandApproval {
    choice: crate::command_review::ApprovalChoice,
    approval: ApprovalInteraction,
    allowance: Option<crate::remembered_approvals::CommandAllowance>,
}

async fn confirm_effect_approval(
    app: &AppHandle,
    state: &AppState,
    target: &TargetHandle,
    target_id: &str,
    epoch: u64,
    request: &colossus_sdk::RespondInteractionRequest,
) -> Result<ReviewedCommandApproval, CommandErrorDto> {
    let approval = crate::command_review::pending_approval(target, request).await?;
    let allowance = (target.consent == crate::state::TargetConsentContext::ManagedLocal)
        .then(|| {
            SettingsStore::open_application()
                .and_then(|store| store.load())
                .ok()
        })
        .flatten()
        .and_then(|settings| {
            crate::remembered_approvals::allowance(&settings, target_id, &approval)
        });
    let (window, choice) =
        crate::command_review::review_command(app, target, target_id, epoch, request, &approval)
            .await?;
    if choice != crate::command_review::ApprovalChoice::Deny {
        crate::command_review::revalidate_after_lookup(
            crate::command_review::pending_approval(target, request),
            &approval,
            || state.selection_is_current(target_id, epoch) && window.is_current(),
        )
        .await?;
    }
    Ok(ReviewedCommandApproval {
        choice,
        approval,
        allowance,
    })
}

pub(crate) fn native_dialog_field(
    value: &str,
    max_bytes: usize,
) -> Result<String, CommandErrorDto> {
    if value.trim().is_empty()
        || value.len() > max_bytes
        || value.chars().any(|character| {
            (character.is_control() && !character.is_whitespace())
                || is_directional_control(character)
        })
    {
        return Err(CommandErrorDto::local_sanitized(
            "approval_display",
            "The approval details could not be displayed safely.",
            false,
        ));
    }
    Ok(value.split_whitespace().collect::<Vec<_>>().join(" "))
}

pub(crate) fn target_consent_description(
    consent: &TargetConsentContext,
) -> Result<String, CommandErrorDto> {
    match consent {
        TargetConsentContext::ManagedLocal => Ok("Target: Managed Local on this device".into()),
        TargetConsentContext::External {
            label,
            instance_id,
            certificate_sha256,
        } if crate::desktop_settings::valid_external_label(label)
            && uuid::Uuid::parse_str(instance_id).is_ok_and(|value| !value.is_nil())
            && certificate_sha256.len() == 64
            && certificate_sha256
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit()) =>
        {
            Ok(format!(
                "Target: External daemon {label}\nInstance: {instance_id}\nCertificate SHA-256: {}",
                certificate_sha256.to_ascii_lowercase()
            ))
        }
        TargetConsentContext::External { .. } => Err(CommandErrorDto::local_sanitized(
            "approval_display",
            "The approval target could not be displayed safely.",
            false,
        )),
    }
}

fn is_directional_control(character: char) -> bool {
    matches!(
        character,
        '\u{061c}'
            | '\u{200e}'
            | '\u{200f}'
            | '\u{202a}'..='\u{202e}'
            | '\u{2066}'..='\u{2069}'
    )
}

pub(crate) async fn target<'a>(
    state: &'a AppState,
    target_id: &str,
) -> Result<SelectedTargetLease<'a>, CommandErrorDto> {
    if target_id.is_empty() || target_id.len() > 128 {
        return Err(CommandErrorDto::invalid(
            "targetId",
            "The runtime target is invalid.",
        ));
    }
    state.selected_target(target_id).await.ok_or_else(|| {
        CommandErrorDto::local_sanitized(
            "target_not_selected",
            "Select this runtime target in Work before using it.",
            true,
        )
    })
}

pub(crate) async fn ensure_run_target(
    state: &AppState,
    target: &SelectedTargetLease<'_>,
    run_id: &str,
) -> Result<bool, CommandErrorDto> {
    match state.run_binding_target(run_id).await {
        Some(binding) if AppState::binding_matches_target(target, &binding) => Ok(true),
        Some(_) => Err(CommandErrorDto::invalid(
            "runId",
            "Open this run from its current runtime target.",
        )),
        None => Ok(false),
    }
}

#[cfg(test)]
pub(crate) async fn require_run_binding(
    state: &AppState,
    target: &SelectedTargetLease<'_>,
    run_id: &str,
) -> Result<ConversationSource, CommandErrorDto> {
    require_run_binding_with_proof(state, target, run_id, None).await
}

pub(crate) async fn require_run_binding_with_proof(
    state: &AppState,
    target: &SelectedTargetLease<'_>,
    run_id: &str,
    discovery_proof: Option<String>,
) -> Result<ConversationSource, CommandErrorDto> {
    if discovery_proof
        .as_ref()
        .is_some_and(|proof| proof.len() > 4096)
    {
        return Err(CommandErrorDto::invalid(
            "discoveryProof",
            "The conversation receipt is oversized. Reload history.",
        ));
    }
    if ensure_run_target(state, target, run_id).await?
        && let Some(source) = target.target.conversation_source(run_id)
    {
        return Ok(source);
    }
    // Discovery metadata can expire while the row or active run remains open.
    // Revalidate only against this immutable native-selected target lease.
    let verified = target
        .target
        .get_conversation_with_proofs(
            GetRunRequest {
                run_id: run_id.to_owned(),
            },
            crate::conversation_runs::ConversationProofs {
                discovery: discovery_proof,
                continuation: None,
            },
        )
        .await
        .map_err(CommandErrorDto::from_api)?;
    state
        .bind_runs(target, vec![verified.response.run.run_id])
        .await;
    Ok(verified.source)
}

fn target_selection_changed() -> CommandErrorDto {
    CommandErrorDto::local_sanitized(
        "target_selection_changed",
        "The selected runtime changed. Open the run from the current target to continue.",
        true,
    )
}

pub(crate) fn unary_slot(
    target: &TargetHandle,
) -> Result<tokio::sync::OwnedSemaphorePermit, CommandErrorDto> {
    target.try_unary_slot().ok_or_else(|| {
        CommandErrorDto::busy("The desktop request limit is active. Wait and retry.")
    })
}

fn send_event(
    channel: &Channel<WatchEventDto>,
    event: WatchEventDto,
) -> Result<(), CommandErrorDto> {
    channel
        .send(event)
        .map_err(|_| CommandErrorDto::stream_delivery())
}

#[tauri::command(rename_all = "camelCase")]
pub(crate) async fn list_agent_participants(
    state: State<'_, AppState>,
    target_id: String,
    root_run_id: String,
) -> Result<Vec<colossus_sdk::AgentParticipant>, CommandErrorDto> {
    let target = target(&state, &target_id).await?;
    let _unary_slot = unary_slot(&target.target)?;
    inbox_read(|| {
        target
            .target
            .client
            .list_agent_participants(colossus_sdk::ListAgentParticipantsRequest {
                root_run_id: root_run_id.clone(),
            })
    })
    .await
    .map_err(CommandErrorDto::from_api)
}
#[tauri::command(rename_all = "camelCase")]
pub(crate) async fn list_agent_messages(
    state: State<'_, AppState>,
    target_id: String,
    participant_id: String,
    after_sequence: u64,
) -> Result<colossus_sdk::AgentMessagePage, CommandErrorDto> {
    let target = target(&state, &target_id).await?;
    let _unary_slot = unary_slot(&target.target)?;
    inbox_read(|| {
        target
            .target
            .client
            .list_agent_messages(colossus_sdk::ListAgentMessagesRequest {
                participant_id: participant_id.clone(),
                after_sequence,
                limit: 16,
            })
    })
    .await
    .map_err(CommandErrorDto::from_api)
}

async fn inbox_read<T: Send, F, Fut>(read: F) -> colossus_sdk::ApiResult<T>
where
    F: Fn() -> Fut + Send,
    Fut: std::future::Future<Output = colossus_sdk::ApiResult<T>> + Send,
{
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            match read().await {
                Err(error)
                    if error.code == colossus_sdk::ApiErrorCode::ResourceExhausted
                        && error.reason == colossus_sdk::ApiErrorReason::CapacityExceeded
                        && error.retryable =>
                {
                    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
                }
                result => return result,
            }
        }
    })
    .await
    .unwrap_or_else(|_| {
        Err(colossus_sdk::ApiError::resource_exhausted(
            colossus_sdk::ApiErrorReason::CapacityExceeded,
            "Inbox read admission timed out",
        ))
    })
}
