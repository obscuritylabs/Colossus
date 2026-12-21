use super::*;
use colossus_contracts::{
    ProviderContinuation, ProviderContinuationPlan, ReasoningEffort, ReplaySetupChange,
};
use colossus_ports::{ProviderContinuationRequest, ProviderReplayToolScope};
use colossus_provider::{ProviderFeature, ProviderFeatureRejection};

fn fingerprint(value: &(impl Serialize + ?Sized)) -> Result<String, ModelProviderError> {
    serde_json::to_vec(value)
        .map(|bytes| hex::encode(Sha256::digest(bytes)))
        .map_err(|_| ModelProviderError::Configuration("unable to bind provider state".into()))
}

fn replay_route_changed(
    state: &ProviderContinuation,
    requested_interface: Option<colossus_contracts::ToolInterface>,
) -> ModelProviderError {
    ModelProviderError::ReplaySetupChanged(ReplaySetupChange {
        saved_interface: state
            .replay_request
            .as_ref()
            .and_then(|saved| colossus_agent::saved_tool_interface(&saved.tools)),
        requested_interface,
        route_changed: true,
        tools_changed: false,
        saved_interface_unavailable: false,
    })
}

pub(super) fn projection_prefix_changed(
    source_count: usize,
    canonical: &[ModelMessage],
    projected: &[ModelMessage],
    image_inputs: bool,
) -> bool {
    projected.len() != canonical.len()
        || canonical.get(..source_count).is_none_or(|source| {
            projected.get(..source_count).is_none_or(|prefix| {
                let mut source = source.to_vec();
                if !image_inputs {
                    colossus_tools::omit_unsupported_model_tool_images(&mut source);
                }
                colossus_tools::project_model_tool_observations(&source) != prefix
            })
        })
}

impl GatewayModelProvider {
    pub(super) fn plan(
        &self,
        role: &str,
        request: &ModelRequest,
        context: &ExecutionContext,
        options: &colossus_contracts::WorkflowAgentOptions,
    ) -> Result<Option<ProviderContinuationPlan>, ModelProviderError> {
        let resolved = self.resolve_workflow_model(role, options)?;
        let route = self.route_with_options(role, options)?;
        if !self.providers.server_compaction_enabled(&resolved)
            && resolved.provider().profile().kind
                != colossus_provider::ProviderKind::AnthropicMessages
        {
            return Ok(None);
        }
        let Some(session_id) = &context.session_id else {
            return Ok(None);
        };
        let canonical = self
            .sessions
            .list_messages(session_id)
            .map_err(|e| ModelProviderError::Failed(e.to_string()))?
            .into_iter()
            .map(|record| record.message)
            .collect::<Vec<_>>();
        // Transient recovery prompts have no durable watermark, so use local context.
        let mut projection_source = canonical.clone();
        if !route.capabilities.image_inputs {
            colossus_tools::omit_unsupported_model_tool_images(&mut projection_source);
        }
        let projected = colossus_tools::project_model_tool_observations(&projection_source);
        if projected != request.messages
            && colossus_tools::project_model_tool_observations_preserving_current_turn(
                &projection_source,
            ) != request.messages
            && !(resolved.provider().profile().kind
                == colossus_provider::ProviderKind::AnthropicMessages
                && (request.messages.starts_with(&projected)
                    || request.messages.starts_with(
                        &colossus_tools::project_model_tool_observations_preserving_current_turn(
                            &projection_source,
                        ),
                    )))
        {
            return Ok(None);
        }
        let binding = fingerprint(&(
            resolved.provider().profile().kind.as_str(),
            &resolved.provider().profile().base_url,
            &resolved.provider().profile().name,
            &resolved.provider().profile().credential_reference,
            &route.model,
            &request.instructions,
            &request.tools,
            route.reasoning_effort,
        ))?;
        let snapshot_epoch = self
            .snapshots
            .activation_epoch(session_id)
            .map_err(|e| ModelProviderError::Failed(e.to_string()))?;
        let mut previous = self.continuations.load(session_id).map_err(|_| {
            ModelProviderError::Failed("unable to load protected Responses state".into())
        })?;
        // Encrypted Responses compaction may contain observations superseded by
        // a later read. Retire that opaque prefix rather than reintroducing it.
        if previous.as_ref().is_some_and(|state| {
            !state.view.replay
                && projection_prefix_changed(
                    state.plan.source_count,
                    &canonical,
                    &projected,
                    route.capabilities.image_inputs,
                )
        }) {
            self.continuations.clear(session_id, context).map_err(|_| {
                ModelProviderError::Failed("unable to retire superseded Responses state".into())
            })?;
            previous = None;
        }
        let selected = previous
            .filter(|state| {
                state.view.replay
                    == (resolved.provider().profile().kind
                        == colossus_provider::ProviderKind::AnthropicMessages)
                    && state.plan.binding == binding
                    && state.plan.snapshot_epoch == snapshot_epoch
                    && state.view.covered_count <= canonical.len()
                    && fingerprint(&canonical[..state.view.covered_count])
                        .is_ok_and(|hash| hash == state.settled_hash)
            })
            .map(|state| state.view);
        Ok(Some(ProviderContinuationPlan {
            session_id: session_id.clone(),
            binding,
            // Exact no-preparer binding. A context service replaces this with
            // the digest of its actual decision/memory binding messages.
            context_binding_hash: fingerprint(&Vec::<ModelMessage>::new())?,
            source_count: canonical.len(),
            source_hash: fingerprint(&canonical)?,
            snapshot_epoch,
            selected,
        }))
    }

