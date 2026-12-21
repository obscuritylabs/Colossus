use super::*;
use crate::support_report::{HostFacts, WorkerObservation};
use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use integrations::{pull_request_arguments, pull_request_document};
use std::sync::atomic::AtomicBool;
use uuid::Uuid;

const MODEL_PICKER_WORKER_DEADLINE: Duration = Duration::from_secs(5);
const MODEL_CARDS_WORKER_UPDATE_REQUIRED: &str =
    "This worker does not support saved model cards. Update and restart the worker to use them.";

pub(super) fn worker_run_outcome(
    outcome: Result<AgentRunOutcome, WorkerError>,
    session_id: &str,
) -> Result<AgentRunOutcome, String> {
    match outcome {
        Ok(outcome) => Ok(outcome),
        Err(WorkerError::Cancelled) => Ok(AgentRunOutcome::Cancelled {
            result: AgentRunCancellation {
                run_id: Uuid::now_v7().to_string(),
                session_id: session_id.into(),
                turn: 1,
                plan: None,
                event_count: 0,
                elapsed_seconds: 0.0,
            },
        }),
        Err(error) => Err(error.to_string()),
    }
}

pub(super) fn worker_plan_execution_outcome(
    outcome: Result<PlanExecutionOutcome, WorkerError>,
    selected: &PlanRecord,
) -> Result<PlanExecutionOutcome, String> {
    match outcome {
        Ok(outcome) => Ok(outcome),
        Err(WorkerError::Cancelled) => Ok(PlanExecutionOutcome::CancelledBeforeStart {
            plan: selected.clone(),
        }),
        Err(error) => Err(error.to_string()),
    }
}

pub(super) fn parse_toggle(value: &str, current: bool) -> Result<bool, String> {
    match value.trim() {
        "on" => Ok(true),
        "off" => Ok(false),
        "toggle" => Ok(!current),
        "" => Ok(current),
        _ => Err("expected on, off, or toggle".into()),
    }
}

struct WorkerChannelObserver {
    sender: mpsc::Sender<HostEvent>,
}

struct PreviewWorkerObserver;

#[async_trait]
impl RunEventObserver for PreviewWorkerObserver {
    async fn observe(&mut self, _event: RunEventEnvelope) -> Result<(), ModelProviderError> {
        Ok(())
    }
}

struct PreviewWorkerPrompts;

#[async_trait]
impl WorkerPromptHandler for PreviewWorkerPrompts {
    async fn prompt(&self, _prompt: WorkerPrompt) -> Result<Option<String>, WorkerError> {
        Ok(None)
    }
}

#[async_trait]
impl RunEventObserver for WorkerChannelObserver {
    async fn observe(&mut self, event: RunEventEnvelope) -> Result<(), ModelProviderError> {
        self.sender
            .send(HostEvent::Run(event))
            .await
            .map_err(|_| ModelProviderError::Failed("terminal event loop disconnected".into()))
    }
}

pub(super) struct TuiWorkerPromptHandler {
    pub(super) sender: mpsc::Sender<HostEvent>,
}

#[async_trait]
impl WorkerPromptHandler for TuiWorkerPromptHandler {
    async fn notice(&self, notice: ApprovalReviewNotice) -> Result<(), WorkerError> {
        let document = match notice {
            ApprovalReviewNotice::AutomaticApproval { notice } => {
                automatic_approval_document(&notice)
            }
            ApprovalReviewNotice::RiskReviewFallback { notice } => {
                risk_review_fallback_document(&notice)
            }
        };
        // The worker already durably recorded the review result. Rendering its
        // notice is best-effort, so a full or closed TUI queue cannot fail the run.
        let _ = self.sender.try_send(HostEvent::Notice(document));
        Ok(())
    }

    async fn prompt(&self, prompt: WorkerPrompt) -> Result<Option<String>, WorkerError> {
        let (kind, document) = match prompt.kind {
            WorkerPromptKind::Approval => {
                let actor = prompt
                    .details
                    .get("actor")
                    .and_then(Value::as_object)
                    .map(|actor| {
                        let kind = actor
                            .get("actor_type")
                            .and_then(Value::as_str)
                            .unwrap_or("unknown")
                            .replace('_', " ");
                        let id = actor.get("id").and_then(Value::as_str).unwrap_or("unknown");
                        format!("{kind} · {id}")
                    });
                let action = prompt
                    .details
                    .get("action")
                    .and_then(Value::as_str)
                    .unwrap_or("effect");
                let resource = prompt
                    .details
                    .get("resource")
                    .and_then(Value::as_str)
                    .unwrap_or("configured resource");
                let reason = prompt
                    .details
                    .get("reason")
                    .and_then(Value::as_str)
                    .unwrap_or(&prompt.question);
                let risk = prompt.details.get("risk").and_then(Value::as_object);
                let risk_reason = risk
                    .and_then(|risk| risk.get("reason"))
                    .and_then(Value::as_str);
                let risk_level = risk
                    .and_then(|risk| risk.get("level"))
                    .and_then(Value::as_str);
                let risk_summary =
                    colossus_presentation::approval_risk_summary(risk_level, risk_reason);
                let mut details = Vec::new();
                if let Some(actor) = actor {
                    details.push(("Requested by".into(), actor));
                }
                details.extend([
                    ("Action".into(), action.into()),
                    ("Resource".into(), resource.into()),
                    ("Policy".into(), reason.into()),
                    (
                        "Reason — agent-provided".into(),
                        "Task-specific reason unavailable".into(),
                    ),
                ]);
                if let Some(risk_reason) = risk_reason {
                    let risk_level = risk_level.unwrap_or("not assessed");
                    details.push(("Risk review".into(), format!("{risk_level}: {risk_reason}")));
                }
                let content =
                    bounded_approval_content(prompt.details.get("content").unwrap_or(&Value::Null))
                        .map_err(|error| WorkerError::Protocol(error.to_string()))?;
                let child = prompt
                    .details
                    .get("code_cell")
                    .filter(|value| !value.is_null())
                    .map(|value| {
                        serde_json::from_value::<colossus_contracts::CodeCellLineage>(value.clone())
                    })
                    .transpose()
                    .map_err(|_| WorkerError::Protocol("invalid code-cell lineage".into()))?;
                let document = if let Some(context) = &prompt.command_context {
                    colossus_presentation::command_approval_document(
                        context,
                        Some(reason),
                        risk_summary.as_deref(),
                        true,
                    )
                    .map_err(|error| WorkerError::Protocol(error.to_string()))?
                } else {
                    PresentationDocument::from_block(PresentationBlock::Card {
                        title: prompt.title.clone(),
                        tone: PresentationTone::Warning,
                        body: vec![
                            PresentationBlock::KeyValue(details),
                            PresentationBlock::Code {
                                language: Some("exact prepared request".into()),
                                content,
                            },
                        ],
                    })
                };
                (
                    InteractivePromptKind::Approval,
                    with_code_cell_approval(
                        document,
                        child.map(|child| {
                            child.approval_label_for_call(
                                prompt.details.get("causation_id").and_then(Value::as_str),
                            )
                        }),
                    ),
                )
            }
            WorkerPromptKind::SandboxBoundaryAcknowledgement => {
                let mode = serde_json::from_value::<SandboxBoundaryMode>(
                    prompt.details.get("mode").cloned().ok_or_else(|| {
                        WorkerError::Protocol("sandbox boundary prompt omitted its mode".into())
                    })?,
                )
                .map_err(|error| WorkerError::Protocol(error.to_string()))?;
                let (placeholder_tx, _placeholder_rx) = oneshot::channel();
                let expected = sandbox_boundary_prompt(mode, placeholder_tx);
                if prompt.title != expected.title
                    || prompt.choices != expected.choices
                    || prompt.allow_free_form
                {
                    return Err(WorkerError::Protocol(
                        "worker sent a noncanonical sandbox boundary prompt".into(),
                    ));
                }
                (expected.kind, expected.document)
            }
            WorkerPromptKind::TerminalDraftPreferencesAcknowledgement => {
                let (placeholder_tx, _placeholder_rx) = oneshot::channel();
                let expected = draft_preferences_prompt(placeholder_tx);
                if prompt.title != expected.title
                    || prompt.choices != expected.choices
                    || prompt.allow_free_form
                    || prompt.command_context.is_some()
                    || !prompt.details.is_null()
                {
                    return Err(WorkerError::Protocol(
                        "worker sent a noncanonical terminal settings prompt".into(),
                    ));
                }
                (expected.kind, expected.document)
            }
            WorkerPromptKind::UserInput => {
                let mut body = vec![PresentationBlock::Markdown(prompt.question.clone())];
                if !prompt.details.is_null() {
                    body.extend(document_from_json(&prompt.details, None).blocks);
                }
                (
                    InteractivePromptKind::UserInput,
                    PresentationDocument::from_block(PresentationBlock::Card {
                        title: prompt.title.clone(),
                        tone: PresentationTone::Neutral,
                        body,
                    }),
                )
            }
        };
        let (response_tx, response_rx) = oneshot::channel();
        self.sender
            .send(prompt_event(InteractivePrompt {
                id: prompt.prompt_id,
                kind,
                title: prompt.title.clone(),
                document,
                choices: prompt.choices,
                initial_choice: None,
                allow_free_form: prompt.allow_free_form,
                response: response_tx,
            }))
            .await
            .map_err(|_| WorkerError::Unavailable("interactive client disconnected".into()))?;
        match tokio::time::timeout(INTERACTIVE_PROMPT_TIMEOUT, response_rx)
            .await
            .map_err(|_| WorkerError::Protocol("interactive prompt timed out".into()))?
            .map_err(|_| WorkerError::Protocol("interactive prompt was dropped".into()))?
        {
            PromptResponse::Answer(answer) => Ok(Some(answer)),
            PromptResponse::Cancelled => Ok(None),
        }
    }
}

