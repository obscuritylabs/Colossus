use super::*;
use integrations::{pull_request_arguments, pull_request_document};

/// Embedded application adapter. It never writes to stdout/stderr or owns terminal state.
pub(crate) struct EmbeddedInteractiveHost {
    runtime: Arc<Runtime>,
    themes: ThemeLibrary,
    model_selections: ModelSelections,
    model_catalog_closed: tokio::sync::RwLock<bool>,
    router: Arc<TuiPromptRouter>,
    approvals: Arc<TuiApprovalProvider>,
    operations: HostOperationGate,
    drafts: SessionDrafts,
}

impl EmbeddedInteractiveHost {
    pub(crate) fn new(
        runtime: Arc<Runtime>,
        themes: ThemeLibrary,
        router: Arc<TuiPromptRouter>,
        approvals: Arc<TuiApprovalProvider>,
    ) -> Self {
        Self {
            runtime,
            themes,
            model_selections: ModelSelections::default(),
            model_catalog_closed: tokio::sync::RwLock::new(false),
            router,
            approvals,
            operations: HostOperationGate::default(),
            drafts: SessionDrafts::default(),
        }
    }

    async fn prepare_draft_for_work(
        &self,
        session_id: &str,
        events: &mpsc::Sender<HostEvent>,
        control: &RunControl,
    ) -> Result<(), String> {
        self.drafts
            .materialize(session_id, events, control, async {
                self.runtime
                    .materialize_terminal_session(session_id)
                    .map(|_| ())
                    .map_err(|error| error.to_string())
            })
            .await?;
        if !control.is_cancelled()
            && let Some(mode) = self
                .runtime
                .pending_sandbox_boundary_acknowledgement(session_id)
                .map_err(|error| error.to_string())?
        {
            let acknowledged = self
                .request_sandbox_acknowledgement(session_id, mode, events.clone(), control)
                .await?;
            let _ = events
                .send(HostEvent::SandboxBoundaryAcknowledgement(Ok(
                    acknowledged.then_some(mode)
                )))
                .await;
            if !acknowledged {
                return Err(
                    "Session work was cancelled without sandbox boundary acknowledgement.".into(),
                );
            }
        }
        if control.is_cancelled() {
            return Err("Session work was cancelled before it started.".into());
        }
        Ok(())
    }

    async fn request_sandbox_acknowledgement(
        &self,
        session_id: &str,
        mode: SandboxBoundaryMode,
        events: mpsc::Sender<HostEvent>,
        control: &RunControl,
    ) -> Result<bool, String> {
        let acknowledge = sandbox_boundary_acknowledgement_choice(mode);
        let (response_tx, response_rx) = oneshot::channel();
        events
            .send(HostEvent::Prompt(sandbox_boundary_prompt(
                mode,
                response_tx,
            )))
            .await
            .map_err(|_| "interactive client disconnected".to_owned())?;
        let response = tokio::time::timeout(INTERACTIVE_PROMPT_TIMEOUT, response_rx)
            .await
            .map_err(|_| "sandbox boundary acknowledgement timed out".to_owned())?
            .map_err(|_| "sandbox boundary acknowledgement was dropped".to_owned())?;
        if control.is_cancelled()
            || !matches!(response, PromptResponse::Answer(answer) if answer == acknowledge)
        {
            return Ok(false);
        }
        self.runtime
            .acknowledge_sandbox_boundary(session_id, mode)
            .map_err(|error| error.to_string())?;
        Ok(true)
    }

    async fn configured_models(&self) -> Result<Vec<ProviderRoute>, String> {
        Ok(self.runtime.model_profiles())
    }

    fn session_work(&self, session_id: &str) -> Result<WorkStateSnapshot, String> {
        if self.drafts.contains(session_id)? {
            Ok(empty_work(session_id))
        } else {
            self.runtime
                .work_state(session_id)
                .map_err(|error| error.to_string())
        }
    }
    fn resolve_model_choice(
        &self,
        session_id: &str,
        options: &WorkflowAgentOptions,
        terminal: Option<&TerminalSelection>,
        use_pinned: bool,
    ) -> Result<ProviderRoute, String> {
        match terminal {
            Some(TerminalSelection::Discovered(profile)) if use_pinned => {
                self.runtime.pinned_terminal_model_route(
                    "primary",
                    session_id,
                    profile,
                    options.reasoning_effort,
                )
            }
            Some(TerminalSelection::Discovered(profile)) => self.runtime.terminal_model_route(
                "primary",
                session_id,
                profile,
                options.reasoning_effort,
            ),
            Some(TerminalSelection::Saved(target)) => {
                self.runtime
                    .saved_terminal_model_route("primary", target, options.reasoning_effort)
            }
            None => self.runtime.model_route_with_options("primary", options),
        }
        .map_err(|error| error.to_string())
    }

    fn selected_model_route(
        &self,
        session_id: &str,
        selection: &mut ModelSelection,
    ) -> Result<ProviderRoute, String> {
        match &selection.terminal {
            Some((TerminalSelection::Saved(target), fallback)) => {
                let Ok(route) = self.runtime.saved_terminal_model_route(
                    "primary",
                    target,
                    selection.options.reasoning_effort,
                ) else {
                    return Ok(fallback.clone());
                };
                self.model_selections
                    .remember_saved_route(session_id, selection, &route);
                return Ok(route);
            }
            Some((_, route)) => return Ok(route.clone()),
            None => {}
        }
        if selection.options == WorkflowAgentOptions::default() {
            return self
                .runtime
                .provider_route("primary")
                .map_err(|error| error.to_string());
        }
        self.runtime
            .model_route_with_options("primary", &selection.options)
            .map_err(|error| error.to_string())
    }

    async fn with_selected_model<F, T>(
        &self,
        session_id: &str,
        selection: TurnModelSelection,
        future: F,
    ) -> Result<T, String>
    where
        F: std::future::Future<Output = Result<T, RuntimeError>>,
    {
        let interface = WorkflowAgentOptions {
            tool_interface: selection.options.tool_interface,
            ..Default::default()
        };
        let result = self
            .runtime
            .with_model_selection(interface, async {
                match selection.terminal {
                    Some(TerminalSelection::Discovered(profile)) => {
                        self.runtime
                            .with_terminal_model_selection(
                                "primary",
                                session_id,
                                &profile,
                                selection.options.reasoning_effort,
                                future,
                            )?
                            .await
                    }
                    Some(TerminalSelection::Saved(target)) => {
                        self.runtime
                            .with_saved_terminal_model(
                                "primary",
                                &target,
                                selection.options.reasoning_effort,
                                future,
                            )?
                            .await
                    }
                    None => {
                        self.runtime
                            .with_model_selection(selection.options, future)
                            .await
                    }
                }
            })
            .await;
        result.map_err(|error| interactive_runtime_error(&error))
    }

    async fn footer(&self, session_id: &str, status: &str) -> Result<FooterState, String> {
        self.footer_with_metrics(session_id, status, FooterMetrics::Latest)
            .await
    }

    async fn footer_with_metrics(
        &self,
        session_id: &str,
        status: &str,
        metrics: FooterMetrics<'_>,
    ) -> Result<FooterState, String> {
        let mut selection = self.model_selections.get(session_id)?;
        let route = self.selected_model_route(session_id, &mut selection)?;
        let (context, usage, message_count) = match metrics {
            FooterMetrics::Opened { message_count } => (None, None, message_count),
            _ if self.drafts.contains(session_id)? => (None, None, 0),
            _ => {
                let summary = self
                    .runtime
                    .get_session(session_id)
                    .map_err(|error| error.to_string())?
                    .ok_or_else(|| format!("session not found: {session_id}"))?;
                let usage = metrics
                    .run_id(summary.last_run_id.as_deref())
                    .and_then(|run_id| self.runtime.run_token_usage(session_id, run_id).ok());
                (
                    self.runtime.context_status(session_id).await.ok(),
                    usage,
                    summary.message_count,
                )
            }
        };
        let approval = self.approvals.mode_snapshot()?;
        Ok(FooterState {
            role: route.role.clone(),
            route: route_label(&route, selection.terminal_choice()),
            model_revision: selection.revision,
            context: context
                .as_ref()
                .map(|context| (context.token_estimate, route.limits.input_budget_tokens)),
            usage,
            message_count,
            status: status.into(),
            approval_mode: approval.mode.unwrap_or(ApprovalMode::Deny).as_str().into(),
            approval_mode_revision: approval.revision,
        })
    }