    pub(super) fn bind_committed_peer_messages(
        &self,
        plan: &mut ProviderContinuationPlan,
        included: &[ModelMessage],
    ) -> Result<(), ModelProviderError> {
        // The request was prepared before the atomic inbox commit. Bind only
        // that exact suffix, excluding transient local repair messages.
        let canonical = self
            .sessions
            .list_messages(&plan.session_id)
            .map_err(|error| ModelProviderError::Failed(error.to_string()))?
            .into_iter()
            .map(|record| record.message)
            .collect::<Vec<_>>();
        if included.is_empty()
            || included
                .iter()
                .any(|message| message.agent_message_origin.is_none())
            || canonical.get(plan.source_count..) != Some(included)
            || fingerprint(&canonical[..plan.source_count])? != plan.source_hash
        {
            return Err(ModelProviderError::Configuration(
                "canonical peer input changed during provider preparation".into(),
            ));
        }
        plan.source_hash = fingerprint(&canonical)?;
        plan.source_count = canonical.len();
        Ok(())
    }

    pub(super) fn remember_candidate(
        &self,
        session: Option<&str>,
        run_id: Option<&str>,
        id: Option<String>,
    ) -> Result<(), ModelProviderError> {
        let Some(session) = session else {
            return Ok(());
        };
        let mut pending = self
            .pending
            .lock()
            .map_err(|_| ModelProviderError::Failed("provider state lock poisoned".into()))?;
        let owner = (session.to_owned(), run_id.map(str::to_owned));
        if pending
            .keys()
            .any(|(prior_session, prior_run)| prior_session == session && *prior_run != owner.1)
        {
            return Err(ModelProviderError::Configuration(
                "provider candidate belongs to another active run".into(),
            ));
        }
        if let Some(old) = pending.remove(&owner) {
            let _ = self.continuations.take_staged(&old);
        }
        if let Some(id) = id {
            if pending.len() >= 64 {
                return Err(ModelProviderError::Configuration(
                    "too many active provider continuation candidates".into(),
                ));
            }
            pending.insert(owner, id);
        }
        Ok(())
    }

    fn route_binding(
        &self,
        resolved: &colossus_provider::ResolvedModel,
        effort: Option<ReasoningEffort>,
    ) -> Result<String, ModelProviderError> {
        let profile = resolved.provider().profile();
        fingerprint(&(
            profile.kind.as_str(),
            &profile.base_url,
            &profile.name,
            &profile.credential_reference,
            &resolved.route().model,
            effort,
            resolved.route().capabilities.image_inputs,
        ))
    }

    fn request_binding(
        &self,
        resolved: &colossus_provider::ResolvedModel,
        effort: Option<ReasoningEffort>,
        request: &ModelRequest,
    ) -> Result<String, ModelProviderError> {
        let profile = resolved.provider().profile();
        fingerprint(&(
            profile.kind.as_str(),
            &profile.base_url,
            &profile.name,
            &profile.credential_reference,
            &resolved.route().model,
            &request.instructions,
            &request.tools,
            effort,
        ))
    }