/// Worker-backed application adapter with the same TUI state and documents as embedded mode.
pub(crate) struct WorkerInteractiveHost {
    client: Arc<WorkerClient>,
    worker_observation: Mutex<WorkerObservation>,
    supports_model_cards: AtomicBool,
    themes: ThemeLibrary,
    model_selections: ModelSelections,
    approval_mode: HostApprovalModes,
    operations: HostOperationGate,
    drafts: SessionDrafts,
    sandbox_boundary_acknowledgements: Mutex<BTreeMap<String, SandboxBoundaryAcknowledgement>>,
}

impl WorkerInteractiveHost {
    pub(crate) fn new(
        client: WorkerClient,
        themes: ThemeLibrary,
        approval_mode: Option<ApprovalMode>,
    ) -> Self {
        Self {
            client: Arc::new(client),
            worker_observation: Mutex::new(WorkerObservation::Unobserved),
            supports_model_cards: AtomicBool::new(false),
            themes,
            model_selections: ModelSelections::default(),
            approval_mode: HostApprovalModes::new(approval_mode),
            operations: HostOperationGate::default(),
            drafts: SessionDrafts::default(),
            sandbox_boundary_acknowledgements: Mutex::new(BTreeMap::new()),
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
                let session: SessionSummary = serde_json::from_value(
                    self.value(WorkerOperation::TuiSessionMaterialize {
                        session_id: session_id.into(),
                    })
                    .await?,
                )
                .map_err(|error| error.to_string())?;
                if session.id != session_id {
                    return Err("The worker returned another session when saving the draft.".into());
                }
                Ok(())
            })
            .await?;
        if !control.is_cancelled()
            && let Some(mode) = self
                .pending_sandbox_boundary_acknowledgement(session_id)
                .await?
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
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct AcknowledgementResult {
            acknowledged: bool,
            #[serde(default)]
            sandbox_boundary_acknowledgement: Option<SandboxBoundaryAcknowledgement>,
        }