    fn result<T: Serialize + ?Sized>(
        &self,
        value: &T,
        title: Option<&str>,
    ) -> Result<HostCommandResult, String> {
        let value = serde_json::to_value(value).map_err(|error| error.to_string())?;
        Ok(HostCommandResult::document(document_from_json(
            &value, title,
        )))
    }

    async fn presentation_command(
        &self,
        name: &str,
        arguments: &str,
        session_id: &str,
        events: &mpsc::Sender<HostEvent>,
        control: &RunControl,
    ) -> Result<Option<HostCommandResult>, String> {
        if !is_presentation_command(name) {
            return Ok(None);
        }
        let current = self
            .runtime
            .presentation_preferences()
            .map_err(|error| error.to_string())?;
        // Theme preview must finish before authorizing and committing a write.
        let selected_theme = if name == "theme" && arguments.trim().is_empty() {
            let Some(selected) = browse_themes(events, &self.themes, &current).await? else {
                return Ok(Some(HostCommandResult::document(
                    PresentationDocument::new(),
                )));
            };
            Some(selected)
        } else {
            None
        };
        let edit = match terminal_preference_command(
            name,
            arguments,
            selected_theme.as_deref(),
            &current,
            &self.themes,
        )? {
            TerminalPreferenceCommand::View(result) => return Ok(Some(*result)),
            TerminalPreferenceCommand::Edit(edit) => edit,
        };
        let preferences = self
            .update_terminal_preferences(session_id, events, control, |current| {
                let mut preferences = current.clone();
                edit.apply(&mut preferences, &self.themes)?;
                Ok(preferences)
            })
            .await?;
        terminal_preference_result(name, preferences, &self.themes).map(Some)
    }

    async fn update_terminal_preferences(
        &self,
        session_id: &str,
        events: &mpsc::Sender<HostEvent>,
        control: &RunControl,
        edit: impl FnOnce(&TerminalPreferences) -> Result<TerminalPreferences, String> + Send,
    ) -> Result<TerminalPreferences, String> {
        if control.is_cancelled() {
            return Err("Terminal settings save was cancelled.".into());
        }
        let draft = self.drafts.contains(session_id)?;
        let boundary = if draft {
            self.runtime
                .terminal_draft_presentation_boundary(session_id)
                .map_err(|error| error.to_string())?
        } else {
            None
        };
        let presentation = self.operations.enter_presentation().await;
        let edit_guard = self.operations.edit_preferences().await;
        let current = self
            .runtime
            .presentation_preferences()
            .map_err(|error| error.to_string())?;
        let preferences = edit(&current)?;
        if boundary.is_some() {
            // Require the canonical profile captured before a human delay.
            // The runtime compares it immediately before the draft save.
            drop(edit_guard);
            drop(presentation);
            let (response_tx, response_rx) = oneshot::channel();
            events
                .send(HostEvent::Prompt(draft_preferences_prompt(response_tx)))
                .await
                .map_err(|_| "interactive client disconnected".to_owned())?;
            let response = tokio::time::timeout(INTERACTIVE_PROMPT_TIMEOUT, response_rx)
                .await
                .map_err(|_| "Terminal settings acknowledgement timed out.".to_owned())?
                .map_err(|_| "Terminal settings acknowledgement was dropped.".to_owned())?;
            if !matches!(response, PromptResponse::Answer(answer) if answer == SAVE_TERMINAL_SETTINGS)
            {
                return Err("Terminal settings were left unchanged.".into());
            }
        }
        if control.is_cancelled() || (draft && !self.drafts.contains(session_id)?) {
            return Err("Terminal settings save was cancelled.".into());
        }
        self.router
            .scope(events.clone(), async {
                if draft {
                    self.runtime
                        .save_terminal_draft_preferences(
                            session_id,
                            preferences,
                            current,
                            boundary,
                            control,
                        )
                        .await
                } else {
                    self.runtime
                        .save_presentation_preferences_for_session(session_id, preferences)
                        .await
                }
            })
            .await
            .map_err(|error| error.to_string())
    }

    async fn append_authorized_history(
        &self,
        session_id: &str,
        entry: String,
        events: mpsc::Sender<HostEvent>,
        control: &RunControl,
    ) -> Result<(), String> {
        let _presentation = self.operations.enter_presentation().await;
        if control.is_cancelled() {
            return Ok(());
        }
        self.router
            .scope(
                events,
                self.runtime
                    .append_terminal_history_for_session(session_id, &entry),
            )
            .await
            .map(|_| ())
            .map_err(|error| error.to_string())
    }