    pub(super) fn remember_released_candidate(
        &self,
        context: &ExecutionContext,
        id: Option<String>,
        request: &ModelRequest,
        resolved: &colossus_provider::ResolvedModel,
        effort: Option<ReasoningEffort>,
    ) -> Result<(), ModelProviderError> {
        let session = context.session_id.as_deref();
        let run_id = context.run_id.as_deref();
        if let (Some(session), Some(id)) = (session, id.as_deref()) {
            if let Some(mut state) = self.continuations.take_staged(id).map_err(|_| {
                ModelProviderError::Failed("unable to adopt released provider state".into())
            })? {
                if state.plan.session_id != session {
                    return Err(ModelProviderError::Configuration(
                        "provider candidate belongs to another session".into(),
                    ));
                }
                if state.view.replay {
                    if matches!(request.tools.as_slice(), [cell] if cell.name == colossus_tools::CODE_EXEC)
                    {
                        state.replay_child_tools = Some(context.offered_tools.clone());
                    }
                    state.replay_request = Some(request.clone());
                    state.route_binding = self.route_binding(resolved, effort)?;
                }
                self.continuations.stage(state).map_err(|_| {
                    ModelProviderError::Failed(
                        "unable to retain bounded released provider state".into(),
                    )
                })?;
            } else {
                return Err(ModelProviderError::Failed(
                    "released provider candidate unavailable".into(),
                ));
            }
        }
        self.remember_candidate(session, run_id, id)
    }

