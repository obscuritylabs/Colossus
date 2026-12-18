use super::*;

pub(super) struct AbortTaskOnDrop<T>(tokio::task::JoinHandle<T>);

impl<T> AbortTaskOnDrop<T> {
    pub(super) fn new(handle: tokio::task::JoinHandle<T>) -> Self {
        Self(handle)
    }

    pub(super) fn abort(&self) {
        self.0.abort();
    }
}

impl<T> Drop for AbortTaskOnDrop<T> {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Shared worker-wide approval mode. `None` marks workers composed with an
/// application-supplied provider that private IPC must not replace.
#[derive(Clone)]
pub(super) struct WorkerApprovalModeState {
    encoded: Arc<AtomicU8>,
}

impl WorkerApprovalModeState {
    pub(super) fn new(mode: Option<WorkerApprovalMode>) -> Self {
        Self {
            encoded: Arc::new(AtomicU8::new(Self::encode(mode))),
        }
    }

    pub(super) fn get(&self) -> Option<WorkerApprovalMode> {
        match self.encoded.load(Ordering::Acquire) {
            1 => Some(WorkerApprovalMode::Deny),
            2 => Some(WorkerApprovalMode::Ask),
            3 => Some(WorkerApprovalMode::RiskAuto),
            4 => Some(WorkerApprovalMode::FullAccess),
            _ => None,
        }
    }

    pub(super) fn set(&self, mode: WorkerApprovalMode) -> bool {
        if self.get().is_none() {
            return false;
        }
        self.encoded
            .store(Self::encode(Some(mode)), Ordering::Release);
        true
    }

    const fn encode(mode: Option<WorkerApprovalMode>) -> u8 {
        match mode {
            None => 0,
            Some(WorkerApprovalMode::Deny) => 1,
            Some(WorkerApprovalMode::Ask) => 2,
            Some(WorkerApprovalMode::RiskAuto) => 3,
            Some(WorkerApprovalMode::FullAccess) => 4,
        }
    }
}

impl colossus_api_runtime::PublicApprovalModeProvider for WorkerApprovalModeState {
    fn public_approval_mode(&self) -> colossus_api_runtime::PublicApprovalMode {
        match self.get().unwrap_or(WorkerApprovalMode::Deny) {
            WorkerApprovalMode::Deny => colossus_api_runtime::PublicApprovalMode::Deny,
            WorkerApprovalMode::Ask => colossus_api_runtime::PublicApprovalMode::Ask,
            WorkerApprovalMode::RiskAuto => colossus_api_runtime::PublicApprovalMode::RiskAuto,
            WorkerApprovalMode::FullAccess => colossus_api_runtime::PublicApprovalMode::FullAccess,
        }
    }
}

#[derive(Clone)]
pub(super) struct InteractiveRunBridge {
    pub(super) outbound: tokio::sync::mpsc::Sender<WorkerFrameContent>,
    pub(super) responses: Arc<tokio::sync::Mutex<InteractiveResponseState>>,
    pub(super) approval_mode: Option<WorkerApprovalMode>,
}

#[derive(Default)]
pub(super) struct InteractiveResponseState {
    pub(super) cancelled: bool,
    pub(super) pending: BTreeMap<String, tokio::sync::oneshot::Sender<Option<String>>>,
}

impl InteractiveRunBridge {
    pub(super) fn new(
        outbound: tokio::sync::mpsc::Sender<WorkerFrameContent>,
        approval_mode: Option<WorkerApprovalMode>,
    ) -> Self {
        Self {
            outbound,
            responses: Arc::new(tokio::sync::Mutex::new(InteractiveResponseState::default())),
            approval_mode,
        }
    }

    pub(super) async fn request(&self, prompt: WorkerPrompt) -> Result<Option<String>, String> {
        self.request_with_timeout(prompt, INTERACTIVE_PROMPT_TIMEOUT)
            .await
    }