    async fn execute_known(
        &self,
        name: &str,
        arguments: &str,
        session_id: &str,
        sticky_skills: &[String],
        events: &mpsc::Sender<HostEvent>,
        control: &RunControl,
    ) -> Result<HostCommandResult, String> {
        if let Some(result) = self
            .presentation_command(name, arguments, session_id, events, control)
            .await?
        {
            return Ok(result);
        }
        if matches!(name, "tool-interface" | "tools") {
            let mut profile = self.runtime.tool_interface_profile("primary", true);
            let mut selection = self.model_selections.get(session_id)?;
            if name == "tools" {
                let route = self.selected_model_route(session_id, &mut selection)?;
                selection.apply_interface_model(&mut profile, std::slice::from_ref(&route));
                let tools = crate::terminal_tools::embedded(
                    &self.runtime,
                    &profile,
                    selection.options.tool_interface,
                    route.capabilities,
                )
                .await?;
                return Ok(HostCommandResult::document(document_from_json(
                    &tools,
                    Some("Tools"),
                )));
            }
            selection.apply_interface_model(&mut profile, &self.runtime.model_profiles());
            return self.model_selections.tool_interface_command(
                session_id,
                arguments,
                &profile,
                self.runtime.resolve_tool_interface("research_worker", None),
                &json!(self.runtime.workspace_capabilities(|_| true)),
            );
        }
        if name == "model" || name == "effort" {
            let models = self.configured_models().await?;
            let current = self.model_selections.get(session_id)?;
            if let Some(choice) =
                select_model_options(name, arguments, &current, &models, events).await?
            {
                match choice {
                    ModelOptionSelection::Model(choice) => {
                        self.select_catalog_model(
                            session_id,
                            choice,
                            events.clone(),
                            control.clone(),
                        )
                        .await?;
                    }
                    ModelOptionSelection::Effort(effort) => {
                        let intent = self.model_selections.begin(session_id)?;
                        let (options, terminal) =
                            self.model_selections.get(session_id)?.effort_choice(effort);
                        let route = self.resolve_model_choice(
                            session_id,
                            &options,
                            terminal.as_ref(),
                            true,
                        )?;
                        intent.commit(options, terminal, route, control)?;
                    }
                }
            }
            return Ok(HostCommandResult {
                footer: Some(self.footer(session_id, "ready").await?),
                ..HostCommandResult::document(PresentationDocument::new())
            });
        }
        match name {
            "clear" => Ok(HostCommandResult {
                document: PresentationDocument::new(),
                recovery_review: None,
                session: None,
                preferences: None,
                completions: None,
                sticky_skills: None,
                footer: None,
                plan_selection: PlanSelectionUpdate::Unchanged,
                continue_queue: true,
                clear_transcript: true,
            }),
            "status" => {
                let footer = self.footer(session_id, "ready").await?;
                Ok(HostCommandResult::document(footer_status_document(footer)))
            }
            "agent" => {
                let mut selection = self.model_selections.get(session_id)?;
                self.result(
                    &self.selected_model_route(session_id, &mut selection)?,
                    Some("Active model route"),
                )
            }
            "models" => {
                let profile = doctor_profile(arguments, "models")?;
                let value = self
                    .runtime
                    .model_doctor_with_diagnostics(profile, true)
                    .await
                    .map_err(|error| error.to_string())?;
                Ok(HostCommandResult::document(model_diagnostics_document(
                    &value,
                )?))
            }
            "provider" => {
                let profile = doctor_profile(arguments, "provider")?;
                self.result(
                    &self
                        .runtime
                        .provider_doctor_with_diagnostics(profile, true)
                        .await
                        .map_err(|error| error.to_string())?,
                    Some("Provider diagnostics"),
                )
            }
            "workspace" => self.result(
                &json!({"workspace": std::env::current_dir().map_err(|error| error.to_string())?}),
                Some("Workspace"),
            ),
            "sessions" => self.result(
                &self
                    .runtime
                    .list_sessions(20)
                    .map_err(|error| error.to_string())?,
                Some("Sessions"),
            ),
            "session" => {
                self.session_command(arguments, session_id, events, control)
                    .await
            }
            "resume" => self.resume_session(arguments, session_id, events).await,
            "work" if self.drafts.contains(session_id)? => Ok(HostCommandResult::document(
                PresentationDocument::from_block(PresentationBlock::Text(
                    "No work in this draft.".into(),
                )),
            )),
            "work" => Ok(HostCommandResult::document(work_state_document(
                &self
                    .runtime
                    .work_state(session_id)
                    .map_err(|error| error.to_string())?,
            ))),
            "tasks" => self.result(
                &self
                    .runtime
                    .list_tasks(Some(session_id), None, 100)
                    .map_err(|error| error.to_string())?,
                Some("Tasks"),
            ),
            "decisions" => self.result(
                &self
                    .runtime
                    .list_decisions(None, Some(colossus_contracts::DecisionStatus::Active), 100)
                    .map_err(|error| error.to_string())?,
                Some("Decisions"),
            ),
            "plans" => self.result(
                &self
                    .runtime
                    .list_plans(Some(session_id), None, 100)
                    .map_err(|error| error.to_string())?,
                Some("Plans"),
            ),
            "goals" => self.result(
                &self
                    .runtime
                    .list_goals(Some(session_id), None, 100)
                    .map_err(|error| error.to_string())?,
                Some("Goals"),
            ),
            "goal" if arguments.trim() == "resume" => {
                Err("/goal resume expects exactly one GOAL_ID".into())
            }
            "goal" if arguments.starts_with("resume ") => {
                let goal_id = arguments.trim_start_matches("resume ").trim();
                if goal_id.is_empty() || goal_id.split_whitespace().count() != 1 {
                    return Err("/goal resume expects exactly one GOAL_ID".into());
                }
                let goal = self
                    .runtime
                    .get_goal(goal_id)
                    .map_err(|error| error.to_string())?
                    .ok_or_else(|| format!("goal not found: {goal_id}"))?;
                if goal.session_id != session_id {
                    return Err(format!(
                        "goal {goal_id} does not belong to the active session"
                    ));
                }
                let mut observer = ChannelRunObserver {
                    sender: events.clone(),
                };
                let outcome = self
                    .with_selected_model(
                        session_id,
                        self.model_selections.get(session_id)?.into(),
                        self.runtime.resume_goal_stream_controlled(
                            "primary",
                            session_id,
                            goal_id,
                            &mut observer,
                            control,
                        ),
                    )
                    .await?;
                let status = match &outcome {
                    GoalRunOutcome::Completed { .. } => "ok",
                    GoalRunOutcome::Cancelled { .. } => "cancelled",
                    GoalRunOutcome::Failed { .. } => "failed",
                };
                let footer = self
                    .footer_with_metrics(
                        session_id,
                        status,
                        goal_outcome_usage_selection(&outcome, session_id),
                    )
                    .await?;
                let result = self.result(&outcome, Some("Goal resume"))?;
                Ok(HostCommandResult {
                    footer: Some(footer),
                    ..result
                })
            }
            "goal" if !arguments.is_empty() => {
                let outcome = self
                    .runtime
                    .run_goal("primary", arguments, session_id, 5, None)
                    .await
                    .map_err(|error| error.to_string())?;
                // Optional display metadata cannot replace a known Goal result.
                let footer = self
                    .footer_with_metrics(
                        session_id,
                        "ok",
                        goal_result_usage_selection(&outcome, session_id),
                    )
                    .await
                    .ok();
                Ok(HostCommandResult {
                    footer,
                    ..self.result(&outcome, Some("Goal"))?
                })
            }
            "agents" => self.agents_command(arguments, session_id).await,
            "memories" => self.result(
                &self
                    .runtime
                    .list_memories(Some(MemoryStatus::Active), 20)
                    .await
                    .map_err(|error| error.to_string())?,
                Some("Memories"),
            ),
            "memory" => self.memory_command(arguments, session_id).await,
            "research" => self.research_command(arguments, session_id).await,
            "telemetry" => self.telemetry_command(arguments, session_id),
            "plugins" => self.plugins_command(arguments, events).await,
            "plugin" => self.plugin_command(arguments, sticky_skills).await,
            "context" if self.drafts.contains(session_id)? => Ok(HostCommandResult::document(
                PresentationDocument::from_block(PresentationBlock::Text(
                    "No saved context in this draft.".into(),
                )),
            )),
            "context" => self.context_command(arguments, session_id).await,
            "workflow" => self.workflow_command(arguments).await,
            "audit" if arguments == "verify" => self.result(
                &self
                    .runtime
                    .journal()
                    .verify()
                    .map_err(|error| error.to_string())?,
                Some("Audit verification"),
            ),
            "projection" if arguments == "status" => self.result(
                &self
                    .runtime
                    .projection_status()
                    .map_err(|error| error.to_string())?,
                Some("Projection status"),
            ),
            "integrations" => self.result(
                &self
                    .runtime
                    .list_integrations(100)
                    .map_err(|error| error.to_string())?,
                Some("Integrations"),
            ),
            "integration" => self.integration_command(arguments, control).await,
            "mcp" => self.mcp_command(arguments).await,
            _ => Ok(HostCommandResult::document(
                PresentationDocument::from_block(PresentationBlock::Card {
                    title: "Unknown command".into(),
                    tone: PresentationTone::Warning,
                    body: vec![PresentationBlock::Text(format!(
                        "/{name} {arguments} is not available; use /help"
                    ))],
                }),
            )),
        }
    }

    async fn session_command(
        &self,
        arguments: &str,
        session_id: &str,
        events: &mpsc::Sender<HostEvent>,
        control: &RunControl,
    ) -> Result<HostCommandResult, String> {
        match arguments.trim() {
            "" | "show" if self.drafts.contains(session_id)? => Ok(HostCommandResult::document(
                PresentationDocument::from_block(PresentationBlock::Text("This conversation is an unsaved draft.".into())),
            )),
            "" | "show" => self.result(
                &self
                    .runtime
                    .get_session(session_id)
                    .map_err(|error| error.to_string())?,
                Some("Active session"),
            ),
            "new" => {
                let session = self
                    .runtime
                    .create_session(None)
                    .map_err(|error| error.to_string())?;
                self.switch_session(session.id).await
            }
            "resume" => self.resume_session("", session_id, events).await,
            arguments if session_recovery::is_command(arguments) => {
                let command = session_recovery::parse(arguments)?;
                let status = self.runtime.recover_session(session_id, command.action.clone())
                    .map_err(|error| error.to_string())?;
                let mut result = match command.open_session(&status, session_id) {
                    Some(target) => self.switch_session(target).await?,
                    None => HostCommandResult::document(PresentationDocument::new()),
                };
                session_recovery::present(&mut result, status);
                Ok(result)
            }
            arguments if arguments == "export" || arguments.starts_with("export ") => {
                if self.drafts.contains(session_id)? {
                    return Err("This draft has no saved transcript to export.".into());
                }
                let (output, format) = crate::transcript_export::interactive_export_arguments(arguments.strip_prefix("export").unwrap_or_default())?;
                crate::transcript_export::export_transcript_controlled(
                    crate::transcript_export::TranscriptSource::Embedded(&self.runtime),
                    session_id, &output, format, control,
                ).await?;
                Ok(HostCommandResult::document(crate::transcript_export::interactive_export_status()))
            }
            arguments if arguments.starts_with("resume ") => {
                self.switch_session(arguments.trim_start_matches("resume ").trim().into())
                    .await
            }
            _ => Err("/session expects show, new, resume [SESSION_ID], recover, or export PATH [--format markdown|text|json]".into()),
        }
    }