    pub(super) fn continuation_request(
        &self,
        role: &str,
        request: &ModelRequest,
        context: &ExecutionContext,
        options: &colossus_contracts::WorkflowAgentOptions,
        allow_tool_evidence: bool,
        tool_scope: Option<ProviderReplayToolScope<'_>>,
    ) -> Result<Option<ProviderContinuationRequest>, ModelProviderError> {
        let resolved = self.resolve_workflow_model(role, options)?;
        if resolved.provider().profile().kind != colossus_provider::ProviderKind::AnthropicMessages
        {
            if let Some(session) = &context.session_id {
                let state = self
                    .continuations
                    .load(session)
                    .map_err(|_| {
                        ModelProviderError::Failed(
                            "unable to inspect required provider replay".into(),
                        )
                    })?
                    .or(self.continuations.retired_replay(session).map_err(|_| {
                        ModelProviderError::Failed(
                            "unable to inspect retired provider replay".into(),
                        )
                    })?);
                if let Some(state) = state.filter(|state| state.view.replay)
                    && self
                        .sessions
                        .list_messages(session)
                        .map_err(|error| ModelProviderError::Failed(error.to_string()))?
                        .iter()
                        .rev()
                        .find(|record| record.message.role == ModelMessageRole::Assistant)
                        .is_some_and(|record| !record.message.tool_calls.is_empty())
                {
                    return Err(replay_route_changed(
                        &state,
                        tool_scope.map(|scope| scope.interface),
                    ));
                }
            }
            return Ok(None);
        }
        let Some(session) = &context.session_id else {
            return Ok(None);
        };
        let canonical = self
            .sessions
            .list_messages(session)
            .map_err(|error| ModelProviderError::Failed(error.to_string()))?
            .into_iter()
            .map(|record| record.message)
            .collect::<Vec<_>>();
        let Some(assistant) = canonical
            .iter()
            .rev()
            .find(|message| message.role == ModelMessageRole::Assistant)
            .filter(|message| !message.tool_calls.is_empty())
        else {
            return Ok(None);
        };
        if !request.messages.starts_with(&canonical) {
            return Err(ModelProviderError::Configuration(
                "Messages recovery input does not extend canonical session history".into(),
            ));
        }
        if self
            .sessions
            .pending_tool_turn(session)
            .map_err(|error| ModelProviderError::Failed(error.to_string()))?
            .is_some()
        {
            return Err(ModelProviderError::Configuration(
                "Messages recovery requires reconciliation of its pending tool effects".into(),
            ));
        }
        let current = self.continuations.load(session).map_err(|_| {
            ModelProviderError::Failed("unable to load protected Messages replay".into())
        })?;
        let retired = current.is_none();
        let state = match current {
            Some(state) => Some(state),
            None => self.continuations.retired_replay(session).map_err(|_| {
                ModelProviderError::Failed("unable to inspect retired Messages replay".into())
            })?,
        };
        if state.is_none()
            && self.keyless
            && allow_tool_evidence
            // A delegated job may only recover after the binding checks below.
            && context.subagent_id.is_none()
            && validate_model_transcript(&canonical).is_ok()
        {
            return Ok(Some(ProviderContinuationRequest::ToolEvidence));
        }
        let Some(state) = state.filter(|state| state.view.replay) else {
            return Err(ModelProviderError::Configuration("Messages continuation has no recoverable private replay; its tool evidence is retained".into()));
        };
        let route = self.route_with_options(role, options)?;
        let epoch = self
            .snapshots
            .activation_epoch(session)
            .map_err(|error| ModelProviderError::Failed(error.to_string()))?;
        if state.plan.session_id != *session
            || state.assistant != *assistant
            || state.view.covered_count > canonical.len()
            || state.plan.source_count >= canonical.len()
            || canonical.get(state.plan.source_count) != Some(&state.assistant)
            || fingerprint(&canonical[..state.plan.source_count])? != state.plan.source_hash
            || fingerprint(&canonical[..state.view.covered_count])? != state.settled_hash
            || state.plan.snapshot_epoch != epoch
            || validate_model_transcript(&canonical).is_err()
        {
            return Err(ModelProviderError::Configuration("Messages replay no longer matches canonical session history or its context snapshot".into()));
        }
        let (mut replay, protected_count) = if let Some(saved) = &state.replay_request {
            self.check_saved_setup(
                &state,
                &resolved,
                route.reasoning_effort,
                &request.tools,
                tool_scope,
            )?;
            let mut replay = saved.clone();
            replay.messages.push(state.assistant.clone());
            let protected_count = replay.messages.len();
            replay
                .messages
                .extend_from_slice(&canonical[state.view.covered_count..]);
            replay
                .messages
                .extend_from_slice(&request.messages[canonical.len()..]);
            (replay, protected_count)
        } else {
            let bindings_unavailable = || {
                ModelProviderError::Configuration(
                    "legacy Messages replay cannot recover its original prepared request bindings"
                        .into(),
                )
            };
            if state.plan.context_binding_hash != fingerprint(&Vec::<ModelMessage>::new())? {
                return Err(bindings_unavailable());
            }
            let mut replay = request.clone();
            if state.plan.binding
                != self.request_binding(&resolved, route.reasoning_effort, &replay)?
            {
                replay.tools = tool_scope
                    .and_then(|scope| {
                        colossus_agent::legacy_visual_replay_declarations(&request.tools, scope)
                    })
                    .ok_or_else(bindings_unavailable)?;
                if state.plan.binding
                    != self.request_binding(&resolved, route.reasoning_effort, &replay)?
                {
                    return Err(bindings_unavailable());
                }
            }
            let mut source = canonical[..state.plan.source_count].to_vec();
            if !route.capabilities.image_inputs {
                colossus_tools::omit_unsupported_model_tool_images(&mut source);
            }
            replay.messages =
                colossus_tools::project_model_tool_observations_preserving_current_turn(&source);
            replay.messages.push(state.assistant.clone());
            let protected_count = replay.messages.len();
            replay
                .messages
                .extend_from_slice(&canonical[state.view.covered_count..]);
            replay
                .messages
                .extend_from_slice(&request.messages[canonical.len()..]);
            (replay, protected_count)
        };
        // The frozen prefix already has its text-only image receipts. Newly
        // appended canonical screenshot carriers need that same projection before
        // joining the exact wire exchange; existing receipt slots stay unchanged.
        if !route.capabilities.image_inputs {
            let mut text_only = replay.messages.clone();
            colossus_tools::omit_unsupported_model_tool_images(&mut text_only);
            if text_only[..protected_count] != replay.messages[..protected_count] {
                return Err(ModelProviderError::Configuration("Messages continuation requires its original image input capability and unchanged observation prefix".into()));
            }
            replay.messages[protected_count..].clone_from_slice(&text_only[protected_count..]);
        }
        // New caller ceilings can narrow the frozen request, never expand authority.
        replay.max_output_tokens = match (replay.max_output_tokens, request.max_output_tokens) {
            (Some(saved), Some(current)) => Some(saved.min(current)),
            (saved, None) => saved,
            (None, current) => current,
        };
        validate_model_transcript(&replay.messages).map_err(|_| {
            ModelProviderError::Configuration(
                "reconstructed Messages replay has invalid tool pairing".into(),
            )
        })?;
        if !colossus_tools::model_tool_observations_within_bounds(&replay.messages) {
            if allow_tool_evidence {
                return Ok(Some(ProviderContinuationRequest::ToolEvidence));
            }
            return Err(ModelProviderError::Configuration("Messages tool replay requires its unchanged observation prefix; observation or image bounds prevent continuation".into()));
        }
        if retired {
            self.continuations
                .save(state.clone(), context)
                .map_err(|_| {
                    ModelProviderError::Failed("unable to restore verified Messages replay".into())
                })?;
        }
        let plan = ProviderContinuationPlan {
            session_id: session.clone(),
            binding: state.plan.binding.clone(),
            context_binding_hash: state.plan.context_binding_hash.clone(),
            source_count: canonical.len(),
            source_hash: fingerprint(&canonical)?,
            snapshot_epoch: epoch,
            selected: Some(state.view),
        };
        Ok(Some(ProviderContinuationRequest::Exact {
            request: replay,
            plan: Box::new(plan),
        }))
    }