    pub(super) async fn request_with_timeout(
        &self,
        prompt: WorkerPrompt,
        timeout: Duration,
    ) -> Result<Option<String>, String> {
        let prompt_id = prompt.prompt_id.clone();
        let (response_tx, response_rx) = tokio::sync::oneshot::channel();
        {
            let mut responses = self.responses.lock().await;
            if responses.cancelled {
                return Ok(None);
            }
            if responses.pending.contains_key(&prompt_id) {
                return Err("duplicate interactive prompt id".into());
            }
            responses.pending.insert(prompt_id.clone(), response_tx);
        }
        if self
            .outbound
            .send(WorkerFrameContent::Prompt { prompt })
            .await
            .is_err()
        {
            self.responses.lock().await.pending.remove(&prompt_id);
            return Err("interactive worker client disconnected".into());
        }
        match tokio::time::timeout(timeout, response_rx).await {
            Ok(Ok(answer)) => Ok(answer),
            Ok(Err(_)) => Err("interactive worker response channel closed".into()),
            Err(_) => {
                self.responses.lock().await.pending.remove(&prompt_id);
                Err("interactive worker prompt timed out".into())
            }
        }
    }

    pub(super) async fn respond(
        &self,
        prompt_id: &str,
        answer: Option<String>,
    ) -> Result<(), WorkerError> {
        let response = self
            .responses
            .lock()
            .await
            .pending
            .remove(prompt_id)
            .ok_or_else(|| WorkerError::Protocol("unknown, replayed, or wrong prompt id".into()))?;
        response
            .send(answer)
            .map_err(|_| WorkerError::Protocol("prompt response arrived after closure".into()))
    }

    pub(super) async fn cancel_all(&self) {
        let pending = {
            let mut responses = self.responses.lock().await;
            responses.cancelled = true;
            std::mem::take(&mut responses.pending)
        };
        for (_, response) in pending {
            let _ = response.send(None);
        }
    }

    pub(super) async fn cancel_run(&self, control: &RunControl) {
        control.cancel();
        self.cancel_all().await;
    }
}

pub(super) struct InteractiveRunScope;

pub(super) static ACTIVE_INTERACTIVE_RUN: InteractiveRunScope = InteractiveRunScope;

impl InteractiveRunScope {
    pub(super) fn scope<F: std::future::Future>(
        &self,
        bridge: InteractiveRunBridge,
        future: F,
    ) -> impl std::future::Future<Output = F::Output> {
        colossus_ports::RunInteractionContext::capture()
            .with(Arc::new(bridge))
            .scope(future)
    }

    pub(super) fn try_with<T>(
        &self,
        read: impl FnOnce(&InteractiveRunBridge) -> T,
    ) -> Result<T, ()> {
        colossus_ports::RunInteractionContext::current::<InteractiveRunBridge>()
            .map(|bridge| read(&bridge))
            .ok_or(())
    }
}

pub(super) struct WorkerInteractiveApproval {
    pub(super) mode: WorkerApprovalModeState,
}

impl WorkerInteractiveApproval {
    pub(super) fn new(mode: WorkerApprovalModeState) -> Self {
        Self { mode }
    }

    fn effective_mode(&self) -> WorkerApprovalMode {
        ACTIVE_INTERACTIVE_RUN
            .try_with(|bridge| bridge.approval_mode)
            .ok()
            .flatten()
            .or_else(|| self.mode.get())
            .unwrap_or(WorkerApprovalMode::Deny)
    }
}

#[async_trait]
impl ApprovalProvider for WorkerInteractiveApproval {
    fn risk_auto_enabled(&self) -> bool {
        self.effective_mode() == WorkerApprovalMode::RiskAuto
    }

    async fn automatic_approval_granted(&self, notice: AutomaticApprovalNotice) {
        let Ok(bridge) = ACTIVE_INTERACTIVE_RUN.try_with(Clone::clone) else {
            return;
        };
        let _ = bridge.outbound.try_send(WorkerFrameContent::Notice {
            notice: ApprovalReviewNotice::AutomaticApproval { notice },
        });
    }