    async fn resume_session(
        &self,
        arguments: &str,
        _session_id: &str,
        events: &mpsc::Sender<HostEvent>,
    ) -> Result<HostCommandResult, String> {
        let argument = arguments.trim();
        if !argument.is_empty() && argument.parse::<usize>().is_err() {
            return self.switch_session(argument.into()).await;
        }
        let limit = argument.parse::<usize>().unwrap_or(10).clamp(1, 100);
        let sessions = resumable_sessions(
            self.runtime
                .list_sessions(100)
                .map_err(|error| error.to_string())?,
            limit,
        );
        if sessions.is_empty() {
            return Ok(HostCommandResult::document(
                PresentationDocument::from_block(PresentationBlock::Text(
                    "No sessions with messages are available to resume.".into(),
                )),
            ));
        }
        let sessions = sessions
            .into_iter()
            .map(|summary| {
                let preview = self.session_preview(&summary.id);
                session_browser_entry(summary, preview)
            })
            .collect();
        let Some(selected) = browse_sessions(events, _session_id, sessions).await? else {
            return Ok(HostCommandResult::document(PresentationDocument::new()));
        };
        self.switch_session(selected).await
    }

    /// Page backward past tool records until the bounded preview is complete.
    fn session_preview(&self, session_id: &str) -> Vec<InteractiveSessionBrowserMessage> {
        let mut collector = SessionPreviewCollector::new();
        while collector.wants_older_page() {
            match self.runtime.session_messages_page(
                session_id,
                collector.before_sequence(),
                SESSION_BROWSER_PAGE_LIMIT,
            ) {
                Ok(page) => collector.absorb(page),
                Err(_) => collector.stop(),
            }
        }
        collector.finish()
    }

    fn ensure_active_session(&self, session_id: &str) -> Result<(), String> {
        let lifecycle = self
            .runtime
            .session_lifecycle(session_id)
            .map_err(|error| error.to_string())?
            .ok_or_else(|| format!("session not found: {session_id}"))?;
        if lifecycle.archived {
            return Err(
                "This session is archived. Restore it from Sessions > Archived before opening it."
                    .into(),
            );
        }
        Ok(())
    }

    async fn switch_session(&self, session_id: String) -> Result<HostCommandResult, String> {
        self.ensure_active_session(&session_id)?;
        let page = self
            .runtime
            .session_messages_page(&session_id, None, 100)
            .map_err(|error| error.to_string())?;
        let pending_sandbox_boundary_acknowledgement = self
            .runtime
            .pending_sandbox_boundary_acknowledgement(&session_id)
            .map_err(|error| error.to_string())?;
        let footer = self
            .footer_with_metrics(&session_id, "ready", FooterMetrics::opened(&page))
            .await?;
        Ok(HostCommandResult {
            document: PresentationDocument::new(),
            recovery_review: None,
            session: Some((
                session_id.clone(),
                page,
                pending_sandbox_boundary_acknowledgement,
            )),
            preferences: None,
            completions: None,
            sticky_skills: None,
            footer: Some(footer),
            plan_selection: PlanSelectionUpdate::Clear,
            continue_queue: true,
            clear_transcript: false,
        })
    }

    async fn agents_command(
        &self,
        arguments: &str,
        session_id: &str,
    ) -> Result<HostCommandResult, String> {
        if arguments.trim() == "drain" {
            return self.result(
                &self
                    .runtime
                    .drain_subagents()
                    .await
                    .map_err(|error| error.to_string())?,
                Some("Subagent queue"),
            );
        }
        self.result(
            &self
                .runtime
                .list_subagents(Some(session_id), None, 100)
                .map_err(|error| error.to_string())?,
            Some("Subagents"),
        )
    }

    async fn memory_command(
        &self,
        arguments: &str,
        session_id: &str,
    ) -> Result<HostCommandResult, String> {
        if let Some(query) = arguments.strip_prefix("search ") {
            return self.result(
                &self
                    .runtime
                    .search_memories(query.trim(), Some(session_id), None, 8)
                    .await
                    .map_err(|error| error.to_string())?,
                Some("Memory search"),
            );
        }
        Err("/memory expects search QUERY".into())
    }

    async fn research_command(
        &self,
        arguments: &str,
        session_id: &str,
    ) -> Result<HostCommandResult, String> {
        if arguments.trim() == "list" {
            return self.result(
                &self
                    .runtime
                    .list_research_runs(Some(session_id), 20)
                    .map_err(|error| error.to_string())?,
                Some("Research runs"),
            );
        }
        if arguments.trim().is_empty() {
            return Err("/research expects list or QUESTION".into());
        }
        self.result(
            &self
                .runtime
                .run_research(
                    session_id,
                    arguments,
                    ResearchDepth::Standard,
                    vec![
                        ResearchSourceKind::Repo,
                        ResearchSourceKind::Web,
                        ResearchSourceKind::Mcp,
                    ],
                )
                .await
                .map_err(|error| error.to_string())?,
            Some("Research"),
        )
    }

    fn telemetry_command(
        &self,
        arguments: &str,
        session_id: &str,
    ) -> Result<HostCommandResult, String> {
        match arguments.trim() {
            "" => self.result(
                &self
                    .runtime
                    .telemetry_runs(Some(session_id), 20)
                    .map_err(|error| error.to_string())?,
                Some("Telemetry"),
            ),
            "metrics" => self.result(
                &self
                    .runtime
                    .telemetry_metrics(Some(session_id), 100)
                    .map_err(|error| error.to_string())?,
                Some("Telemetry metrics"),
            ),
            run_id => self.result(
                &self
                    .runtime
                    .telemetry_run(run_id, 500)
                    .map_err(|error| error.to_string())?,
                Some("Run telemetry"),
            ),
        }
    }

    fn live_skill_ids(&self) -> Result<Vec<String>, String> {
        Ok(self
            .runtime
            .list_plugins()
            .map_err(|error| error.to_string())?
            .into_iter()
            .flat_map(|plugin| plugin.skills.into_iter().map(|skill| skill.id))
            .collect())
    }

    async fn plugins_command(
        &self,
        arguments: &str,
        events: &mpsc::Sender<HostEvent>,
    ) -> Result<HostCommandResult, String> {
        let plugins = self
            .runtime
            .plugin_inventory()
            .map_err(|error| error.to_string())?;
        let document = match parse_plugins_command(arguments)? {
            PluginsCommand::Manage(request) => {
                let result = self
                    .runtime
                    .manage_plugin(request)
                    .await
                    .map_err(|error| error.to_string())?;
                let _ = events.send(HostEvent::SkillCompletionsChanged).await;
                return self.result(&result, Some("Plugins"));
            }
            PluginsCommand::List => plugins_document(&plugins),
            PluginsCommand::Show(name) => plugin_document(
                plugins
                    .iter()
                    .filter(|plugin| plugin.manifest.name == name)
                    .max_by_key(|plugin| {
                        (
                            plugin.available,
                            plugin.origin == colossus_contracts::PluginOrigin::Workspace,
                        )
                    })
                    .ok_or_else(|| format!("plugin not found: {name}"))?,
            ),
        };
        Ok(HostCommandResult::document(document))
    }

    async fn plugin_command(
        &self,
        arguments: &str,
        sticky_skills: &[String],
    ) -> Result<HostCommandResult, String> {
        let mut sticky = sticky_skills.to_vec();
        let result = match parse_plugin_command(arguments)? {
            PluginCommand::Skills => HostCommandResult::document(plugin_skills_document(
                &self
                    .runtime
                    .plugin_inventory()
                    .map_err(|error| error.to_string())?,
                &sticky,
            )),
            PluginCommand::Active => self.result(&sticky, Some("Active plugin skills"))?,
            PluginCommand::Clear => {
                sticky.clear();
                self.result(&sticky, Some("Active plugin skills"))?
            }
            PluginCommand::Remove(name) => {
                sticky.retain(|skill| skill != name);
                self.result(&sticky, Some("Active plugin skills"))?
            }
            PluginCommand::Use(name) => {
                if !name.contains('/') {
                    let plugins = self
                        .runtime
                        .plugin_inventory()
                        .map_err(|error| error.to_string())?;
                    let plugin = plugins
                        .iter()
                        .find(|plugin| plugin.manifest.name == name)
                        .ok_or_else(|| format!("plugin not found: {name}"))?;
                    return Ok(HostCommandResult::document(plugin_skills_document(
                        std::slice::from_ref(plugin),
                        &sticky,
                    )));
                }
                self.runtime
                    .list_plugins()
                    .map_err(|error| error.to_string())?
                    .iter()
                    .flat_map(|plugin| plugin.skills.iter())
                    .find(|skill| skill.id == name)
                    .ok_or_else(|| format!("skill not found: {name}"))?;
                if !sticky.iter().any(|active| active == name) {
                    sticky.push(name.into());
                }
                self.result(&sticky, Some("Active plugin skills"))?
            }
            PluginCommand::Show(name) => self.result(
                &self
                    .runtime
                    .read_plugin_skill(name)
                    .await
                    .map_err(|error| error.to_string())?,
                Some("Plugin skill"),
            )?,
            PluginCommand::Resources(name) => self.result(
                &self
                    .runtime
                    .plugin_skill_resources(name)
                    .await
                    .map_err(|error| error.to_string())?,
                Some("Skill resources"),
            )?,
            PluginCommand::Read { skill, path } => self.result(
                &self
                    .runtime
                    .read_plugin_resource(skill, path)
                    .await
                    .map_err(|error| error.to_string())?,
                Some("Skill resource"),
            )?,
        };
        Ok(HostCommandResult {
            sticky_skills: Some(sticky),
            ..result
        })
    }