    pub(super) fn inspect_saved_replay_setup(
        &self,
        role: &str,
        request: &ModelRequest,
        context: &ExecutionContext,
        options: &colossus_contracts::WorkflowAgentOptions,
        tool_scope: ProviderReplayToolScope<'_>,
    ) -> Result<(), ModelProviderError> {
        let Some(session) = &context.session_id else {
            return Ok(());
        };
        let current = self
            .continuations
            .load(session)
            .map_err(|error| ModelProviderError::Failed(error.to_string()))?;
        let state = match current {
            Some(state) => Some(state),
            None => self
                .continuations
                .retired_replay(session)
                .map_err(|error| ModelProviderError::Failed(error.to_string()))?,
        };
        let Some(state) = state.filter(|state| state.view.replay) else {
            return Ok(());
        };
        let epoch = self
            .snapshots
            .activation_epoch(session)
            .map_err(|error| ModelProviderError::Failed(error.to_string()))?;
        if state.plan.session_id != *session || state.plan.snapshot_epoch != epoch {
            return Ok(());
        }

        // Only inspect the newest assistant message. The actual admission path
        // separately verifies complete history, pending effects, and frozen bytes.
        let mut before = None;
        let mut assistant_found = false;
        for _ in 0..8 {
            let Ok(page) = self
                .sessions
                .list_messages_page(session, before, 32, 1024 * 1024)
            else {
                // A bounded preview may omit older or oversized records.
                // Let admission check the canonical history independently.
                return Ok(());
            };
            if let Some(message) = page
                .messages
                .iter()
                .rev()
                .find(|row| row.message.role == ModelMessageRole::Assistant)
            {
                if message.message != state.assistant || message.message.tool_calls.is_empty() {
                    return Ok(());
                }
                assistant_found = true;
                break;
            }
            let Some(older) = page.before_sequence.filter(|_| page.has_more) else {
                return Ok(());
            };
            before = Some(older);
        }
        if !assistant_found {
            return Ok(());
        }

        let resolved = self.resolve_workflow_model(role, options)?;
        if resolved.provider().profile().kind != colossus_provider::ProviderKind::AnthropicMessages
        {
            return Err(replay_route_changed(&state, Some(tool_scope.interface)));
        }
        if state.replay_request.is_none() {
            return Ok(());
        }
        let route = self.route_with_options(role, options)?;
        self.check_saved_setup(
            &state,
            &resolved,
            route.reasoning_effort,
            &request.tools,
            Some(tool_scope),
        )
    }

    fn check_saved_setup(
        &self,
        state: &ProviderContinuation,
        resolved: &colossus_provider::ResolvedModel,
        effort: Option<ReasoningEffort>,
        tools: &[colossus_contracts::ModelToolDefinition],
        tool_scope: Option<ProviderReplayToolScope<'_>>,
    ) -> Result<(), ModelProviderError> {
        let Some(saved) = &state.replay_request else {
            return Ok(());
        };
        let route_changed = state.route_binding != self.route_binding(resolved, effort)?
            || state.plan.binding != self.request_binding(resolved, effort, saved)?;
        let tools_changed = !colossus_agent::replay_tools_match(tools, &saved.tools, tool_scope);
        if route_changed || tools_changed {
            return Err(ModelProviderError::ReplaySetupChanged(ReplaySetupChange {
                saved_interface: colossus_agent::saved_tool_interface(&saved.tools),
                requested_interface: tool_scope.map(|scope| scope.interface),
                route_changed,
                tools_changed,
                saved_interface_unavailable: false,
            }));
        }
        Ok(())
    }