    async fn risk_review_fallback(&self, notice: RiskReviewFallbackNotice) {
        let Ok(bridge) = ACTIVE_INTERACTIVE_RUN.try_with(Clone::clone) else {
            return;
        };
        let _ = bridge.outbound.try_send(WorkerFrameContent::Notice {
            notice: ApprovalReviewNotice::RiskReviewFallback { notice },
        });
    }

    async fn request_approval(
        &self,
        request: &EffectRequest,
        request_hash: &str,
        decision: &PolicyDecision,
        command_context: Option<&colossus_contracts::CommandApprovalContext>,
    ) -> Result<Option<ApprovalProof>, PolicyError> {
        match self.effective_mode() {
            WorkerApprovalMode::Deny => return Ok(None),
            WorkerApprovalMode::FullAccess => {
                return ApprovalProvider::request_approval(
                    &AllowApproval {
                        approved_by: "worker:full-access".into(),
                    },
                    request,
                    request_hash,
                    decision,
                    command_context,
                )
                .await;
            }
            WorkerApprovalMode::Ask | WorkerApprovalMode::RiskAuto => {}
        }
        let bridge = ACTIVE_INTERACTIVE_RUN.try_with(Clone::clone).map_err(|_| {
            PolicyError::Unavailable("no interactive worker client attached".into())
        })?;
        let question = request.risk.reason.as_ref().map_or_else(
            || decision.reason.clone(),
            |risk_reason| format!("{} Risk-auto: {risk_reason}", decision.reason),
        );
        let (resource, content) = colossus_policy::approval_display_fields(request);
        let answer = bridge
            .request(WorkerPrompt {
                prompt_id: Uuid::now_v7().to_string(),
                kind: WorkerPromptKind::Approval,
                command_context: command_context.cloned(),
                title: request.context.code_child_approval_label().map_or_else(|| "Approval required".into(), |label| format!("Approve {label}")),
                question,
                choices: vec!["Allow once".into(), "Deny".into()],
                allow_free_form: false,
                details: json!({
                    "actor": request.actor,
                    "code_cell": request.context.code_cell,
                    "causation_id": request.context.causation_id,
                    "action": request.action,
                    "resource": command_context.map_or(resource, |context| context.executable.as_str()),
                    "content": if command_context.is_some() { &serde_json::Value::Null } else { content },
                    "decision_id": decision.decision_id,
                    "reason": decision.reason,
                    "risk": request.risk,
                }),
            })
            .await
            .map_err(PolicyError::Unavailable)?;
        if answer.as_deref() != Some("Allow once") {
            return Ok(None);
        }
        ApprovalProvider::request_approval(
            &AllowApproval {
                approved_by: "worker:interactive".into(),
            },
            request,
            request_hash,
            decision,
            command_context,
        )
        .await
    }
}

pub(super) struct WorkerInteractiveUserPrompt;

#[async_trait]
impl UserPromptProvider for WorkerInteractiveUserPrompt {
    async fn prompt(&self, request: UserPromptRequest) -> Result<UserPromptResponse, ToolError> {
        let bridge = ACTIVE_INTERACTIVE_RUN
            .try_with(Clone::clone)
            .map_err(|_| ToolError::Failed("no interactive worker client attached".into()))?;
        let answer = bridge
            .request(WorkerPrompt {
                prompt_id: Uuid::now_v7().to_string(),
                kind: WorkerPromptKind::UserInput,
                command_context: None,
                title: "Input needed".into(),
                question: request.question.clone(),
                choices: request.choices.clone(),
                allow_free_form: request.allow_free_form,
                details: Value::Null,
            })
            .await
            .map_err(ToolError::Failed)?
            .ok_or_else(|| ToolError::Failed("user cancelled the question".into()))?;
        let selected_index = request.choices.iter().position(|choice| choice == &answer);
        if selected_index.is_none() && !request.allow_free_form {
            return Err(ToolError::Failed(
                "user response did not match an allowed choice".into(),
            ));
        }
        Ok(UserPromptResponse {
            answer,
            selected_index,
        })
    }
}