    async fn context_command(
        &self,
        arguments: &str,
        session_id: &str,
    ) -> Result<HostCommandResult, String> {
        match arguments.trim() {
            "" | "status" => Ok(HostCommandResult::document(context_status_document(
                &self
                    .runtime
                    .context_status(session_id)
                    .await
                    .map_err(|error| error.to_string())?,
            ))),
            "list" => self.result(
                &self
                    .runtime
                    .context_snapshots(session_id)
                    .await
                    .map_err(|error| error.to_string())?,
                Some("Context snapshots"),
            ),
            "compact" => self.result(
                &self
                    .runtime
                    .compact_context(session_id)
                    .await
                    .map_err(|error| error.to_string())?,
                Some("Context compaction"),
            ),
            arguments if arguments.starts_with("restore ") => self.result(
                &self
                    .runtime
                    .restore_context(session_id, arguments.trim_start_matches("restore ").trim())
                    .await
                    .map_err(|error| error.to_string())?,
                Some("Context restored"),
            ),
            _ => Err("/context expects status, list, compact, or restore SNAPSHOT".into()),
        }
    }

    async fn workflow_command(&self, arguments: &str) -> Result<HostCommandResult, String> {
        if arguments == "list" {
            let definitions = self
                .runtime
                .journal()
                .read_global(1, usize::MAX)
                .map_err(|error| error.to_string())?
                .into_iter()
                .filter(|event| event.event_type.starts_with("workflow.definition."))
                .collect::<Vec<_>>();
            return self.result(&definitions, Some("Workflows"));
        }
        if let Some(run_id) = arguments.strip_prefix("status ") {
            return self.result(
                &self
                    .runtime
                    .workflows()
                    .get_run(run_id.trim())
                    .map_err(|error| error.to_string())?,
                Some("Workflow run"),
            );
        }
        if arguments == "schedule list" {
            return self.result(
                &self
                    .runtime
                    .workflows()
                    .list_schedules(100)
                    .map_err(|error| error.to_string())?,
                Some("Workflow schedules"),
            );
        }
        if let Some(schedule_id) = arguments.strip_prefix("schedule show ") {
            return self.result(
                &self
                    .runtime
                    .workflows()
                    .get_schedule(schedule_id.trim())
                    .map_err(|error| error.to_string())?,
                Some("Workflow schedule"),
            );
        }
        if let Some(schedule_id) = arguments.strip_prefix("schedule enable ") {
            return self.result(
                &self
                    .runtime
                    .workflows()
                    .set_schedule_enabled(schedule_id.trim(), true)
                    .map_err(|error| error.to_string())?,
                Some("Workflow schedule enabled"),
            );
        }
        if let Some(schedule_id) = arguments.strip_prefix("schedule disable ") {
            return self.result(
                &self
                    .runtime
                    .workflows()
                    .set_schedule_enabled(schedule_id.trim(), false)
                    .map_err(|error| error.to_string())?,
                Some("Workflow schedule disabled"),
            );
        }
        if arguments == "schedule tick" {
            return self.result(
                &self
                    .runtime
                    .workflows()
                    .tick_schedules_now()
                    .map_err(|error| error.to_string())?,
                Some("Workflow schedule dispatches"),
            );
        }
        if arguments == "webhook list" {
            return self.result(
                &self
                    .runtime
                    .workflows()
                    .list_webhooks(100)
                    .map_err(|error| error.to_string())?,
                Some("Workflow webhooks"),
            );
        }
        if let Some(webhook_id) = arguments.strip_prefix("webhook show ") {
            return self.result(
                &self
                    .runtime
                    .workflows()
                    .get_webhook(webhook_id.trim())
                    .map_err(|error| error.to_string())?,
                Some("Workflow webhook"),
            );
        }
        if let Some(webhook_id) = arguments.strip_prefix("webhook enable ") {
            return self.result(
                &self
                    .runtime
                    .workflows()
                    .set_webhook_enabled(webhook_id.trim(), true)
                    .map_err(|error| error.to_string())?,
                Some("Workflow webhook enabled"),
            );
        }
        if let Some(webhook_id) = arguments.strip_prefix("webhook disable ") {
            return self.result(
                &self
                    .runtime
                    .workflows()
                    .set_webhook_enabled(webhook_id.trim(), false)
                    .map_err(|error| error.to_string())?,
                Some("Workflow webhook disabled"),
            );
        }
        Err(
            "/workflow expects list, status RUN_ID, schedule list|show|enable|disable|tick, or webhook list|show|enable|disable".into(),
        )
    }

    async fn integration_command(
        &self,
        arguments: &str,
        control: &RunControl,
    ) -> Result<HostCommandResult, String> {
        let (command, input) = arguments
            .split_once(char::is_whitespace)
            .unwrap_or((arguments, ""));
        if command == "call" {
            let arguments = pull_request_arguments(input)?;
            let result = with_prompt_control(
                control,
                self.runtime.call_github_pull_request(arguments, control),
            )
            .await
            .map_err(|error| error.to_string())?;
            return Ok(HostCommandResult::document(pull_request_document(&result)));
        }
        if let Some(name) = arguments.strip_prefix("show ") {
            return self.result(
                &self
                    .runtime
                    .get_integration(name.trim())
                    .map_err(|error| error.to_string())?,
                Some("Integration"),
            );
        }
        if let Some(name) = arguments.strip_prefix("disconnect ") {
            return self.result(
                &self
                    .runtime
                    .disconnect_integration(name.trim())
                    .await
                    .map_err(|error| error.to_string())?,
                Some("Integration disconnected"),
            );
        }
        Err("/integration expects show, disconnect, or call github.pull_request JSON".into())
    }

    async fn mcp_command(&self, arguments: &str) -> Result<HostCommandResult, String> {
        match arguments.trim() {
            "servers" => self.result(
                &self
                    .runtime
                    .mcp_servers()
                    .map_err(|error| error.to_string())?,
                Some("MCP servers"),
            ),
            "tools" => self.result(
                &self
                    .runtime
                    .mcp_tools(None)
                    .await
                    .map_err(|error| error.to_string())?,
                Some("MCP tools"),
            ),
            arguments if arguments.starts_with("tools ") => self.result(
                &self
                    .runtime
                    .mcp_tools(Some(arguments.trim_start_matches("tools ").trim()))
                    .await
                    .map_err(|error| error.to_string())?,
                Some("MCP tools"),
            ),
            arguments if arguments.starts_with("auth login ") => self.result(
                &self
                    .runtime
                    .mcp_oauth_login_begin(arguments.trim_start_matches("auth login ").trim())
                    .await
                    .map_err(|error| error.to_string())?,
                Some("MCP OAuth login"),
            ),
            arguments if arguments.starts_with("auth status ") => self.result(
                &self
                    .runtime
                    .mcp_oauth_status(arguments.trim_start_matches("auth status ").trim())
                    .await
                    .map_err(|error| error.to_string())?,
                Some("MCP OAuth status"),
            ),
            arguments if arguments.starts_with("auth logout ") => self.result(
                &self
                    .runtime
                    .mcp_oauth_logout(arguments.trim_start_matches("auth logout ").trim())
                    .await
                    .map_err(|error| error.to_string())?,
                Some("MCP OAuth logout"),
            ),
            arguments if arguments.starts_with("auth complete ") => {
                let mut fields = arguments
                    .trim_start_matches("auth complete ")
                    .splitn(2, ' ');
                let server = fields.next().unwrap_or_default();
                let callback_url = fields.next().unwrap_or_default();
                if server.is_empty() || callback_url.is_empty() {
                    return Err("/mcp auth complete expects SERVER CALLBACK_URL".into());
                }
                self.result(
                    &self
                        .runtime
                        .mcp_oauth_login_complete(server, callback_url)
                        .await
                        .map_err(|error| error.to_string())?,
                    Some("MCP OAuth login"),
                )
            }
            _ => Err(
                "/mcp expects servers, tools [SERVER], or auth login|complete|status|logout".into(),
            ),
        }
    }