        let mut observer = WorkerChannelObserver {
            sender: events.clone(),
        };
        let prompts = TuiWorkerPromptHandler { sender: events };
        let result = self
            .call_worker_interactive::<AcknowledgementResult>(
                WorkerOperation::RunInteractive {
                    model_options: None,
                    terminal_model: None,
                    saved_terminal_model: None,
                    request: InteractiveWorkerRequest::SandboxBoundaryAcknowledge {
                        session_id: session_id.into(),
                        mode,
                    },
                    approval_mode: self.interactive_approval_mode()?,
                    sandbox_boundary_acknowledgement: None,
                },
                &mut observer,
                &prompts,
                control,
            )
            .await
            .map_err(|error| error.to_string())?;
        if !result.acknowledged {
            if result.sandbox_boundary_acknowledgement.is_some() {
                return Err("worker returned a capability for a rejected acknowledgement".into());
            }
            return Ok(false);
        }
        let acknowledgement = result
            .sandbox_boundary_acknowledgement
            .ok_or_else(|| "worker returned an invalid sandbox boundary capability".to_owned())?;
        self.sandbox_boundary_acknowledgements
            .lock()
            .map_err(|_| "sandbox boundary acknowledgement lock is poisoned".to_owned())?
            .insert(session_id.into(), acknowledgement);
        Ok(true)
    }

    fn approval_mode(&self) -> Result<Option<ApprovalMode>, String> {
        self.approval_mode.snapshot().map(|snapshot| snapshot.mode)
    }

    fn set_approval_mode(&self, mode: ApprovalMode) -> Result<(), String> {
        self.approval_mode.set(mode)
    }

    fn interactive_approval_mode(&self) -> Result<Option<WorkerApprovalMode>, String> {
        self.approval_mode()
            .map(|mode| mode.map(ApprovalMode::worker_mode))
    }

    fn sandbox_boundary_acknowledgement(
        &self,
        session_id: &str,
    ) -> Result<Option<SandboxBoundaryAcknowledgement>, String> {
        self.sandbox_boundary_acknowledgements
            .lock()
            .map_err(|_| "sandbox boundary acknowledgement lock is poisoned".to_owned())
            .map(|acknowledgements| acknowledgements.get(session_id).cloned())
    }

    async fn pending_sandbox_boundary_acknowledgement(
        &self,
        session_id: &str,
    ) -> Result<Option<SandboxBoundaryMode>, String> {
        if self.sandbox_boundary_acknowledgement(session_id)?.is_some() {
            return Ok(None);
        }
        serde_json::from_value(
            self.value(WorkerOperation::SandboxBoundaryStatus {
                session_id: session_id.into(),
            })
            .await?,
        )
        .map_err(|error| error.to_string())
    }

    async fn value(&self, operation: WorkerOperation) -> Result<Value, String> {
        let selected = match &operation {
            WorkerOperation::GoalRun { session_id, .. }
            | WorkerOperation::ResearchRun {
                session_id: Some(session_id),
                ..
            } => {
                self.model_selections
                    .get(session_id)?
                    .options
                    .tool_interface
            }
            _ => None,
        };
        let outcome = match selected {
            Some(interface) => {
                self.client
                    .as_ref()
                    .clone()
                    .with_tool_interface(Some(interface))
                    .call(operation)
                    .await
            }
            None => self.client.call(operation).await,
        };
        self.record_worker_observation(&outcome);
        outcome.map_err(|error| error.to_string())
    }

    fn supports_model_cards(&self) -> bool {
        self.supports_model_cards.load(Ordering::Relaxed)
    }

    async fn live_skill_ids(&self) -> Result<Vec<String>, String> {
        let skills = self.value(WorkerOperation::PluginsInventory).await?;
        Ok(skills
            .as_array()
            .into_iter()
            .flatten()
            .filter(|plugin| plugin.get("available").and_then(Value::as_bool) == Some(true))
            .flat_map(|plugin| {
                plugin
                    .get("skills")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
            })
            .filter_map(|skill| skill.get("id").and_then(Value::as_str))
            .map(str::to_owned)
            .collect())
    }

    async fn call_worker_interactive<T: serde::de::DeserializeOwned>(
        &self,
        operation: WorkerOperation,
        observer: &mut dyn RunEventObserver,
        prompts: &dyn WorkerPromptHandler,
        control: &RunControl,
    ) -> Result<T, WorkerError> {
        let outcome = self
            .client
            .call_interactive(operation, observer, prompts, control)
            .await;
        self.record_worker_observation(&outcome);
        outcome
    }

    fn record_worker_observation<T>(&self, outcome: &Result<T, WorkerError>) {
        if let Ok(mut observation) = self.worker_observation.lock() {
            observation.record(outcome);
        }
    }

    async fn document(
        &self,
        operation: WorkerOperation,
        title: Option<&str>,
    ) -> Result<HostCommandResult, String> {
        Ok(HostCommandResult::document(document_from_json(
            &self.value(operation).await?,
            title,
        )))
    }

    async fn integration_command(
        &self,
        arguments: &str,
        events: &mpsc::Sender<HostEvent>,
        control: &RunControl,
    ) -> Result<HostCommandResult, String> {
        let (command, input) = arguments
            .split_once(char::is_whitespace)
            .unwrap_or((arguments, ""));
        match command {
            "call" => {
                let arguments = pull_request_arguments(input)?;
                let mut observer = WorkerChannelObserver {
                    sender: events.clone(),
                };
                let prompts = TuiWorkerPromptHandler {
                    sender: events.clone(),
                };
                let result = with_prompt_control(
                    control,
                    self.call_worker_interactive(
                        WorkerOperation::RunInteractive {
                            model_options: None,
                            terminal_model: None,
                            saved_terminal_model: None,
                            request: InteractiveWorkerRequest::GitHubPullRequest { arguments },
                            approval_mode: self.interactive_approval_mode()?,
                            sandbox_boundary_acknowledgement: None,
                        },
                        &mut observer,
                        &prompts,
                        control,
                    ),
                )
                .await
                .map_err(|error| error.to_string())?;
                Ok(HostCommandResult::document(pull_request_document(&result)))
            }
            "show" if !input.trim().is_empty() => {
                self.document(
                    WorkerOperation::IntegrationGet {
                        name: input.trim().into(),
                    },
                    Some("Integration"),
                )
                .await
            }
            _ => Err("/integration expects show or call github.pull_request JSON".into()),
        }
    }

    async fn session_work(&self, session_id: &str) -> Result<WorkStateSnapshot, String> {
        if self.drafts.contains(session_id)? {
            return Ok(empty_work(session_id));
        }
        serde_json::from_value(
            self.value(WorkerOperation::WorkState {
                session_id: session_id.into(),
            })
            .await?,
        )
        .map_err(|error| error.to_string())
    }

    async fn configured_models(&self) -> Result<Vec<ProviderRoute>, String> {
        serde_json::from_value(self.value(WorkerOperation::ModelProfiles).await?)
            .map_err(|error| error.to_string())
    }
    async fn default_model_route(&self) -> Result<ProviderRoute, String> {
        serde_json::from_value(
            self.value(WorkerOperation::ProviderRoute {
                role: "primary".into(),
            })
            .await?,
        )
        .map_err(|error| error.to_string())
    }

    async fn resolve_model_choice(
        &self,
        session_id: &str,
        options: &WorkflowAgentOptions,
        terminal: Option<&TerminalSelection>,
        use_pinned: bool,
    ) -> Result<ProviderRoute, String> {
        let operation = match terminal {
            Some(TerminalSelection::Discovered(profile)) => {
                Some(WorkerOperation::TerminalModelRoute {
                    session_id: session_id.into(),
                    profile: profile.clone(),
                    reasoning_effort: options.reasoning_effort,
                    use_pinned,
                })
            }
            Some(TerminalSelection::Saved(model)) => {
                if !self.supports_model_cards() {
                    return Err(MODEL_CARDS_WORKER_UPDATE_REQUIRED.into());
                }
                Some(WorkerOperation::SavedTerminalModelRoute {
                    model: model.clone(),
                    reasoning_effort: options.reasoning_effort,
                })
            }
            None => None,
        };
        if let Some(operation) = operation {
            return serde_json::from_value(self.value(operation).await?)
                .map_err(|error| error.to_string());
        }
        let default = self.default_model_route().await?;
        let configured = if options.model_profile.is_some() {
            self.configured_models().await?
        } else {
            Vec::new()
        };
        selected_route(default, &configured, options)
    }

    async fn selected_model_route(
        &self,
        session_id: &str,
        selection: &mut ModelSelection,
    ) -> Result<ProviderRoute, String> {
        match &selection.terminal {
            Some((choice @ TerminalSelection::Saved(_), fallback)) => {
                let Ok(Ok(route)) = tokio::time::timeout(
                    MODEL_PICKER_WORKER_DEADLINE,
                    self.resolve_model_choice(session_id, &selection.options, Some(choice), false),
                )
                .await
                else {
                    return Ok(fallback.clone());
                };
                self.model_selections
                    .remember_saved_route(session_id, selection, &route);
                Ok(route)
            }
            Some((_, route)) => Ok(route.clone()),
            None => {
                self.resolve_model_choice(session_id, &selection.options, None, false)
                    .await
            }
        }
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
        let route = self
            .selected_model_route(session_id, &mut selection)
            .await?;
        let (context, usage, message_count) = match metrics {
            FooterMetrics::Opened { message_count } => (None, None, message_count),
            _ if self.drafts.contains(session_id)? => (None, None, 0),
            _ => {
                // The optional context metric uses a separate, ordinary worker
                // request with its own policy boundary. A denial here must not
                // replace a completed interactive run with a footer error.
                let context = self
                    .value(WorkerOperation::ContextStatus {
                        session_id: session_id.into(),
                        role: "primary".into(),
                    })
                    .await
                    .ok()
                    .and_then(|value| serde_json::from_value::<ContextStatus>(value).ok());
                let session: SessionSummary = serde_json::from_value(
                    self.value(WorkerOperation::SessionGet {
                        session_id: session_id.into(),
                    })
                    .await?,
                )
                .map_err(|error| error.to_string())?;
                let usage_run_id = metrics.run_id(session.last_run_id.as_deref());
                let usage = if let Some(run_id) = usage_run_id {
                    self.value(WorkerOperation::RunTokenUsage {
                        session_id: session_id.into(),
                        run_id: run_id.into(),
                    })
                    .await
                    .ok()
                    .and_then(|value| serde_json::from_value::<RunTokenUsage>(value).ok())
                    .filter(|usage| usage.session_id == session_id && usage.run_id == run_id)
                } else {
                    None
                };
                (context, usage, session.message_count)
            }
        };
        let approval = self.approval_mode.snapshot()?;
        Ok(FooterState {
            role: route.role.clone(),
            route: route_label(&route, selection.terminal_choice()),
            model_revision: selection.revision,
            context: context
                .map(|context| (context.token_estimate, route.limits.input_budget_tokens)),
            usage,
            message_count,
            status: status.into(),
            approval_mode: approval
                .mode
                .map(ApprovalMode::as_str)
                .unwrap_or("worker-default")
                .into(),
            approval_mode_revision: approval.revision,
        })
    }

    async fn session_lifecycle(
        &self,
        session_id: &str,
    ) -> Result<Option<colossus_contracts::SessionLifecycle>, String> {
        let lifecycle: Option<colossus_contracts::SessionLifecycle> = serde_json::from_value(
            self.value(WorkerOperation::SessionLifecycle {
                session_id: session_id.into(),
            })
            .await?,
        )
        .map_err(|error| error.to_string())?;
        if lifecycle
            .as_ref()
            .is_some_and(|lifecycle| lifecycle.session_id != session_id)
        {
            return Err("The host returned another session's archive lifecycle.".into());
        }
        Ok(lifecycle)
    }

    async fn ensure_active_session(&self, session_id: &str) -> Result<(), String> {
        let lifecycle = self
            .session_lifecycle(session_id)
            .await?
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
        self.ensure_active_session(&session_id).await?;
        let page = serde_json::from_value::<SessionMessagePage>(
            self.value(WorkerOperation::SessionMessagesPage {
                session_id: session_id.clone(),
                before_sequence: None,
                limit: 100,
            })
            .await?,
        )
        .map_err(|error| error.to_string())?;
        let pending_sandbox_boundary_acknowledgement = self
            .pending_sandbox_boundary_acknowledgement(&session_id)
            .await?;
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

    async fn resume_session(
        &self,
        arguments: &str,
        current_session_id: &str,
        events: &mpsc::Sender<HostEvent>,
    ) -> Result<HostCommandResult, String> {
        let argument = arguments.trim();
        if !argument.is_empty() && argument.parse::<usize>().is_err() {
            return self.switch_session(argument.into()).await;
        }
        let limit = argument.parse::<usize>().unwrap_or(10).clamp(1, 100);
        let sessions = resumable_sessions(
            serde_json::from_value::<Vec<SessionSummary>>(
                self.value(WorkerOperation::SessionList { limit: 100 })
                    .await?,
            )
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
        let mut entries = Vec::with_capacity(sessions.len());
        for summary in sessions {
            let preview = self.session_preview(&summary.id).await;
            entries.push(session_browser_entry(summary, preview));
        }
        let Some(selected) = browse_sessions(events, current_session_id, entries).await? else {
            return Ok(HostCommandResult::document(PresentationDocument::new()));
        };
        self.switch_session(selected).await
    }

    /// Page backward past tool records until the bounded preview is complete.
    async fn session_preview(&self, session_id: &str) -> Vec<InteractiveSessionBrowserMessage> {
        let mut collector = SessionPreviewCollector::new();
        while collector.wants_older_page() {
            let page = self
                .value(WorkerOperation::SessionMessagesPage {
                    session_id: session_id.into(),
                    before_sequence: collector.before_sequence(),
                    limit: SESSION_BROWSER_PAGE_LIMIT,
                })
                .await
                .ok()
                .and_then(|value| serde_json::from_value::<SessionMessagePage>(value).ok());
            match page {
                Some(page) => collector.absorb(page),
                None => collector.stop(),
            }
        }
        collector.finish()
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
        let current = self.presentation_preferences().await?;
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

    async fn draft_presentation_boundary(
        &self,
        session_id: &str,
    ) -> Result<Option<SandboxBoundaryMode>, String> {
        serde_json::from_value(
            self.value(WorkerOperation::TuiDraftPresentationBoundaryStatus {
                session_id: session_id.into(),
            })
            .await?,
        )
        .map_err(|error| error.to_string())
    }

    async fn update_terminal_preferences(
        &self,
        session_id: &str,
        events: &mpsc::Sender<HostEvent>,
        control: &RunControl,
        update: impl FnOnce(&TerminalPreferences) -> Result<TerminalPreferences, String> + Send,
    ) -> Result<TerminalPreferences, String> {
        if control.is_cancelled() {
            return Err("Terminal settings save was cancelled.".into());
        }
        let draft = self.drafts.contains(session_id)?;
        let may_prompt = draft
            && self
                .draft_presentation_boundary(session_id)
                .await?
                .is_some();
        let presentation = self.operations.enter_presentation().await;
        let edit = self.operations.edit_preferences().await;
        if control.is_cancelled() || (draft && !self.drafts.contains(session_id)?) {
            return Err("Terminal settings save was cancelled.".into());
        }
        let current = self.presentation_preferences().await?;
        let preferences = update(&current)?;
        let (request, acknowledgement) = if draft {
            (
                InteractiveWorkerRequest::TuiDraftPresentationSave {
                    session_id: session_id.into(),
                    preferences,
                    expected_preferences: Box::new(current),
                },
                None,
            )
        } else {
            (
                InteractiveWorkerRequest::PresentationSave {
                    session_id: session_id.into(),
                    preferences,
                },
                self.sandbox_boundary_acknowledgement(session_id)?,
            )
        };
        if may_prompt {
            // A draft prompt never holds the edit guards. The worker compares
            // the exact staging profile at commit after the user's decision.
            drop(edit);
            drop(presentation);
        }
        let mut observer = WorkerChannelObserver {
            sender: events.clone(),
        };
        let prompts = TuiWorkerPromptHandler {
            sender: events.clone(),
        };
        self.call_worker_interactive(
            WorkerOperation::RunInteractive {
                model_options: None,
                terminal_model: None,
                saved_terminal_model: None,
                request,
                approval_mode: self.interactive_approval_mode()?,
                sandbox_boundary_acknowledgement: acknowledgement,
            },
            &mut observer,
            &prompts,
            control,
        )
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
        let mut observer = WorkerChannelObserver {
            sender: events.clone(),
        };
        let prompts = TuiWorkerPromptHandler { sender: events };
        self.call_worker_interactive::<String>(
            WorkerOperation::RunInteractive {
                model_options: None,
                terminal_model: None,
                saved_terminal_model: None,
                request: InteractiveWorkerRequest::PresentationHistoryAppend {
                    session_id: session_id.into(),
                    entry,
                },
                approval_mode: self.interactive_approval_mode()?,
                sandbox_boundary_acknowledgement: self
                    .sandbox_boundary_acknowledgement(session_id)?,
            },
            &mut observer,
            &prompts,
            control,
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
            let ping = self.value(WorkerOperation::Ping).await?;
            let mut selection = self.model_selections.get(session_id)?;
            let launch = self.client.default_tool_interface();
            if name == "tools"
                && crate::terminal_tools::legacy_direct(
                    &ping,
                    selection.options.tool_interface.or(launch),
                )
            {
                return self
                    .document(WorkerOperation::ToolsList, Some("Tools"))
                    .await;
            }
            let (mut profile, research_default) = crate::worker_interface_profiles(&ping, launch)?;
            if name == "tools" {
                let route = self
                    .selected_model_route(session_id, &mut selection)
                    .await?;
                selection.apply_interface_model(&mut profile, std::slice::from_ref(&route));
                let tools = crate::terminal_tools::list(
                    &profile,
                    selection.options.tool_interface,
                    route.capabilities,
                    &ping["workspace_capabilities"],
                    async || self.value(WorkerOperation::ToolsList).await,
                )
                .await?;
                return Ok(HostCommandResult::document(document_from_json(
                    &tools,
                    Some("Tools"),
                )));
            }
            if selection.terminal.is_some() || selection.options.model_profile.is_some() {
                selection.apply_interface_model(&mut profile, &self.configured_models().await?);
            }
            return self.model_selections.tool_interface_command(
                session_id,
                arguments,
                &profile,
                research_default,
                &ping["workspace_capabilities"],
            );
        }
        if name == "model" || name == "effort" {
            let models = self.configured_models().await?;
            let current = self.model_selections.get(session_id)?;
            match select_model_options(name, arguments, &current, &models, events).await? {
                Some(ModelOptionSelection::Model(choice)) => {
                    self.select_catalog_model(session_id, choice, events.clone(), control.clone())
                        .await?;
                }
                Some(ModelOptionSelection::Effort(effort)) => {
                    let intent = self.model_selections.begin(session_id)?;
                    let (options, terminal) =
                        self.model_selections.get(session_id)?.effort_choice(effort);
                    let route = self
                        .resolve_model_choice(session_id, &options, terminal.as_ref(), true)
                        .await?;
                    intent.commit(options, terminal, route, control)?;
                }
                None => {}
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
                let route = self.selected_model_route(session_id, &mut selection).await?;
                Ok(HostCommandResult::document(document_from_json(
                    &serde_json::to_value(route).map_err(|error| error.to_string())?,
                    Some("Active model route"),
                )))
            }
            "models" => {
                let profile = doctor_profile(arguments, "models")?;
                let value = self
                    .value(WorkerOperation::ModelDoctor {
                        profile: profile.map(str::to_owned),
                        include_provider_response: true,
                    })
                    .await?;
                Ok(HostCommandResult::document(model_diagnostics_document(
                    &value,
                )?))
            }
            "provider" => {
                let profile = doctor_profile(arguments, "provider")?;
                self.document(
                    WorkerOperation::ProviderDoctor {
                        profile: profile.map(str::to_owned),
                        include_provider_response: true,
                    },
                    Some("Provider diagnostics"),
                )
                .await
            }
            "sessions" => {
                self.document(WorkerOperation::SessionList { limit: 20 }, Some("Sessions"))
                    .await
            }
            "session" => match arguments.trim() {
                "" | "show" if self.drafts.contains(session_id)? => Ok(HostCommandResult::document(
                    PresentationDocument::from_block(PresentationBlock::Text("This conversation is an unsaved draft.".into())),
                )),
                "" | "show" => {
                    self.document(
                        WorkerOperation::SessionGet {
                            session_id: session_id.into(),
                        },
                        Some("Active session"),
                    )
                    .await
                }
                "new" => {
                    let session: SessionSummary = serde_json::from_value(
                        self.value(WorkerOperation::SessionCreate { title: None })
                            .await?,
                    )
                    .map_err(|error| error.to_string())?;
                    self.switch_session(session.id).await
                }
                "resume" => self.resume_session("", session_id, events).await,
                arguments if session_recovery::is_command(arguments) => {
                    let command = session_recovery::parse(arguments)?;
                    let status = serde_json::from_value(self.value(WorkerOperation::SessionRecovery {
                        session_id: session_id.into(),
                        recovery: command.action.clone(),
                    }).await?).map_err(|error| error.to_string())?;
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
                        crate::transcript_export::TranscriptSource::Worker(&self.client),
                        session_id, &output, format, control,
                    ).await?;
                    Ok(HostCommandResult::document(crate::transcript_export::interactive_export_status()))
                }
                value if value.starts_with("resume ") => {
                    self.switch_session(value.trim_start_matches("resume ").trim().into())
                        .await
                }
                _ => Err("/session expects show, new, resume [SESSION_ID], recover, or export PATH [--format markdown|text|json]".into()),
            },
            "resume" => self.resume_session(arguments, session_id, events).await,
            "work" if self.drafts.contains(session_id)? => Ok(HostCommandResult::document(
                PresentationDocument::from_block(PresentationBlock::Text("No work in this draft.".into())),
            )),
            "work" => {
                let state = serde_json::from_value::<WorkStateSnapshot>(
                    self.value(WorkerOperation::WorkState {
                        session_id: session_id.into(),
                    })
                    .await?,
                )
                .map_err(|error| error.to_string())?;
                Ok(HostCommandResult::document(work_state_document(&state)))
            }
            "tasks" => {
                self.document(
                    WorkerOperation::TaskList {
                        session_id: Some(session_id.into()),
                        status: None,
                        limit: 100,
                    },
                    Some("Tasks"),
                )
                .await
            }
            "decisions" => {
                self.document(
                    WorkerOperation::DecisionList {
                        session_id: None,
                        status: Some(colossus_contracts::DecisionStatus::Active),
                        limit: 100,
                    },
                    Some("Decisions"),
                )
                .await
            }
            "plans" => {
                self.document(
                    WorkerOperation::PlanList {
                        session_id: Some(session_id.into()),
                        status: None,
                        limit: 100,
                    },
                    Some("Plans"),
                )
                .await
            }
            "goals" => {
                self.document(
                    WorkerOperation::GoalList {
                        session_id: Some(session_id.into()),
                        status: None,
                        limit: 100,
                    },
                    Some("Goals"),
                )
                .await
            }
            "goal" if arguments.trim() == "resume" => {
                Err("/goal resume expects exactly one GOAL_ID".into())
            }
            "goal" if arguments.starts_with("resume ") => {
                let goal_id = arguments.trim_start_matches("resume ").trim();
                if goal_id.is_empty() || goal_id.split_whitespace().count() != 1 {
                    return Err("/goal resume expects exactly one GOAL_ID".into());
                }
                let goal = serde_json::from_value::<Option<colossus_contracts::GoalRecord>>(
                    self.value(WorkerOperation::GoalGet {
                        goal_id: goal_id.into(),
                    })
                    .await?,
                )
                .map_err(|error| error.to_string())?
                .ok_or_else(|| format!("goal not found: {goal_id}"))?;
                if goal.session_id != session_id {
                    return Err(format!(
                        "goal {goal_id} does not belong to the active session"
                    ));
                }
                let mut observer = WorkerChannelObserver {
                    sender: events.clone(),
                };
                let prompts = TuiWorkerPromptHandler {
                    sender: events.clone(),
                };
                let model = self.model_selections.get(session_id)?;
                let outcome = self
                    .call_worker_interactive::<GoalRunOutcome>(
                        WorkerOperation::RunInteractive {
                            model_options: model.request_options(),
                            terminal_model: model.transient_model(),
                            saved_terminal_model: model.saved_model().map(Box::new),
                            request: InteractiveWorkerRequest::GoalResume {
                                role: "primary".into(),
                                session_id: session_id.into(),
                                goal_id: goal_id.into(),
                            },
                            approval_mode: self.interactive_approval_mode()?,
                            sandbox_boundary_acknowledgement: self
                                .sandbox_boundary_acknowledgement(session_id)?,
                        },
                        &mut observer,
                        &prompts,
                        control,
                    )
                    .await
                    .map_err(|error| error.to_string())?;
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
                let result = HostCommandResult::document(document_from_json(
                    &serde_json::to_value(outcome).map_err(|error| error.to_string())?,
                    Some("Goal resume"),
                ));
                Ok(HostCommandResult {
                    footer: Some(footer),
                    ..result
                })
            }
            "goal" if !arguments.trim().is_empty() => {
                let outcome: colossus_contracts::GoalRunResult = serde_json::from_value(
                    self.value(WorkerOperation::GoalRun {
                        role: "primary".into(),
                        objective: arguments.into(),
                        session_id: session_id.into(),
                        max_iterations: 5,
                        source_plan_id: None,
                    })
                    .await?,
                )
                .map_err(|error| error.to_string())?;
                // Older workers can reject the optional usage query. Preserve
                // the successful unary Goal result without retrying execution.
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
                    ..HostCommandResult::document(document_from_json(
                        &serde_json::to_value(outcome).map_err(|error| error.to_string())?,
                        Some("Goal"),
                    ))
                })
            }
            "agents" => {
                let operation = if arguments.trim() == "drain" {
                    WorkerOperation::AgentDrain
                } else {
                    WorkerOperation::AgentList {
                        session_id: Some(session_id.into()),
                        status: None,
                        limit: 100,
                    }
                };
                self.document(operation, Some("Subagents")).await
            }
            "memories" => {
                self.document(
                    WorkerOperation::MemoryList {
                        status: Some(MemoryStatus::Active),
                        limit: 20,
                    },
                    Some("Memories"),
                )
                .await
            }
            "memory" if arguments.starts_with("search ") => {
                self.document(
                    WorkerOperation::MemorySearch {
                        query: arguments.trim_start_matches("search ").trim().into(),
                        session_id: Some(session_id.into()),
                        repository_id: None,
                        limit: 8,
                    },
                    Some("Memory search"),
                )
                .await
            }
            "research" if arguments == "list" => {
                self.document(
                    WorkerOperation::ResearchList {
                        session_id: Some(session_id.into()),
                        limit: 20,
                    },
                    Some("Research runs"),
                )
                .await
            }
            "research" if !arguments.trim().is_empty() => {
                self.document(
                    WorkerOperation::ResearchRun {
                        question: arguments.into(),
                        session_id: Some(session_id.into()),
                        depth: ResearchDepth::Standard,
                        source_kinds: vec![
                            ResearchSourceKind::Repo,
                            ResearchSourceKind::Web,
                            ResearchSourceKind::Mcp,
                        ],
                    },
                    Some("Research"),
                )
                .await
            }
            "telemetry" => {
                let operation = match arguments.trim() {
                    "" => WorkerOperation::TelemetryRuns {
                        session_id: Some(session_id.into()),
                        limit: 20,
                    },
                    "metrics" => WorkerOperation::TelemetryMetrics {
                        session_id: Some(session_id.into()),
                        limit: 100,
                    },
                    id => WorkerOperation::TelemetryShow {
                        id_or_prefix: id.into(),
                        limit: 500,
                    },
                };
                self.document(operation, Some("Telemetry")).await
            }
            "plugins" => {
                let plugins = serde_json::from_value::<Vec<PluginInventoryEntry>>(
                    self.value(WorkerOperation::PluginsInventory).await?,
                )
                .map_err(|error| error.to_string())?;
                let document = match parse_plugins_command(arguments)? {
                    PluginsCommand::Manage(request) => {
                        let mut observer = WorkerChannelObserver {
                            sender: events.clone(),
                        };
                        let prompts = TuiWorkerPromptHandler {
                            sender: events.clone(),
                        };
                        let result = self
                            .call_worker_interactive::<Value>(
                                WorkerOperation::RunInteractive {
                                    model_options: None,
                                    terminal_model: None,
                                    saved_terminal_model: None,
                                    request: InteractiveWorkerRequest::PluginManage { request },
                                    approval_mode: self.interactive_approval_mode()?,
                                    sandbox_boundary_acknowledgement: self
                                        .sandbox_boundary_acknowledgement(session_id)?,
                                },
                                &mut observer,
                                &prompts,
                                control,
                            )
                            .await
                            .map_err(|error| error.to_string())?;
                        let _ = events.send(HostEvent::SkillCompletionsChanged).await;
                        return Ok(HostCommandResult::document(document_from_json(
                            &result,
                            Some("Plugins"),
                        )));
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
            "plugin" => {
                let mut sticky = sticky_skills.to_vec();
                let document = match parse_plugin_command(arguments)? {
                    PluginCommand::Skills => {
                        let plugins = serde_json::from_value::<Vec<PluginInventoryEntry>>(
                            self.value(WorkerOperation::PluginsInventory).await?,
                        )
                        .map_err(|error| error.to_string())?;
                        plugin_skills_document(&plugins, &sticky)
                    }
                    PluginCommand::Active => document_from_json(
                        &serde_json::to_value(&sticky).map_err(|error| error.to_string())?,
                        Some("Active plugin skills"),
                    ),
                    PluginCommand::Clear => {
                        sticky.clear();
                        document_from_json(
                            &serde_json::to_value(&sticky).map_err(|error| error.to_string())?,
                            Some("Active plugin skills"),
                        )
                    }
                    PluginCommand::Use(name) => {
                        if !name.contains('/') {
                            let plugins: Vec<PluginInventoryEntry> = serde_json::from_value(
                                self.value(WorkerOperation::PluginsInventory).await?,
                            )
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
                        let skill = self
                            .value(WorkerOperation::PluginSkillRead {
                                skill_id: name.into(),
                            })
                            .await?;
                        if skill.is_null() {
                            return Err(format!("skill not found: {name}"));
                        }
                        if !sticky.iter().any(|active| active == name) {
                            sticky.push(name.into());
                        }
                        document_from_json(
                            &serde_json::to_value(&sticky).map_err(|error| error.to_string())?,
                            Some("Active plugin skills"),
                        )
                    }
                    PluginCommand::Show(name) => document_from_json(
                        &self
                            .value(WorkerOperation::PluginSkillRead {
                                skill_id: name.into(),
                            })
                            .await?,
                        Some("Plugin skill"),
                    ),
                    PluginCommand::Remove(name) => {
                        sticky.retain(|skill| skill != name);
                        document_from_json(
                            &serde_json::to_value(&sticky).map_err(|error| error.to_string())?,
                            Some("Active plugin skills"),
                        )
                    }
                    PluginCommand::Resources(name) => document_from_json(
                        &self
                            .value(WorkerOperation::PluginResourceList {
                                skill_id: name.into(),
                            })
                            .await?,
                        Some("Skill resources"),
                    ),
                    PluginCommand::Read { skill, path } => document_from_json(
                        &self
                            .value(WorkerOperation::PluginResourceRead {
                                skill_id: skill.into(),
                                path: path.into(),
                            })
                            .await?,
                        Some("Skill resource"),
                    ),
                };
                Ok(HostCommandResult {
                    document,
                    recovery_review: None,
                    session: None,
                    preferences: None,
                    completions: None,
                    sticky_skills: Some(sticky),
                    footer: None,
                    plan_selection: PlanSelectionUpdate::Unchanged,
                    continue_queue: true,
                    clear_transcript: false,
                })
            }
            "context" if self.drafts.contains(session_id)? => Ok(HostCommandResult::document(
                PresentationDocument::from_block(PresentationBlock::Text("No saved context in this draft.".into())),
            )),
            "context" => {
                if matches!(arguments.trim(), "" | "status") {
                    let status = serde_json::from_value::<ContextStatus>(
                        self.value(WorkerOperation::ContextStatus {
                            session_id: session_id.into(),
                            role: "primary".into(),
                        })
                        .await?,
                    )
                    .map_err(|error| error.to_string())?;
                    return Ok(HostCommandResult::document(context_status_document(
                        &status,
                    )));
                }
                let operation = match arguments.trim() {
                    "list" => WorkerOperation::ContextList {
                        session_id: session_id.into(),
                    },
                    "compact" => WorkerOperation::ContextCompact {
                        session_id: session_id.into(),
                        role: "primary".into(),
                    },
                    value if value.starts_with("restore ") => WorkerOperation::ContextRestore {
                        session_id: session_id.into(),
                        snapshot_id: value.trim_start_matches("restore ").trim().into(),
                    },
                    _ => return Err("unsupported /context command".into()),
                };
                self.document(operation, Some("Context")).await
            }
            "workflow" => {
                let operation = if arguments == "list" {
                    WorkerOperation::WorkflowList
                } else if let Some(run_id) = arguments.strip_prefix("status ") {
                    WorkerOperation::WorkflowStatus {
                        run_id: run_id.trim().into(),
                    }
                } else if arguments == "schedule list" {
                    WorkerOperation::WorkflowScheduleList { limit: 100 }
                } else if let Some(schedule_id) = arguments.strip_prefix("schedule show ") {
                    WorkerOperation::WorkflowScheduleShow {
                        schedule_id: schedule_id.trim().into(),
                    }
                } else if let Some(schedule_id) = arguments.strip_prefix("schedule enable ") {
                    WorkerOperation::WorkflowScheduleSetEnabled {
                        schedule_id: schedule_id.trim().into(),
                        enabled: true,
                    }
                } else if let Some(schedule_id) = arguments.strip_prefix("schedule disable ") {
                    WorkerOperation::WorkflowScheduleSetEnabled {
                        schedule_id: schedule_id.trim().into(),
                        enabled: false,
                    }
                } else if arguments == "schedule tick" {
                    WorkerOperation::WorkflowScheduleTick { at: None }
                } else if arguments == "webhook list" {
                    WorkerOperation::WorkflowWebhookList { limit: 100 }
                } else if let Some(webhook_id) = arguments.strip_prefix("webhook show ") {
                    WorkerOperation::WorkflowWebhookShow {
                        webhook_id: webhook_id.trim().into(),
                    }
                } else if let Some(webhook_id) = arguments.strip_prefix("webhook enable ") {
                    WorkerOperation::WorkflowWebhookSetEnabled {
                        webhook_id: webhook_id.trim().into(),
                        enabled: true,
                    }
                } else if let Some(webhook_id) = arguments.strip_prefix("webhook disable ") {
                    WorkerOperation::WorkflowWebhookSetEnabled {
                        webhook_id: webhook_id.trim().into(),
                        enabled: false,
                    }
                } else {
                    return Err("/workflow expects list, status RUN_ID, schedule list|show|enable|disable|tick, or webhook list|show|enable|disable".into());
                };
                self.document(operation, Some("Workflow")).await
            }
            "audit" if arguments == "verify" => {
                self.document(WorkerOperation::AuditVerify, Some("Audit verification"))
                    .await
            }
            "projection" if arguments == "status" => {
                self.document(WorkerOperation::ProjectionStatus, Some("Projection status"))
                    .await
            }
            "integrations" => {
                self.document(
                    WorkerOperation::IntegrationList { limit: 100 },
                    Some("Integrations"),
                )
                .await
            }
            "integration" => self.integration_command(arguments, events, control).await,
            "mcp" => {
                let operation = match arguments.trim() {
                    "servers" => WorkerOperation::McpServers,
                    "tools" => WorkerOperation::McpTools { server: None },
                    value if value.starts_with("tools ") => WorkerOperation::McpTools {
                        server: Some(value.trim_start_matches("tools ").trim().into()),
                    },
                    value if value.starts_with("auth login ") => WorkerOperation::McpAuthBegin {
                        server: value.trim_start_matches("auth login ").trim().into(),
                    },
                    value if value.starts_with("auth status ") => WorkerOperation::McpAuthStatus {
                        server: value.trim_start_matches("auth status ").trim().into(),
                    },
                    value if value.starts_with("auth logout ") => WorkerOperation::McpAuthLogout {
                        server: value.trim_start_matches("auth logout ").trim().into(),
                    },
                    value if value.starts_with("auth complete ") => {
                        let mut fields = value
                            .trim_start_matches("auth complete ")
                            .splitn(2, ' ');
                        let server = fields.next().unwrap_or_default();
                        let callback_url = fields.next().unwrap_or_default();
                        if server.is_empty() || callback_url.is_empty() {
                            return Err("/mcp auth complete expects SERVER CALLBACK_URL".into());
                        }
                        WorkerOperation::McpAuthComplete {
                            server: server.into(),
                            callback_url: callback_url.into(),
                        }
                    }
                    _ => return Err("/mcp expects servers, tools [SERVER], or auth login|complete|status|logout".into()),
                };
                self.document(operation, Some("MCP")).await
            }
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

    async fn plan_command(
        &self,
        command: PlanHostCommand,
        session_id: &str,
        events: mpsc::Sender<HostEvent>,
        control: &RunControl,
    ) -> Result<HostCommandResult, String> {
        match command {
            PlanHostCommand::List => {
                self.document(
                    WorkerOperation::PlanList {
                        session_id: Some(session_id.into()),
                        status: None,
                        limit: 100,
                    },
                    Some("Plans"),
                )
                .await
            }
            PlanHostCommand::Use { plan_id } => {
                self.read_plan_command(&plan_id, session_id, true).await
            }
            PlanHostCommand::Show { plan_id } => {
                self.read_plan_command(&plan_id, session_id, false).await
            }
            PlanHostCommand::Approve { plan_id, revision } => {
                self.plan_lifecycle_command(plan_id, revision, session_id, events, control, true)
                    .await
            }
            PlanHostCommand::Discard { plan_id, revision } => {
                self.plan_lifecycle_command(plan_id, revision, session_id, events, control, false)
                    .await
            }
        }
    }

    async fn read_plan_command(
        &self,
        plan_id: &str,
        session_id: &str,
        selecting: bool,
    ) -> Result<HostCommandResult, String> {
        let plan = current_session_plan(
            serde_json::from_value::<Option<PlanRecord>>(
                self.value(WorkerOperation::PlanGet {
                    plan_id: plan_id.into(),
                })
                .await?,
            )
            .map_err(|error| error.to_string())?,
            plan_id,
            session_id,
        )?;
        let plan = if selecting {
            selectable_plan(plan)?
        } else {
            plan
        };
        let document = document_from_json(
            &serde_json::to_value(&plan).map_err(|error| error.to_string())?,
            Some(if selecting { "Selected plan" } else { "Plan" }),
        );
        Ok(HostCommandResult {
            plan_selection: if selecting {
                PlanSelectionUpdate::Use(Box::new(plan))
            } else {
                PlanSelectionUpdate::Unchanged
            },
            ..HostCommandResult::document(document)
        })
    }

    async fn plan_lifecycle_command(
        &self,
        plan_id: String,
        revision: u64,
        session_id: &str,
        events: mpsc::Sender<HostEvent>,
        control: &RunControl,
        approving: bool,
    ) -> Result<HostCommandResult, String> {
        let selected = current_session_plan(
            serde_json::from_value::<Option<PlanRecord>>(
                self.value(WorkerOperation::PlanGet {
                    plan_id: plan_id.clone(),
                })
                .await?,
            )
            .map_err(|error| error.to_string())?,
            &plan_id,
            session_id,
        )?;
        let request = if approving {
            InteractiveWorkerRequest::PlanApprove {
                session_id: session_id.into(),
                plan_id: plan_id.clone(),
                revision,
            }
        } else {
            InteractiveWorkerRequest::PlanDiscard {
                session_id: session_id.into(),
                plan_id: plan_id.clone(),
                revision,
            }
        };
        let mut observer = WorkerChannelObserver {
            sender: events.clone(),
        };
        let prompts = TuiWorkerPromptHandler { sender: events };
        let plan = match self
            .call_worker_interactive::<PlanRecord>(
                WorkerOperation::RunInteractive {
                    request,
                    model_options: None,
                    terminal_model: None,
                    saved_terminal_model: None,
                    approval_mode: self.interactive_approval_mode()?,
                    sandbox_boundary_acknowledgement: None,
                },
                &mut observer,
                &prompts,
                control,
            )
            .await
        {
            Ok(plan) => plan,
            Err(error) => {
                let readback = match self
                    .value(WorkerOperation::PlanGet {
                        plan_id: plan_id.clone(),
                    })
                    .await
                {
                    Ok(value) => serde_json::from_value::<Option<PlanRecord>>(value)
                        .map_err(|read_error| read_error.to_string()),
                    Err(read_error) => Err(read_error),
                };
                return Ok(host_plan_lifecycle_failure(
                    selected,
                    readback,
                    if approving {
                        PlanStatus::Approved
                    } else {
                        PlanStatus::Discarded
                    },
                    error.to_string(),
                ));
            }
        };
        let document = document_from_json(
            &serde_json::to_value(&plan).map_err(|error| error.to_string())?,
            Some(if approving {
                "Approved plan"
            } else {
                "Discarded plan"
            }),
        );
        Ok(HostCommandResult {
            plan_selection: if approving {
                PlanSelectionUpdate::Set(Box::new(plan))
            } else {
                PlanSelectionUpdate::Clear
            },
            ..HostCommandResult::document(document)
        })
    }
}

#[async_trait]
impl InteractiveHost for WorkerInteractiveHost {
    fn refreshes_skill_completions(&self, _: SkillCompletionRefresh) -> bool {
        true
    }

    async fn skill_completion_ids(&self) -> Result<Option<Vec<String>>, String> {
        self.live_skill_ids().await.map(Some)
    }

    async fn model_catalog_overview(
        &self,
        session_id: &str,
    ) -> Result<InteractiveModelCatalog, String> {
        let supports_model_cards = self.supports_model_cards();
        let saved_cards = async {
            if !supports_model_cards {
                return Ok(Vec::new());
            }
            serde_json::from_value(self.value(WorkerOperation::TerminalModelCards).await?)
                .map_err(|error| error.to_string())
        };
        let (models, providers, saved) =
            tokio::time::timeout(MODEL_PICKER_WORKER_DEADLINE, async {
                tokio::try_join!(
                    self.configured_models(),
                    self.value(WorkerOperation::ProviderProfiles),
                    saved_cards,
                )
            })
            .await
            .map_err(|_| "The worker did not return configured models.")??;
        let providers = serde_json::from_value(providers).map_err(|error| error.to_string())?;
        Ok(self.model_selections.get(session_id)?.catalog(
            models,
            providers,
            saved,
            supports_model_cards,
        ))
    }

    async fn terminal_model_card(
        &self,
        target: TerminalModelTarget,
    ) -> Result<TerminalModelCard, String> {
        if !self.supports_model_cards() {
            return Err(MODEL_CARDS_WORKER_UPDATE_REQUIRED.into());
        }
        let value = tokio::time::timeout(
            MODEL_PICKER_WORKER_DEADLINE,
            self.value(WorkerOperation::TerminalModelCard { target }),
        )
        .await
        .map_err(|_| "The worker did not return the model card. Try again.")??;
        serde_json::from_value(value).map_err(|error| error.to_string())
    }

    async fn provider_model_catalog(
        &self,
        provider: &str,
        refresh: bool,
    ) -> Result<Vec<ProviderModelInfo>, String> {
        serde_json::from_value(
            self.value(WorkerOperation::TerminalModelCatalog {
                profile: provider.into(),
                refresh,
            })
            .await?,
        )
        .map_err(|error| error.to_string())
    }

    async fn select_catalog_model(
        &self,
        session_id: &str,
        choice: ModelCatalogSelection,
        events: mpsc::Sender<HostEvent>,
        control: RunControl,
    ) -> Result<ModelCatalogApplied, String> {
        let supports_model_cards = self.supports_model_cards();
        let saving = matches!(&choice, ModelCatalogSelection::SaveCard(_));
        if !supports_model_cards && (saving || matches!(&choice, ModelCatalogSelection::Saved(_))) {
            return Err(MODEL_CARDS_WORKER_UPDATE_REQUIRED.into());
        }
        let intent = self.model_selections.begin(session_id)?;
        let (choice, confirmed_route) = match choice {
            ModelCatalogSelection::SaveCard(update) => {
                let _operation = self.operations.enter(false).await?;
                let mut observer = WorkerChannelObserver {
                    sender: events.clone(),
                };
                let prompts = TuiWorkerPromptHandler { sender: events };
                let card: TerminalModelCard = with_prompt_control(
                    &control,
                    self.call_worker_interactive(
                        WorkerOperation::RunInteractive {
                            model_options: None,
                            terminal_model: None,
                            saved_terminal_model: None,
                            request: InteractiveWorkerRequest::TerminalModelCardSave {
                                session_id: session_id.into(),
                                update,
                            },
                            approval_mode: self.interactive_approval_mode()?,
                            sandbox_boundary_acknowledgement: self
                                .sandbox_boundary_acknowledgement(session_id)?,
                        },
                        &mut observer,
                        &prompts,
                        &control,
                    ),
                )
                .await
                .map_err(|error| error.to_string())?;
                (
                    ModelCatalogSelection::Saved(card.saved_ref()),
                    Some(card.route),
                )
            }
            choice => (choice, None),
        };
        let (options, terminal, route) =
            tokio::time::timeout(MODEL_PICKER_WORKER_DEADLINE, async {
                let (choice, confirmed_route) = match choice {
                    ModelCatalogSelection::Configured(profile) if supports_model_cards => {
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
                    choice => (choice, confirmed_route),
                };
                let (options, terminal) = self
                    .model_selections
                    .get(session_id)?
                    .catalog_choice(choice)?;
                let route = match confirmed_route {
                    Some(route) if options.reasoning_effort.is_none() => route,
                    _ => {
                        self.resolve_model_choice(session_id, &options, terminal.as_ref(), false)
                            .await?
                    }
                };
                Ok::<_, String>((options, terminal, route))
            })
            .await
            .map_err(|_| "The worker did not confirm the model selection. Try again.")??;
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
        let observation = self
            .worker_observation
            .lock()
            .map_or(WorkerObservation::Unobserved, |observation| *observation);
        crate::support_report::save_interactive(
            HostFacts::Worker(observation),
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
        let value = self
            .value(WorkerOperation::PredictNextPrompt {
                session_id: session_id.into(),
                source_run_id: run_id.into(),
                role: role.into(),
                model_profile: model_profile.into(),
            })
            .await?;
        let prediction: colossus_runtime::RuntimePromptPrediction =
            serde_json::from_value(value).map_err(|error| error.to_string())?;
        Ok((
            prediction.text,
            prediction.usage.map(|usage| usage.total_tokens),
        ))
    }

    async fn presentation_preferences(&self) -> Result<TerminalPreferences, String> {
        let _presentation = self.operations.enter_presentation().await;
        serde_json::from_value(self.value(WorkerOperation::PresentationGet).await?)
            .map_err(|error| error.to_string())
    }

    async fn session_work_status(
        &self,
        session_id: &str,
    ) -> Result<Option<colossus_tui::SidebarSnapshot>, String> {
        let work = self.session_work(session_id).await?;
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
        let (work, memory, servers) = tokio::join!(
            self.session_work(session_id),
            self.value(WorkerOperation::MemoryCount),
            self.value(WorkerOperation::McpServers),
        );
        let work = work?;
        let servers = super::sidebar::mcp_servers(servers?)?;
        let memory_count = memory.ok().and_then(|value| {
            Some((
                usize::try_from(value["count"].as_u64()?).ok()?,
                value["capped"].as_bool()?,
            ))
        });
        Ok(Some(super::sidebar::sidebar_snapshot(
            work,
            memory_count,
            servers,
        )))
    }

    async fn subagents(
        &self,
        session_id: &str,
    ) -> Result<Vec<colossus_contracts::SubagentJob>, String> {
        serde_json::from_value(
            self.value(WorkerOperation::AgentList {
                session_id: Some(session_id.into()),
                status: None,
                limit: 100,
            })
            .await?,
        )
        .map_err(|error| error.to_string())
    }

    async fn subagent_messages(
        &self,
        child_session_id: &str,
    ) -> Result<SessionMessagePage, String> {
        serde_json::from_value(
            self.value(WorkerOperation::SessionMessagesPage {
                session_id: child_session_id.into(),
                before_sequence: None,
                limit: SESSION_BROWSER_PAGE_LIMIT,
            })
            .await?,
        )
        .map_err(|error| error.to_string())
    }

    async fn sessions(&self) -> Result<Vec<SessionSummary>, String> {
        self.session_catalog(false).await
    }

    async fn session_catalog(&self, archived: bool) -> Result<Vec<SessionSummary>, String> {
        let sessions = serde_json::from_value::<Vec<SessionSummary>>(
            self.value(WorkerOperation::SessionCatalog {
                archived,
                limit: 100,
            })
            .await?,
        )
        .map_err(|error| error.to_string())?;
        let children = self
            .value(WorkerOperation::AgentList {
                session_id: None,
                status: None,
                limit: 1_000,
            })
            .await
            .and_then(|value| serde_json::from_value(value).map_err(|error| error.to_string()));
        Ok(root_session_catalogue(sessions, children))
    }

    async fn preview_session(
        &self,
        session_id: &str,
    ) -> Result<Vec<InteractiveSessionBrowserMessage>, String> {
        self.session_lifecycle(session_id)
            .await?
            .ok_or_else(|| "The selected session was not found.".to_owned())?;
        let mut collector = SessionPreviewCollector::new();
        while collector.wants_older_page() {
            let page = self
                .value(WorkerOperation::SessionMessagesPage {
                    session_id: session_id.into(),
                    before_sequence: collector.before_sequence(),
                    limit: SESSION_BROWSER_PAGE_LIMIT,
                })
                .await?;
            collector.absorb(serde_json::from_value(page).map_err(|error| error.to_string())?);
        }
        Ok(collector.finish())
    }

    fn close_session_draft(&self, session_id: &str) -> Result<(), String> {
        self.drafts.close(session_id)
    }

    async fn set_session_archived(&self, session_id: &str, archived: bool) -> Result<(), String> {
        let _operation = self.operations.enter(false).await?;
        let value = self
            .value(WorkerOperation::SessionSetArchived {
                session_id: session_id.into(),
                archived,
            })
            .await?;
        let lifecycle: colossus_contracts::SessionLifecycle =
            serde_json::from_value(value).map_err(|error| error.to_string())?;
        if lifecycle.session_id != session_id || lifecycle.archived != archived {
            return Err("The host returned an unexpected session archive state.".into());
        }
        Ok(())
    }

    async fn bootstrap(&self, request: BootstrapRequest) -> Result<InteractiveSnapshot, String> {
        let fresh_session = request.session_id.is_none() && !request.resume_latest;
        let session_id = if let Some(session_id) = request.session_id {
            session_id
        } else if request.resume_latest {
            serde_json::from_value::<SessionSummary>(
                self.value(WorkerOperation::SessionLatest).await?,
            )
            .map_err(|error| error.to_string())?
            .id
        } else {
            self.drafts.allocate()?
        };
        let (transcript, pending_sandbox_boundary_acknowledgement) = if fresh_session {
            (empty_transcript(), None)
        } else {
            self.ensure_active_session(&session_id).await?;
            (
                serde_json::from_value(
                    self.value(WorkerOperation::SessionMessagesPage {
                        session_id: session_id.clone(),
                        before_sequence: None,
                        limit: 100,
                    })
                    .await?,
                )
                .map_err(|error| error.to_string())?,
                self.pending_sandbox_boundary_acknowledgement(&session_id)
                    .await?,
            )
        };
        let preferences = serde_json::from_value::<TerminalPreferences>(
            self.value(WorkerOperation::PresentationGet).await?,
        )
        .map_err(|error| error.to_string())?;
        let history = serde_json::from_value::<Vec<String>>(
            self.value(WorkerOperation::PresentationHistory {
                limit: TERMINAL_HISTORY_CAPACITY,
            })
            .await?,
        )
        .map_err(|error| error.to_string())?;
        let status = self.value(WorkerOperation::Ping).await?;
        let supports_model_cards = match status.get("terminal_model_cards") {
            Some(Value::Bool(supports)) => *supports,
            None => false,
            Some(_) => return Err("worker returned an invalid model card capability".into()),
        };
        self.supports_model_cards
            .store(supports_model_cards, Ordering::Relaxed);
        if self.approval_mode()?.is_none() {
            match status.get("approval_mode") {
                Some(Value::String(value)) => {
                    self.approval_mode
                        .initialize(ApprovalMode::from_worker_value(value).ok_or_else(|| {
                            "worker returned an invalid approval mode".to_owned()
                        })?)?
                }
                None | Some(Value::Null) => {}
                Some(_) => return Err("worker returned an invalid approval mode".into()),
            }
        }
        let security_posture = serde_json::from_value(
            status
                .get("security_posture")
                .cloned()
                .ok_or_else(|| "worker status has no security posture".to_string())?,
        )
        .map_err(|error| error.to_string())?;
        let workspace = status
            .get("workspace")
            .and_then(Value::as_str)
            .unwrap_or("workspace")
            .to_owned();
        let sandbox_profile = status
            .get("sandbox_profile")
            .and_then(Value::as_str)
            .unwrap_or("configured")
            .to_owned();
        Ok(InteractiveSnapshot {
            footer: self
                .footer_with_metrics(&session_id, "ready", FooterMetrics::opened(&transcript))
                .await?,
            session_id,
            session_saved: !fresh_session,
            fresh_session,
            workspace,
            sandbox_profile,
            transcript,
            preferences,
            history,
            completions: terminal_completion_values(&[], &self.themes),
            security_posture,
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
        self.call_worker_interactive::<ModelImageReference>(
            WorkerOperation::RunInteractive {
                model_options: None,
                terminal_model: None,
                saved_terminal_model: None,
                request: InteractiveWorkerRequest::ImageAttach {
                    path: PathBuf::from(path),
                },
                approval_mode: self.interactive_approval_mode()?,
                sandbox_boundary_acknowledgement: None,
            },
            &mut PreviewWorkerObserver,
            &PreviewWorkerPrompts,
            &RunControl::default(),
        )
        .await
        .map_err(|error| error.to_string())
    }

    async fn preview_image(&self, image: &ModelImageReference) -> Result<Vec<u8>, String> {
        let _operation = self.operations.enter(false).await?;
        let encoded = self
            .call_worker_interactive::<String>(
                WorkerOperation::RunInteractive {
                    model_options: None,
                    terminal_model: None,
                    saved_terminal_model: None,
                    request: InteractiveWorkerRequest::ImagePreview {
                        image: image.clone(),
                    },
                    approval_mode: self.interactive_approval_mode()?,
                    sandbox_boundary_acknowledgement: None,
                },
                &mut PreviewWorkerObserver,
                &PreviewWorkerPrompts,
                &RunControl::default(),
            )
            .await
            .map_err(|error| error.to_string())?;
        BASE64
            .decode(encoded)
            .map_err(|_| "worker returned an invalid image preview payload".to_owned())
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
        match command {
            RuntimeCommand::Shell { command } => {
                let mut observer = WorkerChannelObserver {
                    sender: events.clone(),
                };
                let prompts = TuiWorkerPromptHandler { sender: events };
                let result: Value = self
                    .call_worker_interactive(
                        WorkerOperation::RunInteractive {
                            model_options: None,
                            terminal_model: None,
                            saved_terminal_model: None,
                            request: InteractiveWorkerRequest::ShellRun {
                                session_id: session_id.into(),
                                command,
                            },
                            approval_mode: self.interactive_approval_mode()?,
                            sandbox_boundary_acknowledgement: self
                                .sandbox_boundary_acknowledgement(session_id)?,
                        },
                        &mut observer,
                        &prompts,
                        &control,
                    )
                    .await
                    .map_err(|error| error.to_string())?;
                Ok(HostCommandResult::document(super::shell::shell_document(
                    &result,
                )))
            }
            RuntimeCommand::Known { name, arguments } => {
                self.execute_known(
                    &name,
                    &arguments,
                    session_id,
                    sticky_skills,
                    &events,
                    &control,
                )
                .await
            }
            RuntimeCommand::Permissions(mode) => {
                let changed = mode.is_some();
                if let Some(mode) = mode {
                    operation.apply_permission_change(&control, || {
                        self.set_approval_mode(mode.into())
                    })?;
                }
                let mode = self.approval_mode()?;
                Ok(HostCommandResult {
                    footer: Some(self.footer(session_id, "ready").await?),
                    ..HostCommandResult::document(approval_mode_document(mode, changed))
                })
            }
            RuntimeCommand::Plan(command) => {
                self.plan_command(command, session_id, events, &control)
                    .await
            }
        }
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
            resolve_turn_prompt(prompt, self.live_skill_ids()).await?;
        }
        let status = serde_json::from_value(
            self.value(WorkerOperation::SessionRecovery {
                session_id: session_id.clone(),
                recovery: colossus_runtime::SessionRecoveryAction::PrepareSend {},
            })
            .await?,
        )
        .map_err(|error| error.to_string())?;
        let (terminal_model, saved_terminal_model) = match selection.terminal.as_ref() {
            Some((TerminalSelection::Discovered(profile), _)) => (Some(profile.clone()), None),
            Some((TerminalSelection::Saved(model), _)) => (None, Some(Box::new(model.clone()))),
            None => (None, None),
        };
        let inspect = self.value(WorkerOperation::InspectReplaySetup {
            session_id: session_id.clone(),
            options: selection.replay_options(self.client.default_tool_interface()),
            terminal_model,
            saved_terminal_model,
            sandbox_boundary_acknowledgement: self.sandbox_boundary_acknowledgement(session_id)?,
        });
        session_recovery::prepare_send(self, session_id, status, selection, async {
            serde_json::from_value(inspect.await?).map_err(|error| error.to_string())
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
        let model = self.model_selections.for_turn(&mut request)?;
        let (prompt, explicit_skills) =
            resolve_turn_prompt(&request.prompt, self.live_skill_ids()).await?;
        request.prompt = prompt;
        request.explicit_skills =
            colossus_contracts::merge_plugin_selections(&explicit_skills, &request.explicit_skills);
        self.prepare_draft_for_work(&request.session_id, &events, &control)
            .await?;
        persist_submitted_input(request.submitted_input.take(), &events, |input| {
            self.append_authorized_history(&request.session_id, input, events.clone(), &control)
        })
        .await;
        if control.is_cancelled() {
            return Err("Session work was cancelled before it started.".into());
        }
        let mut observer = WorkerChannelObserver {
            sender: events.clone(),
        };
        let (terminal_model, saved_terminal_model) = match model.terminal {
            Some(TerminalSelection::Discovered(profile)) => (Some(profile), None),
            Some(TerminalSelection::Saved(model)) => (None, Some(Box::new(model))),
            None => (None, None),
        };
        let prompts = TuiWorkerPromptHandler { sender: events };
        let outcome = self
            .call_worker_interactive::<AgentRunOutcome>(
                WorkerOperation::RunInteractive {
                    model_options: (model.options != WorkflowAgentOptions::default())
                        .then_some(model.options),
                    terminal_model,
                    saved_terminal_model,
                    request: InteractiveWorkerRequest::Run {
                        mode: request.mode,
                        role: "primary".into(),
                        instructions: "You are Colossus.".into(),
                        prompt: request.prompt,
                        images: request.images,
                        max_turns: None,
                        session_id: request.session_id.clone(),
                        explicit_skills: request.explicit_skills,
                        sticky_skills: request.sticky_skills,
                        tools_paused: control.tools_paused(),
                        include_provider_response_diagnostics: request
                            .include_provider_response_diagnostics,
                    },
                    approval_mode: self.interactive_approval_mode()?,
                    sandbox_boundary_acknowledgement: self
                        .sandbox_boundary_acknowledgement(&request.session_id)?,
                },
                &mut observer,
                &prompts,
                &control,
            )
            .await;
        let outcome = worker_run_outcome(outcome, &request.session_id)?;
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
        let model = self.model_selections.get(&request.session_id)?;
        let selected = approved_plan_at_revision(
            serde_json::from_value::<Option<PlanRecord>>(
                self.value(WorkerOperation::PlanGet {
                    plan_id: request.plan_id.clone(),
                })
                .await?,
            )
            .map_err(|error| error.to_string())?,
            &request.plan_id,
            &request.session_id,
            request.revision,
        )?;
        let mut fallback_footer = self
            .footer_with_metrics(&request.session_id, "executing", FooterMetrics::Unavailable)
            .await?;
        let mut observer = WorkerChannelObserver {
            sender: events.clone(),
        };
        let prompts = TuiWorkerPromptHandler { sender: events };
        let outcome = self
            .call_worker_interactive::<PlanExecutionOutcome>(
                WorkerOperation::RunInteractive {
                    model_options: model.request_options(),
                    terminal_model: model.transient_model(),
                    saved_terminal_model: model.saved_model().map(Box::new),
                    request: InteractiveWorkerRequest::PlanExecute {
                        role: "primary".into(),
                        session_id: request.session_id.clone(),
                        plan_id: request.plan_id.clone(),
                        revision: request.revision,
                        strategy: request.strategy,
                        max_turns: None,
                    },
                    approval_mode: self.interactive_approval_mode()?,
                    sandbox_boundary_acknowledgement: self
                        .sandbox_boundary_acknowledgement(&request.session_id)?,
                },
                &mut observer,
                &prompts,
                &control,
            )
            .await;
        let outcome = worker_plan_execution_outcome(outcome, &selected);
        let outcome = match outcome {
            Ok(outcome) => outcome,
            Err(error) => {
                fallback_footer.status = "failed".into();
                let readback = match self
                    .value(WorkerOperation::PlanGet {
                        plan_id: selected.id.clone(),
                    })
                    .await
                {
                    Ok(value) => serde_json::from_value::<Option<PlanRecord>>(value)
                        .map_err(|read_error| read_error.to_string()),
                    Err(read_error) => Err(read_error),
                };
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
            self.draft_presentation_boundary(session_id).await?
        } else {
            self.pending_sandbox_boundary_acknowledgement(session_id)
                .await?
        };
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
    ) -> Result<SessionMessagePage, String> {
        serde_json::from_value(
            self.value(WorkerOperation::SessionMessagesPage {
                session_id: session_id.into(),
                before_sequence: Some(before_sequence),
                limit: 100,
            })
            .await?,
        )
        .map_err(|error| error.to_string())
    }
}