    pub(super) fn replay_request_overhead(
        &self,
        request: &ModelRequest,
        view: &colossus_contracts::ProviderContinuationView,
        context: &ExecutionContext,
    ) -> Result<usize, ModelProviderError> {
        if !view.replay {
            return Ok(view.bytes);
        }
        let session = context.session_id.as_deref().ok_or_else(|| {
            ModelProviderError::Configuration("Messages replay budget has no session".into())
        })?;
        let state = self
            .continuations
            .load(session)
            .map_err(|_| {
                ModelProviderError::Failed("unable to inspect protected Messages replay".into())
            })?
            .filter(|state| state.view == *view && state.plan.session_id == session)
            .ok_or_else(|| {
                ModelProviderError::Configuration("Messages replay budget reference changed".into())
            })?;
        let Some(saved) = &state.replay_request else {
            // Legacy state cannot prove its exact prepared prefix here.
            return Ok(view.bytes);
        };
        if saved.instructions != request.instructions
            || saved.tools != request.tools
            || !request.messages.starts_with(&saved.messages)
            || request.messages.get(saved.messages.len()) != Some(&state.assistant)
        {
            return Err(ModelProviderError::Configuration(
                "Messages replay budget requires its unchanged prepared prefix".into(),
            ));
        }
        // The native payload replaces a matching assistant's content with private
        // blocks. Its canonical `message` copy is storage bookkeeping, already
        // charged by the complete canonical request. Keep every native block,
        // signature, prefix hash and envelope byte conservatively reserved.
        let mut entries = state
            .hidden_reasoning
            .iter()
            .filter_map(|entry| entry.get("message"))
            .map(|value| {
                let message =
                    serde_json::from_value::<ModelMessage>(value.clone()).map_err(|_| {
                        ModelProviderError::Configuration(
                            "invalid Messages replay budget metadata".into(),
                        )
                    })?;
                let bytes = serde_json::to_vec(value)
                    .map_err(|_| {
                        ModelProviderError::Configuration(
                            "invalid Messages replay budget metadata".into(),
                        )
                    })?
                    .len();
                Ok((message, bytes, false))
            })
            .collect::<Result<Vec<_>, ModelProviderError>>()?;
        let mut credit = 0_usize;
        for message in request.messages.iter().filter(|message| {
            message.role == ModelMessageRole::Assistant && !message.tool_calls.is_empty()
        }) {
            // Match the native adapter's first-entry rule. A duplicate entry or
            // repeated occurrence must never spend the same stored bytes twice.
            let Some((_, stored_bytes, credited)) = entries
                .iter_mut()
                .find(|(original, _, _)| original == message)
            else {
                continue;
            };
            if *credited {
                continue;
            }
            let canonical_bytes = serde_json::to_vec(message)
                .map_err(|_| {
                    ModelProviderError::Configuration(
                        "invalid Messages replay budget metadata".into(),
                    )
                })?
                .len();
            credit = credit.saturating_add(canonical_bytes.min(*stored_bytes));
            *credited = true;
        }
        Ok(view.bytes.saturating_sub(credit.min(view.bytes)))
    }

    fn pending_candidate(
        &self,
        context: &ExecutionContext,
    ) -> Result<Option<ProviderContinuation>, ModelProviderError> {
        let Some(session) = &context.session_id else {
            return Ok(None);
        };
        let pending = self
            .pending
            .lock()
            .map_err(|_| ModelProviderError::Failed("provider state lock poisoned".into()))?;
        if pending.keys().any(|(prior_session, prior_run)| {
            prior_session == session && *prior_run != context.run_id
        }) {
            return Err(ModelProviderError::Configuration(
                "provider candidate belongs to another active run".into(),
            ));
        }
        let id = pending
            .get(&(session.clone(), context.run_id.clone()))
            .cloned();
        drop(pending);
        let Some(id) = id else {
            return Ok(None);
        };
        self.continuations
            .candidate(session, &id)
            .map_err(|_| {
                ModelProviderError::Failed("released provider candidate unavailable".into())
            })?
            .map(Some)
            .ok_or_else(|| {
                ModelProviderError::Failed("released provider candidate unavailable".into())
            })
    }

    pub(super) fn admission(
        &self,
        context: &ExecutionContext,
    ) -> Result<colossus_ports::ToolTurnAdmission, ModelProviderError> {
        let Some(state) = self.pending_candidate(context)? else {
            return Ok(Default::default());
        };
        let events = self
            .continuations
            .admission_events(&state.plan.session_id, &state.view.id, context)
            .map_err(|_| {
                ModelProviderError::Failed("unable to prepare protected provider admission".into())
            })?;
        Ok(colossus_ports::ToolTurnAdmission {
            events,
            required_message_count: state.view.replay.then_some(state.plan.source_count),
        })
    }

    pub(super) fn settlement_events(
        &self,
        context: &ExecutionContext,
        canonical: &[ModelMessage],
    ) -> Result<Vec<NewEvent>, ModelProviderError> {
        let Some(mut state) = self.pending_candidate(context)? else {
            return Ok(Vec::new());
        };
        if let Err(error) = self.validate_settlement(&mut state, canonical) {
            if state.view.replay {
                return Err(error);
            }
            return Ok(Vec::new());
        }
        self.continuations
            .settlement_events(&state, context)
            .map_err(|_| {
                ModelProviderError::Failed("unable to prepare protected provider settlement".into())
            })
    }