    async fn plan_command(
        &self,
        command: PlanHostCommand,
        session_id: &str,
    ) -> Result<HostCommandResult, String> {
        match command {
            PlanHostCommand::List => self.result(
                &self
                    .runtime
                    .list_plans(Some(session_id), None, 100)
                    .map_err(|error| error.to_string())?,
                Some("Plans"),
            ),
            PlanHostCommand::Use { plan_id } => {
                let plan = selectable_plan(current_session_plan(
                    self.runtime
                        .get_plan(&plan_id)
                        .map_err(|error| error.to_string())?,
                    &plan_id,
                    session_id,
                )?)?;
                let document = document_from_json(
                    &serde_json::to_value(&plan).map_err(|error| error.to_string())?,
                    Some("Selected plan"),
                );
                Ok(HostCommandResult {
                    plan_selection: PlanSelectionUpdate::Use(Box::new(plan)),
                    ..HostCommandResult::document(document)
                })
            }
            PlanHostCommand::Show { plan_id } => {
                let plan = current_session_plan(
                    self.runtime
                        .get_plan(&plan_id)
                        .map_err(|error| error.to_string())?,
                    &plan_id,
                    session_id,
                )?;
                self.result(&plan, Some("Plan"))
            }
            PlanHostCommand::Approve { plan_id, revision } => {
                let selected = current_session_plan(
                    self.runtime
                        .get_plan(&plan_id)
                        .map_err(|error| error.to_string())?,
                    &plan_id,
                    session_id,
                )?;
                let plan = match self
                    .runtime
                    .approve_plan_at_revision(session_id, &plan_id, revision)
                    .await
                {
                    Ok(plan) => plan,
                    Err(error) => {
                        let readback = self
                            .runtime
                            .get_plan(&plan_id)
                            .map_err(|read_error| read_error.to_string());
                        return Ok(host_plan_lifecycle_failure(
                            selected,
                            readback,
                            PlanStatus::Approved,
                            error.to_string(),
                        ));
                    }
                };
                let document = document_from_json(
                    &serde_json::to_value(&plan).map_err(|error| error.to_string())?,
                    Some("Approved plan"),
                );
                Ok(HostCommandResult {
                    plan_selection: PlanSelectionUpdate::Set(Box::new(plan)),
                    ..HostCommandResult::document(document)
                })
            }
            PlanHostCommand::Discard { plan_id, revision } => {
                let selected = current_session_plan(
                    self.runtime
                        .get_plan(&plan_id)
                        .map_err(|error| error.to_string())?,
                    &plan_id,
                    session_id,
                )?;
                let plan = match self
                    .runtime
                    .discard_plan_at_revision(session_id, &plan_id, revision)
                    .await
                {
                    Ok(plan) => plan,
                    Err(error) => {
                        let readback = self
                            .runtime
                            .get_plan(&plan_id)
                            .map_err(|read_error| read_error.to_string());
                        return Ok(host_plan_lifecycle_failure(
                            selected,
                            readback,
                            PlanStatus::Discarded,
                            error.to_string(),
                        ));
                    }
                };
                let document = document_from_json(
                    &serde_json::to_value(&plan).map_err(|error| error.to_string())?,
                    Some("Discarded plan"),
                );
                Ok(HostCommandResult {
                    plan_selection: PlanSelectionUpdate::Clear,
                    ..HostCommandResult::document(document)
                })
            }
        }
    }
}

#[async_trait]
impl InteractiveHost for EmbeddedInteractiveHost {
    fn refreshes_skill_completions(&self, refresh: SkillCompletionRefresh) -> bool {
        refresh == SkillCompletionRefresh::PaneOpened
    }

    async fn skill_completion_ids(&self) -> Result<Option<Vec<String>>, String> {
        self.live_skill_ids().map(Some)
    }

    async fn model_catalog_overview(
        &self,
        session_id: &str,
    ) -> Result<InteractiveModelCatalog, String> {
        Ok(self.model_selections.get(session_id)?.catalog(
            self.runtime.model_profiles(),
            self.runtime.provider_profiles(),
            self.runtime
                .terminal_model_cards()
                .map_err(|error| error.to_string())?,
            true,
        ))
    }

    async fn terminal_model_card(
        &self,
        target: TerminalModelTarget,
    ) -> Result<TerminalModelCard, String> {
        self.runtime
            .terminal_model_card(&target)
            .map_err(|error| error.to_string())
    }

    async fn provider_model_catalog(
        &self,
        provider: &str,
        refresh: bool,
    ) -> Result<Vec<ProviderModelInfo>, String> {
        let closed = self.model_catalog_closed.read().await;
        if *closed {
            return Err("The terminal is closing.".into());
        }
        self.runtime
            .terminal_model_catalog(provider, refresh)
            .await
            .map_err(|error| interactive_runtime_error(&error))
    }

    async fn finish_model_catalog_reads(&self) {
        // The writer waits for in-process effects to reach their audited outcome.
        // Tokio's fair lock puts later readers behind the shutdown fence.
        *self.model_catalog_closed.write().await = true;
    }

    async fn select_catalog_model(
        &self,
        session_id: &str,
        choice: ModelCatalogSelection,
        events: mpsc::Sender<HostEvent>,
        control: RunControl,
    ) -> Result<ModelCatalogApplied, String> {
        let intent = self.model_selections.begin(session_id)?;
        let saving = matches!(&choice, ModelCatalogSelection::SaveCard(_));
        let (choice, confirmed_route) = match choice {
            ModelCatalogSelection::SaveCard(update) => {
                let _operation = self.operations.enter(false).await?;
                let closed = self.model_catalog_closed.read().await;
                if *closed {
                    return Err("The terminal is closing.".into());
                }
                let card = self
                    .router
                    .scope(
                        events,
                        with_prompt_control(
                            &control,
                            self.runtime
                                .save_terminal_model_card(session_id, update, &control),
                        ),
                    )
                    .await
                    .map_err(|error| interactive_runtime_error(&error))?;
                (
                    ModelCatalogSelection::Saved(card.saved_ref()),
                    Some(card.route),
                )
            }
            ModelCatalogSelection::Configured(profile) => {
                let target = TerminalModelTarget::Configured {
                    profile: profile.clone(),
                };
                let card = self.terminal_model_card(target).await?;
                if card.revision != 0 {
                    (
                        ModelCatalogSelection::Saved(card.saved_ref()),
                        Some(card.route),
                    )
                } else {
                    (ModelCatalogSelection::Configured(profile), None)
                }
            }
            choice => (choice, None),
        };
        let (options, terminal) = self
            .model_selections
            .get(session_id)?
            .catalog_choice(choice)?;
        let route = match confirmed_route {
            Some(route) if options.reasoning_effort.is_none() => route,
            _ => self.resolve_model_choice(session_id, &options, terminal.as_ref(), false)?,
        };
        if saving && control.is_cancelled() {
            return Err("Model settings were saved. Selection was cancelled.".into());
        }
        intent.commit(options, terminal, route, &control)
    }

    async fn save_support_report(
        &self,
        output: PathBuf,
        replace: bool,
        control: RunControl,
    ) -> Result<(), String> {
        crate::support_report::save_interactive(
            crate::support_report::HostFacts::Embedded,
            output,
            replace,
            control,
        )
        .await
    }

    async fn predict_next_prompt(
        &self,
        session_id: &str,
        run_id: &str,
        role: &str,
        model_profile: &str,
    ) -> Result<(Option<String>, Option<u64>), String> {
        self.runtime
            .predict_next_prompt(
                session_id,
                run_id,
                role,
                model_profile,
                colossus_contracts::Actor {
                    actor_type: ActorType::User,
                    id: "cli".into(),
                },
            )
            .await
            .map(|prediction| {
                (
                    prediction.text,
                    prediction.usage.map(|usage| usage.total_tokens),
                )
            })
            .map_err(|error| error.to_string())
    }