    fn validate_settlement(
        &self,
        state: &mut ProviderContinuation,
        canonical: &[ModelMessage],
    ) -> Result<(), ModelProviderError> {
        if state.view.covered_count > canonical.len()
            || state.plan.source_count >= canonical.len()
            || canonical.get(state.plan.source_count) != Some(&state.assistant)
            || fingerprint(&canonical[..state.plan.source_count])? != state.plan.source_hash
            || self
                .snapshots
                .activation_epoch(&state.plan.session_id)
                .map_err(|error| ModelProviderError::Failed(error.to_string()))?
                != state.plan.snapshot_epoch
            || validate_model_transcript(canonical).is_err()
        {
            return Err(ModelProviderError::Configuration(
                "provider candidate does not match the complete canonical tool turn".into(),
            ));
        }
        state.settled_hash = fingerprint(&canonical[..state.view.covered_count])?;
        Ok(())
    }

    pub(super) fn recovered_settlement(
        &self,
        mut state: ProviderContinuation,
        canonical: &[ModelMessage],
        context: &ExecutionContext,
        role: &str,
        options: &colossus_contracts::WorkflowAgentOptions,
        tools: &dyn ToolRegistry,
    ) -> Result<Option<Vec<NewEvent>>, StoreError> {
        if state.view.replay {
            let Some(saved) = &state.replay_request else {
                return Ok(None);
            };
            let Ok(resolved) = self.resolve_workflow_model(role, options) else {
                return Ok(None);
            };
            let Ok(route) = self.route_with_options(role, options) else {
                return Ok(None);
            };
            let Ok(route_binding) = self.route_binding(&resolved, route.reasoning_effort) else {
                return Ok(None);
            };
            let Ok(request_binding) =
                self.request_binding(&resolved, route.reasoning_effort, saved)
            else {
                return Ok(None);
            };
            let registered = colossus_tools::model_definitions(tools);
            let current_tools = if let Some(names) = &state.replay_child_tools {
                // Reconstruct in the original order. A removed or modified schema
                // must still fail the frozen declaration's digest check below.
                let mut catalog: std::collections::BTreeMap<_, _> = registered
                    .into_iter()
                    .map(|tool| (tool.name.clone(), tool))
                    .collect();
                let Some(issued) = names
                    .iter()
                    .map(|name| catalog.remove(name))
                    .collect::<Option<Vec<_>>>()
                else {
                    return Ok(None);
                };
                issued
            } else {
                registered
            };
            let code = colossus_tools::agent_code_mode_definition();
            let current_projection = state.replay_child_tools.is_none()
                && saved.tools.iter().all(|tool| {
                    current_tools.contains(tool)
                        || (tool.name == code.name
                            && tool.input_schema == code.input_schema
                            && tool.description.starts_with(&code.description))
                });
            if state.route_binding != route_binding
                || state.plan.binding != request_binding
                || (!current_projection
                    && !options.tool_interface.is_some_and(|interface| {
                        colossus_agent::legacy_code_tools_recoverable(
                            &current_tools,
                            &saved.tools,
                            interface,
                        )
                    }))
            {
                return Ok(None);
            }
            let mut replay = saved.messages.clone();
            replay.push(state.assistant.clone());
            let protected_count = replay.len();
            let Some(suffix) = canonical.get(state.view.covered_count..) else {
                return Ok(None);
            };
            replay.extend_from_slice(suffix);
            if !route.capabilities.image_inputs {
                let before = replay[..protected_count].to_vec();
                colossus_tools::omit_unsupported_model_tool_images(&mut replay);
                if replay[..protected_count] != before {
                    return Ok(None);
                }
            }
            // Observation bounds apply to dispatch. An ordinary Execute can resume
            // from bounded evidence if these verified results exceed exact replay limits.
            if validate_model_transcript(&replay).is_err() {
                return Ok(None);
            }
        }
        if self.validate_settlement(&mut state, canonical).is_err() {
            return Ok(None);
        }
        self.continuations
            .settlement_events(&state, context)
            .map(Some)
    }

    pub(super) fn settle(&self, context: &ExecutionContext) -> Result<(), ModelProviderError> {
        let Some(session) = &context.session_id else {
            return Ok(());
        };
        let mut pending = self
            .pending
            .lock()
            .map_err(|_| ModelProviderError::Failed("provider state lock poisoned".into()))?;
        if pending.keys().any(|(prior_session, prior_run)| {
            prior_session == session && *prior_run != context.run_id
        }) {
            return Err(ModelProviderError::Configuration(
                "provider candidate belongs to another active run".into(),
            ));
        }
        let id = pending.remove(&(session.clone(), context.run_id.clone()));
        drop(pending);
        let Some(id) = id else {
            // A final native response has no new replay candidate. The agent
            // calls settlement only after its canonical assistant append.
            if let Some(state) = self
                .continuations
                .load(session)
                .map_err(|_| {
                    ModelProviderError::Failed("unable to load protected Messages replay".into())
                })?
                .filter(|state| state.view.replay)
            {
                let canonical = self
                    .sessions
                    .list_messages(session)
                    .map_err(|error| ModelProviderError::Failed(error.to_string()))?;
                if canonical.len() > state.view.covered_count
                    && canonical.last().is_some_and(|record| {
                        record.message.role == ModelMessageRole::Assistant
                            && record.message.tool_calls.is_empty()
                    })
                {
                    self.continuations.clear(session, context).map_err(|_| {
                        ModelProviderError::Failed(
                            "unable to retire completed Messages replay".into(),
                        )
                    })?;
                }
            }
            return Ok(());
        };
        let staged = self
            .continuations
            .take_staged(&id)
            .map_err(|_| ModelProviderError::Failed("unable to settle Responses state".into()))?;
        let mut state = match staged {
            Some(state) => state,
            None => self
                .continuations
                .load(session)
                .map_err(|_| {
                    ModelProviderError::Failed("unable to confirm protected provider state".into())
                })?
                .filter(|state| state.view.id == id)
                .or(self.continuations.candidate(session, &id).map_err(|_| {
                    ModelProviderError::Failed("unable to recover admitted provider state".into())
                })?)
                .ok_or_else(|| {
                    ModelProviderError::Failed(
                        "admitted provider candidate unavailable after tool commit".into(),
                    )
                })?,
        };
        let canonical = self
            .sessions
            .list_messages(session)
            .map_err(|e| ModelProviderError::Failed(e.to_string()))?
            .into_iter()
            .map(|record| record.message)
            .collect::<Vec<_>>();
        if let Err(error) = self.validate_settlement(&mut state, &canonical) {
            if state.view.replay {
                return Err(error);
            }
            return Ok(());
        }
        if self
            .continuations
            .load(session)
            .map_err(|_| {
                ModelProviderError::Failed("unable to confirm protected provider settlement".into())
            })?
            .is_some_and(|settled| {
                settled.view.id == state.view.id && settled.settled_hash == state.settled_hash
            })
        {
            return Ok(());
        }
        self.continuations.save(state, context).map_err(|_| {
            ModelProviderError::Failed("unable to persist protected Responses state".into())
        })
    }

    pub(super) fn rejection(
        &self,
        resolved: &colossus_provider::ResolvedModel,
        rejection: &ProviderFeatureRejection,
    ) -> ModelProviderError {
        let behavior = if rejection
            .provider_feature_rejected
            .mode(resolved.model_profile().feature_settings)
            == colossus_contracts::ModelFeatureMode::On
        {
            "On remains selected and subsequent requests will still attempt this feature"
        } else {
            "Auto will suppress this feature for this route for 15 minutes"
        };
        self.providers.observe_feature(
            resolved,
            rejection.provider_feature_rejected,
            "unsupported",
        );
        ModelProviderError::HttpStatus {
            status: rejection.status,
            message: format!(
                "provider rejected {:?}; {behavior}",
                rejection.provider_feature_rejected
            ),
        }
    }

    pub(super) fn accepted(
        &self,
        resolved: &colossus_provider::ResolvedModel,
        request: &ModelRequest,
        streamed: bool,
        verified: bool,
    ) {
        if !request.tools.is_empty() {
            self.providers
                .observe_feature(resolved, ProviderFeature::Tools, "accepted");
        }
        if request
            .messages
            .iter()
            .any(|message| message.content.images().next().is_some())
        {
            self.providers
                .observe_feature(resolved, ProviderFeature::Images, "accepted");
        }
        if streamed {
            self.providers
                .observe_feature(resolved, ProviderFeature::Streaming, "verified");
        }
        if self.providers.server_compaction_enabled(resolved) {
            self.providers.observe_feature(
                resolved,
                ProviderFeature::ServerCompaction,
                if verified { "verified" } else { "accepted" },
            );
        }
    }
}