    async fn presentation_preferences(&self) -> Result<TerminalPreferences, String> {
        let _presentation = self.operations.enter_presentation().await;
        self.runtime
            .presentation_preferences()
            .map_err(|error| error.to_string())
    }

    async fn session_work_status(
        &self,
        session_id: &str,
    ) -> Result<Option<colossus_tui::SidebarSnapshot>, String> {
        let work = self.session_work(session_id)?;
        Ok(Some(super::sidebar::sidebar_snapshot(
            work,
            None,
            Vec::new(),
        )))
    }

    async fn sidebar_status(
        &self,
        session_id: &str,
    ) -> Result<Option<colossus_tui::SidebarSnapshot>, String> {
        let work = self.session_work(session_id)?;
        let servers = self
            .runtime
            .mcp_servers()
            .map_err(|error| error.to_string())?
            .into_iter()
            .map(|server| (server.name, server.available))
            .collect();
        Ok(Some(super::sidebar::sidebar_snapshot(
            work,
            self.runtime.memory_record_count().ok(),
            servers,
        )))
    }

    async fn subagents(
        &self,
        session_id: &str,
    ) -> Result<Vec<colossus_contracts::SubagentJob>, String> {
        self.runtime
            .list_subagents(Some(session_id), None, 100)
            .map_err(|error| error.to_string())
    }

    async fn subagent_messages(
        &self,
        child_session_id: &str,
    ) -> Result<colossus_contracts::SessionMessagePage, String> {
        self.runtime
            .session_messages_page(child_session_id, None, SESSION_BROWSER_PAGE_LIMIT)
            .map_err(|error| error.to_string())
    }

    async fn sessions(&self) -> Result<Vec<SessionSummary>, String> {
        self.session_catalog(false).await
    }

    async fn session_catalog(&self, archived: bool) -> Result<Vec<SessionSummary>, String> {
        let sessions = self
            .runtime
            .terminal_session_catalog(archived, 100)
            .await
            .map_err(|error| error.to_string())?;
        Ok(root_session_catalogue(
            sessions,
            self.runtime
                .list_subagents(None, None, 1_000)
                .map_err(|error| error.to_string()),
        ))
    }

    async fn preview_session(
        &self,
        session_id: &str,
    ) -> Result<Vec<InteractiveSessionBrowserMessage>, String> {
        self.runtime
            .session_lifecycle(session_id)
            .map_err(|error| error.to_string())?
            .ok_or_else(|| "The selected session was not found.".to_owned())?;
        let mut collector = SessionPreviewCollector::new();
        while collector.wants_older_page() {
            let page = self
                .runtime
                .session_messages_page(
                    session_id,
                    collector.before_sequence(),
                    SESSION_BROWSER_PAGE_LIMIT,
                )
                .map_err(|error| error.to_string())?;
            collector.absorb(page);
        }
        Ok(collector.finish())
    }

    fn close_session_draft(&self, session_id: &str) -> Result<(), String> {
        self.drafts.close(session_id)
    }

    async fn set_session_archived(&self, session_id: &str, archived: bool) -> Result<(), String> {
        let _operation = self.operations.enter(false).await?;
        self.runtime
            .set_session_archived(session_id, archived)
            .map_err(|error| error.to_string())?;
        Ok(())
    }

    async fn bootstrap(&self, request: BootstrapRequest) -> Result<InteractiveSnapshot, String> {
        let fresh_session = request.session_id.is_none() && !request.resume_latest;
        let session_id = if let Some(session_id) = request.session_id {
            session_id
        } else if request.resume_latest {
            self.runtime
                .latest_session()
                .map_err(|error| error.to_string())?
                .id
        } else {
            self.drafts.allocate()?
        };
        let (transcript, pending_sandbox_boundary_acknowledgement) = if fresh_session {
            (empty_transcript(), None)
        } else {
            self.ensure_active_session(&session_id)?;
            (
                self.runtime
                    .session_messages_page(&session_id, None, 100)
                    .map_err(|error| error.to_string())?,
                self.runtime
                    .pending_sandbox_boundary_acknowledgement(&session_id)
                    .map_err(|error| error.to_string())?,
            )
        };
        let preferences = self
            .runtime
            .presentation_preferences()
            .map_err(|error| error.to_string())?;
        let history = self
            .runtime
            .terminal_history(TERMINAL_HISTORY_CAPACITY)
            .map_err(|error| error.to_string())?;
        Ok(InteractiveSnapshot {
            footer: self
                .footer_with_metrics(&session_id, "ready", FooterMetrics::opened(&transcript))
                .await?,
            session_id,
            session_saved: !fresh_session,
            fresh_session,
            workspace: self.runtime.workspace().display().to_string(),
            sandbox_profile: self.runtime.sandbox_profile().to_owned(),
            transcript,
            preferences,
            history,
            completions: terminal_completion_values(
                self.runtime.startup_plugin_skill_ids(),
                &self.themes,
            ),
            security_posture: self.runtime.security_posture().clone(),
            pending_sandbox_boundary_acknowledgement,
        })
    }

    async fn acknowledge_sandbox_boundary(
        &self,
        session_id: &str,
        mode: SandboxBoundaryMode,
        events: mpsc::Sender<HostEvent>,
    ) -> Result<bool, String> {
        let _operation = self.operations.enter(false).await?;
        self.request_sandbox_acknowledgement(session_id, mode, events, &RunControl::default())
            .await
    }

    async fn attach_image(&self, path: &str) -> Result<ModelImageReference, String> {
        let _operation = self.operations.enter(false).await?;
        crate::artifact_commands::import_image_reference(&self.runtime, &PathBuf::from(path))
            .await
            .map_err(|error| error.to_string())
    }

    async fn preview_image(&self, image: &ModelImageReference) -> Result<Vec<u8>, String> {
        let _operation = self.operations.enter(false).await?;
        self.runtime
            .preview_run_input_image(image)
            .await
            .map_err(|error| error.to_string())
    }

    async fn execute_command(
        &self,
        command: RuntimeCommand,
        session_id: &str,
        sticky_skills: &[String],
        submitted_input: Option<String>,
        events: mpsc::Sender<HostEvent>,
        control: RunControl,
    ) -> Result<HostCommandResult, String> {
        let operation = self
            .operations
            .enter(matches!(command, RuntimeCommand::Permissions(Some(_))))
            .await?;
        if command.starts_session_work() {
            self.prepare_draft_for_work(session_id, &events, &control)
                .await?;
            persist_submitted_input(submitted_input, &events, |input| {
                self.append_authorized_history(session_id, input, events.clone(), &control)
            })
            .await;
            if control.is_cancelled() {
                return Err("Session work was cancelled before it started.".into());
            }
        }
        self.router
            .scope(events.clone(), async {
                match command {
                    RuntimeCommand::Shell { command } => self
                        .runtime
                        .run_user_shell(session_id, &command, &control)
                        .await
                        .map(|result| {
                            HostCommandResult::document(super::shell::shell_document(&result))
                        })
                        .map_err(|error| error.to_string()),
                    RuntimeCommand::Known { name, arguments } => {
                        self.runtime
                            .with_model_selection(
                                self.model_selections.get(session_id)?.options,
                                self.execute_known(
                                    &name,
                                    &arguments,
                                    session_id,
                                    sticky_skills,
                                    &events,
                                    &control,
                                ),
                            )
                            .await
                    }
                    RuntimeCommand::Permissions(mode) => {
                        let changed = mode.is_some();
                        if let Some(mode) = mode {
                            operation.apply_permission_change(&control, || {
                                self.approvals.set_mode(mode.into())
                            })?;
                        }
                        let mode = self.approvals.mode();
                        Ok(HostCommandResult {
                            footer: Some(self.footer(session_id, "ready").await?),
                            ..HostCommandResult::document(approval_mode_document(
                                Some(mode),
                                changed,
                            ))
                        })
                    }
                    RuntimeCommand::Plan(command) => self.plan_command(command, session_id).await,
                }
            })
            .await
    }

    async fn prepare_send(
        &self,
        request: &InteractiveRunRequest,
    ) -> Result<SendPreparation, String> {
        let _operation = self.operations.enter(false).await?;
        let session_id = &request.session_id;
        let selection = self.model_selections.get(session_id)?;
        let prompt = request.prompt.trim_start();
        if prompt.is_empty() || prompt.starts_with('@') {
            resolve_turn_prompt(prompt, async { self.live_skill_ids() }).await?;
        }
        let status = self
            .runtime
            .recover_session(
                session_id,
                colossus_runtime::SessionRecoveryAction::PrepareSend {},
            )
            .map_err(|error| error.to_string())?;
        let (terminal_model, saved_model) = match selection.terminal.as_ref() {
            Some((TerminalSelection::Discovered(profile), _)) => (Some(profile.clone()), None),
            Some((TerminalSelection::Saved(model), _)) => (None, Some(Box::new(model.clone()))),
            None => (None, None),
        };
        let inspect = self.runtime.inspect_terminal_replay_setup(
            session_id,
            selection.options.clone(),
            terminal_model,
            saved_model,
        );
        session_recovery::prepare_send(self, session_id, status, selection, async {
            inspect.await.map_err(|error| error.to_string())
        })
        .await
    }

    async fn run_turn(
        &self,
        mut request: InteractiveRunRequest,
        events: mpsc::Sender<HostEvent>,
        control: RunControl,
    ) -> Result<HostRunResult, String> {
        let _operation = self.operations.enter(false).await?;
        let (prompt, explicit_skills) =
            resolve_turn_prompt(&request.prompt, async { self.live_skill_ids() }).await?;
        request.prompt = prompt;
        request.explicit_skills =
            colossus_contracts::merge_plugin_selections(&explicit_skills, &request.explicit_skills);
        let content = interactive_model_content(request.prompt.clone(), request.images.clone());
        let mut observer = ChannelRunObserver {
            sender: events.clone(),
        };
        let selection = self.model_selections.for_turn(&mut request)?;
        self.resolve_model_choice(
            &request.session_id,
            &selection.options,
            selection.terminal.as_ref(),
            true,
        )?;
        self.prepare_draft_for_work(&request.session_id, &events, &control)
            .await?;
        persist_submitted_input(request.submitted_input.take(), &events, |input| {
            self.append_authorized_history(&request.session_id, input, events.clone(), &control)
        })
        .await;
        if control.is_cancelled() {
            return Err("Session work was cancelled before it started.".into());
        }
        let outcome = self
            .router
            .scope(
                events,
                self.with_selected_model(
                    &request.session_id,
                    selection,
                    self.runtime
                        .run_with_mode_with_skills_stream_controlled_content(
                            request.mode,
                            "primary",
                            "You are Colossus.",
                            &content,
                            None,
                            Some(&request.session_id),
                            &request.explicit_skills,
                            &request.sticky_skills,
                            request.include_provider_response_diagnostics,
                            &mut observer,
                            &control,
                        ),
                ),
            )
            .await?;
        let status = match &outcome {
            AgentRunOutcome::Completed { .. } => "ok",
            AgentRunOutcome::Cancelled { .. } => "cancelled",
        };
        let plan = match &outcome {
            AgentRunOutcome::Completed { result } => result.plan.clone(),
            AgentRunOutcome::Cancelled { result } => result.plan.clone(),
        };
        let run_id = match &outcome {
            AgentRunOutcome::Completed { result } => result.run_id.as_str(),
            AgentRunOutcome::Cancelled { result } => result.run_id.as_str(),
        };
        let footer = self
            .footer_with_metrics(&request.session_id, status, FooterMetrics::Exact(run_id))
            .await?;
        Ok(HostRunResult {
            outcome,
            footer,
            plan_selection: plan.map_or(PlanSelectionUpdate::Unchanged, |plan| {
                PlanSelectionUpdate::Set(Box::new(plan))
            }),
        })
    }

    async fn run_plan_execution(
        &self,
        request: InteractivePlanExecutionRequest,
        events: mpsc::Sender<HostEvent>,
        control: RunControl,
    ) -> Result<HostPlanExecutionResult, String> {
        let _operation = self.operations.enter(false).await?;
        let selected = approved_plan_at_revision(
            self.runtime
                .get_plan(&request.plan_id)
                .map_err(|error| error.to_string())?,
            &request.plan_id,
            &request.session_id,
            request.revision,
        )?;
        let mut fallback_footer = self
            .footer_with_metrics(&request.session_id, "executing", FooterMetrics::Unavailable)
            .await?;
        let mut observer = ChannelRunObserver {
            sender: events.clone(),
        };
        let selection = self.model_selections.get(&request.session_id)?;
        let outcome = self
            .router
            .scope(
                events,
                self.with_selected_model(
                    &request.session_id,
                    selection.into(),
                    self.runtime.execute_plan_stream_controlled(
                        "primary",
                        &request.session_id,
                        &request.plan_id,
                        request.revision,
                        request.strategy,
                        None,
                        &mut observer,
                        &control,
                    ),
                ),
            )
            .await;
        let outcome = match outcome {
            Ok(outcome) => outcome,
            Err(error) => {
                fallback_footer.status = "failed".into();
                let readback = self
                    .runtime
                    .get_plan(&selected.id)
                    .map_err(|read_error| read_error.to_string());
                let (footer, footer_warning) = match self
                    .footer_with_metrics(&request.session_id, "failed", FooterMetrics::Unavailable)
                    .await
                {
                    Ok(footer) => (footer, None),
                    Err(footer_error) => (fallback_footer, Some(footer_error)),
                };
                let mut result = host_plan_execution_failure(selected, readback, error, footer);
                if let Some(footer_error) = footer_warning {
                    append_footer_warning(&mut result, footer_error);
                }
                return Ok(result);
            }
        };
        let status = match &outcome {
            PlanExecutionOutcome::CancelledBeforeStart { .. } => "cancelled",
            PlanExecutionOutcome::Direct {
                terminal: ControlledAgentTerminal::Completed { .. },
                ..
            }
            | PlanExecutionOutcome::Goal {
                terminal: GoalRunOutcome::Completed { .. },
                ..
            } => "ok",
            PlanExecutionOutcome::Direct {
                terminal: ControlledAgentTerminal::Cancelled { .. },
                ..
            }
            | PlanExecutionOutcome::Goal {
                terminal: GoalRunOutcome::Cancelled { .. },
                ..
            } => "cancelled",
            PlanExecutionOutcome::Direct {
                terminal: ControlledAgentTerminal::Failed { .. },
                ..
            }
            | PlanExecutionOutcome::Goal {
                terminal: GoalRunOutcome::Failed { .. },
                ..
            } => "failed",
        };
        let (footer, footer_warning) = match self
            .footer_with_metrics(&request.session_id, status, plan_usage_selection(&outcome))
            .await
        {
            Ok(footer) => (footer, None),
            Err(error) => {
                fallback_footer.status = status.into();
                (fallback_footer, Some(error))
            }
        };
        let mut result = host_plan_execution_result(outcome, footer)?;
        if let Some(error) = footer_warning {
            append_footer_warning(&mut result, error);
        }
        Ok(result)
    }

    async fn append_history(
        &self,
        session_id: &str,
        entry: String,
        events: mpsc::Sender<HostEvent>,
    ) -> Result<(), String> {
        let boundary = if self.drafts.contains(session_id)? {
            self.runtime
                .terminal_draft_presentation_boundary(session_id)
        } else {
            self.runtime
                .pending_sandbox_boundary_acknowledgement(session_id)
        }
        .map_err(|error| error.to_string())?;
        if boundary == Some(SandboxBoundaryMode::DangerFullAccess) {
            // The TUI already remembers the submitted line for local recall.
            return Ok(());
        }
        self.append_authorized_history(session_id, entry, events, &RunControl::default())
            .await
    }

    async fn save_preferences(
        &self,
        session_id: &str,
        mut preferences: TerminalPreferences,
        events: mpsc::Sender<HostEvent>,
        control: RunControl,
    ) -> Result<TerminalPreferences, String> {
        let _operation = self.operations.enter(false).await?;
        self.update_terminal_preferences(session_id, &events, &control, |current| {
            preserve_model_opt_out(&mut preferences, current);
            Ok(preferences)
        })
        .await
    }

    async fn older_messages(
        &self,
        session_id: &str,
        before_sequence: u64,
    ) -> Result<colossus_contracts::SessionMessagePage, String> {
        self.runtime
            .session_messages_page(session_id, Some(before_sequence), 100)
            .map_err(|error| error.to_string())
    }
}
