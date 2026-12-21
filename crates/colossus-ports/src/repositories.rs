use super::*;

/// Whether canonical evidence closes the interrupted tool turn's possible effects.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RecoveryEffectReview {
    /// Hold tool access until the operator reviews possible effects.
    Required,
    /// The runtime verified the effects from durable outcomes.
    Verified,
}

/// Shared behavior for aggregate repositories reconstructed from events.
pub trait AggregateRepository: Send + Sync {
    /// Load the aggregate's current JSON projection.
    fn get(&self, id: &str) -> Result<Option<Value>, StoreError>;

    /// List bounded aggregate projections.
    fn list(&self, limit: usize) -> Result<Vec<Value>, StoreError>;
}

/// Rebuildable read model for session discovery and locating canonical messages.
pub trait SessionCatalog: Send + Sync {
    /// List bounded session summaries in descending update time and ID order.
    fn recent(&self, archived: bool, limit: usize) -> Result<Vec<SessionSummary>, StoreError>;

    /// Locate at most `limit` messages below the exclusive message sequence, newest first.
    /// Return `None` when a usable index is unavailable.
    fn message_positions(
        &self,
        _id: &str,
        _before_sequence: Option<u64>,
        _limit: usize,
    ) -> Result<Option<Vec<SessionMessagePosition>>, StoreError> {
        Ok(None)
    }

    /// Advance the read model after a successful canonical write when possible.
    fn session_committed(&self) {}
}

/// An indexed message coordinate in one canonical session stream.
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionMessagePosition {
    /// One-based message sequence, excluding non-message events.
    pub sequence: u64,
    /// One-based event version in the full session stream.
    pub stream_version: u64,
}

/// History needed to admit a new turn into an existing conversation.
pub enum SessionTurnHistory {
    /// Canonical messages in their persisted order.
    Messages(Vec<SessionMessage>),
    /// A prior tool turn requires recovery before another prompt can be admitted.
    PendingToolTurn(PendingSessionToolTurn),
}

/// Canonical facts needed before registering a run. Admission still checks
/// the pending marker and full transcript after registration.
#[derive(Debug, PartialEq, Eq)]
pub struct SessionPreflight {
    /// The session has neither a title nor messages.
    pub needs_initial_title: bool,
    /// The latest assistant requested tools, so its run may need Plan recovery.
    pub last_assistant_tool_turn: Option<SessionToolTurn>,
}

/// Identity of the latest assistant message when it contains tool calls.
#[derive(Debug, PartialEq, Eq)]
pub struct SessionToolTurn {
    /// Run that requested the tools.
    pub run_id: String,
    /// One-based position. A single run can request tools more than once.
    pub sequence: u64,
}

impl SessionToolTurn {
    /// Locate the last assistant even when users or tools wrote later messages.
    pub fn latest(records: &[SessionMessage]) -> Option<Self> {
        records
            .iter()
            .rev()
            .find(|record| record.message.role == colossus_contracts::ModelMessageRole::Assistant)
            .filter(|record| !record.message.tool_calls.is_empty())
            .map(|record| Self {
                run_id: record.run_id.clone(),
                sequence: record.sequence,
            })
    }
}

/// Canonical event-sourced session and append-only message repository.
pub trait SessionRepository: Send + Sync {
    /// Create an empty durable session with a caller-supplied stable id.
    fn create_session(
        &self,
        id: &str,
        title: Option<&str>,
        actor: Actor,
    ) -> Result<SessionSummary, StoreError>;

    /// Set the current session title with an audited canonical event.
    fn set_title(&self, id: &str, title: &str, actor: Actor) -> Result<SessionSummary, StoreError>;

    /// Read the current summary for one exact session.
    fn get_session(&self, id: &str) -> Result<Option<SessionSummary>, StoreError>;

    /// Read setup facts without constructing a preview of the entire conversation.
    fn session_preflight(&self, id: &str) -> Result<Option<SessionPreflight>, StoreError> {
        let Some(summary) = self.get_session(id)? else {
            return Ok(None);
        };
        Ok(Some(SessionPreflight {
            needs_initial_title: summary.message_count == 0 && summary.title.is_none(),
            last_assistant_tool_turn: SessionToolTurn::latest(&self.list_messages(id)?),
        }))
    }

    /// List recent unarchived sessions, newest first.
    fn list_sessions(&self, limit: usize) -> Result<Vec<SessionSummary>, StoreError>;

    /// Read the latest unarchived session using the same ordering as the recent list.
    fn latest_session(&self) -> Result<Option<SessionSummary>, StoreError> {
        Ok(self.list_sessions(1)?.into_iter().next())
    }

    /// List archived native sessions without altering their conversation history.
    fn list_archived_sessions(&self, _limit: usize) -> Result<Vec<SessionSummary>, StoreError> {
        Ok(Vec::new())
    }

    /// Read canonical native visibility, or the initial state for an existing session.
    fn session_lifecycle(&self, id: &str) -> Result<Option<SessionLifecycle>, StoreError> {
        Ok(self.get_session(id)?.map(|_| SessionLifecycle {
            session_id: id.into(),
            archived: false,
            revision: 0,
        }))
    }

    /// Read the linked continuation previously created for an incomplete conversation.
    fn recovery_continuation(
        &self,
        _source_id: &str,
        _source_revision: u64,
    ) -> Result<Option<colossus_contracts::SessionRecoveryLink>, StoreError> {
        Ok(None)
    }

    /// Create the linked continuation, copied messages and its effect disposition atomically.
    fn create_recovery_continuation(
        &self,
        _link: &colossus_contracts::SessionRecoveryLink,
        _messages: Vec<SessionMessageAppend>,
        _actor: Actor,
        _effects: RecoveryEffectReview,
    ) -> Result<(), StoreError> {
        Err(StoreError::Adapter(
            "session recovery is unavailable".into(),
        ))
    }

    /// Read the active effect-review hold that prevents agent tool use.
    fn pending_recovery_review(
        &self,
        _id: &str,
    ) -> Result<Option<colossus_contracts::SessionRecoveryLink>, StoreError> {
        Ok(None)
    }

    /// Record explicit operator review of the potentially executed effects.
    fn review_recovery_effects(&self, _id: &str, _actor: Actor) -> Result<(), StoreError> {
        Err(StoreError::Adapter(
            "session recovery is unavailable".into(),
        ))
    }

    /// Release a previous hold after the runtime verified the original recovery source.
    fn verify_recovery_effects(&self, _id: &str) -> Result<(), StoreError> {
        Err(StoreError::Adapter(
            "session recovery is unavailable".into(),
        ))
    }

    /// Compare and set native visibility. The runtime separately owns active-run admission.
    /// Adapters without durable lifecycle support reject writes.
    fn set_session_archived(
        &self,
        _id: &str,
        _archived: bool,
        _expected_revision: u64,
        _actor: Actor,
    ) -> Result<SessionLifecycle, StoreError> {
        Err(StoreError::Adapter(
            "native session lifecycle writes unavailable".into(),
        ))
    }

    /// Append one message using optimistic session-stream concurrency.
    fn append_message(
        &self,
        session_id: &str,
        run_id: &str,
        message: colossus_contracts::ModelMessage,
        actor: Actor,
    ) -> Result<SessionMessage, StoreError> {
        self.append_messages(
            session_id,
            run_id,
            vec![SessionMessageAppend { message, actor }],
        )?
        .pop()
        .ok_or_else(|| StoreError::Adapter("session append returned no message".into()))
    }

    /// Atomically append an ordered message batch using one journal transaction.
    fn append_messages(
        &self,
        session_id: &str,
        run_id: &str,
        messages: Vec<SessionMessageAppend>,
    ) -> Result<Vec<SessionMessage>, StoreError>;

    /// Append input and application-owned receipt events in one transaction.
    /// Adapters without this guarantee fail closed when auxiliary events are present.
    fn append_messages_with_events(
        &self,
        session_id: &str,
        run_id: &str,
        messages: Vec<SessionMessageAppend>,
        events: Vec<NewEvent>,
    ) -> Result<Vec<SessionMessage>, StoreError> {
        if !events.is_empty() {
            return Err(StoreError::Adapter(
                "atomic session input transactions unavailable".into(),
            ));
        }
        self.append_messages(session_id, run_id, messages)
    }

    /// Return an unsettled provider tool turn that blocks safe session continuation.
    fn pending_tool_turn(
        &self,
        session_id: &str,
    ) -> Result<Option<PendingSessionToolTurn>, StoreError>;

    /// Durably record provider tool-call intent before any tool effect begins.
    fn begin_tool_turn(
        &self,
        session_id: &str,
        pending: PendingSessionToolTurn,
        actor: Actor,
    ) -> Result<(), StoreError>;
    /// Atomically admit private application state with the pre-effect replay guard.
    fn begin_tool_turn_with_events(
        &self,
        session_id: &str,
        pending: PendingSessionToolTurn,
        actor: Actor,
        events: Vec<NewEvent>,
    ) -> Result<(), StoreError> {
        if !events.is_empty() {
            return Err(StoreError::Adapter(
                "atomic tool-turn admission unavailable".into(),
            ));
        }
        self.begin_tool_turn(session_id, pending, actor)
    }

    /// Admit a tool turn against an already validated append-only prefix.
    /// Return fresh canonical history if the prefix changed or the caller
    /// included transient messages. Concurrent adapters must bind the check
    /// and marker to the same stream version.
    fn begin_tool_turn_after(
        &self,
        session_id: &str,
        pending: PendingSessionToolTurn,
        actor: Actor,
        admission: ToolTurnAdmission,
        _validated_messages: Option<usize>,
    ) -> Result<Option<Vec<ModelMessage>>, StoreError> {
        let prefix = self.checked_tool_prefix(session_id, &pending)?;
        admission.check_prefix(prefix.len())?;
        self.begin_tool_turn_with_events(session_id, pending, actor, admission.events)?;
        Ok(Some(prefix))
    }

    /// Recheck call identifiers before effects if another run may have written
    /// a tool exchange since the provider request.
    fn checked_tool_prefix(
        &self,
        session_id: &str,
        pending: &PendingSessionToolTurn,
    ) -> Result<Vec<ModelMessage>, StoreError> {
        let messages: Vec<_> = self
            .list_messages(session_id)?
            .into_iter()
            .map(|record| record.message)
            .collect();
        colossus_contracts::validate_model_transcript(&messages)
            .map_err(|error| StoreError::Adapter(error.to_string()))?;
        if messages
            .iter()
            .flat_map(|message| &message.tool_calls)
            .any(|call| pending.call_ids.contains(&call.call_id))
        {
            return Err(StoreError::Adapter(
                "session already contains a requested tool call id".into(),
            ));
        }
        Ok(messages)
    }

    /// Atomically append every call/result message and settle its write-ahead marker.
    fn complete_tool_turn(
        &self,
        session_id: &str,
        pending: &PendingSessionToolTurn,
        messages: Vec<SessionMessageAppend>,
        actor: Actor,
    ) -> Result<Vec<SessionMessage>, StoreError>;
    /// Commit complete tool messages, their guard and private state in one transaction.
    fn complete_tool_turn_with_events(
        &self,
        session_id: &str,
        pending: &PendingSessionToolTurn,
        messages: Vec<SessionMessageAppend>,
        actor: Actor,
        events: Vec<NewEvent>,
    ) -> Result<Vec<SessionMessage>, StoreError> {
        if !events.is_empty() {
            return Err(StoreError::Adapter(
                "atomic tool-turn settlement unavailable".into(),
            ));
        }
        self.complete_tool_turn(session_id, pending, messages, actor)
    }

    /// Reconstruct every append-only message in sequence order.
    fn list_messages(&self, session_id: &str) -> Result<Vec<SessionMessage>, StoreError>;

    /// Read the pending tool-turn marker or the conversation messages for admission.
    fn turn_history(&self, session_id: &str) -> Result<SessionTurnHistory, StoreError> {
        match self.pending_tool_turn(session_id)? {
            Some(pending) => Ok(SessionTurnHistory::PendingToolTurn(pending)),
            None => self
                .list_messages(session_id)
                .map(SessionTurnHistory::Messages),
        }
    }

    /// Return a bounded chronological page ending before an optional sequence.
    fn list_messages_page(
        &self,
        session_id: &str,
        before_sequence: Option<u64>,
        limit: usize,
        max_bytes: usize,
    ) -> Result<SessionMessagePage, StoreError> {
        let messages = self.list_messages(session_id)?;
        let upper = before_sequence.unwrap_or(u64::MAX);
        let mut page = Vec::new();
        let mut bytes = 0_usize;
        for message in messages
            .iter()
            .rev()
            .filter(|message| message.sequence < upper)
        {
            let encoded = serde_json::to_vec(message)
                .map_err(|error| StoreError::Adapter(error.to_string()))?;
            if encoded.len() > max_bytes {
                return Err(StoreError::Adapter(format!(
                    "session message {} exceeds the bounded page size",
                    message.sequence
                )));
            }
            if page.len() == limit.max(1) || (!page.is_empty() && bytes + encoded.len() > max_bytes)
            {
                break;
            }
            bytes = bytes.saturating_add(encoded.len());
            page.push(message.clone());
        }
        page.reverse();
        let before_sequence = page.first().map(|message| message.sequence);
        let has_more = before_sequence.is_some_and(|first| {
            messages
                .iter()
                .any(|message| message.sequence < first && message.sequence < upper)
        });
        Ok(SessionMessagePage {
            messages: page,
            before_sequence,
            has_more,
        })
    }
}

/// Canonical immutable context snapshots and explicit activation history.
pub trait ContextRepository: Send + Sync {
    /// Append and activate a new snapshot using session-stream concurrency.
    fn create(
        &self,
        snapshot: ContextSnapshot,
        actor: Actor,
    ) -> Result<ContextSnapshot, StoreError>;

    /// Reconstruct every snapshot for a session in creation order.
    fn list(&self, session_id: &str) -> Result<Vec<ContextSnapshot>, StoreError>;

    /// Return the explicitly active snapshot, if any.
    fn active(&self, session_id: &str) -> Result<Option<ContextSnapshot>, StoreError>;

    /// Latest activation version, including explicit restores of the same snapshot.
    fn activation_epoch(&self, _session_id: &str) -> Result<u64, StoreError> {
        Ok(0)
    }

    /// Activate an existing snapshot without mutating or deleting later snapshots.
    fn activate(
        &self,
        session_id: &str,
        snapshot_id: &str,
        actor: Actor,
    ) -> Result<ContextSnapshot, StoreError>;
}

/// Canonical event-sourced presentation preference repository.
pub trait PresentationRepository: Send + Sync {
    /// Reconstruct the current preference profile or defaults before its first mutation.
    fn load(&self) -> Result<TerminalPreferences, StoreError>;

    /// Append one complete replacement profile through optimistic concurrency.
    fn save(
        &self,
        preferences: TerminalPreferences,
        actor: Actor,
    ) -> Result<TerminalPreferences, StoreError>;

    /// Replace a previously observed profile only while its snapshot is current.
    fn save_if_current(
        &self,
        expected: &TerminalPreferences,
        preferences: TerminalPreferences,
        actor: Actor,
    ) -> Result<TerminalPreferences, StoreError>;

    /// Reconstruct the newest bounded terminal submissions in chronological order.
    fn list_history(&self, limit: usize) -> Result<Vec<String>, StoreError>;

    /// Append one encrypted terminal-history entry, deduplicating consecutive submissions.
    fn append_history(&self, entry: String, actor: Actor) -> Result<String, StoreError>;
}

/// Complete input for one context-preparation pass.
#[derive(Clone, Debug)]
pub struct ContextPreparationRequest {
    /// Safe opaque-state budget and canonical watermark, when available.
    pub continuation: Option<colossus_contracts::ProviderContinuationView>,
    /// Canonical session whose history is being prepared.
    pub session_id: String,
    /// System instructions included in the model budget.
    pub instructions: String,
    /// Ordered model-visible messages for the pending turn.
    pub messages: Vec<ModelMessage>,
    /// Tool schemas exposed to the selected model.
    pub tools: Vec<ModelToolDefinition>,
    /// Resolved model route and its effective token limits.
    pub route: ModelRoute,
    /// Execution provenance retained by compaction side effects.
    pub context: ExecutionContext,
    /// Create a snapshot even when the automatic threshold is not exceeded.
    pub force: bool,
}

/// Shared context preparation boundary used by every agent provider turn.
#[async_trait]
pub trait ContextPreparer: Send + Sync {
    /// Validate a frozen unfinished exchange without refreshing or rewriting its prefix.
    async fn prepare_replay(
        &self,
        _request: ContextPreparationRequest,
    ) -> Result<PreparedContext, ContextError> {
        Err(ContextError::Configuration(
            "this context service cannot preserve an unfinished provider exchange".into(),
        ))
    }

    /// Prepare a fresh, tool-free turn from recorded tool evidence.
    ///
    /// This must budget the actual projection without mutating canonical context.
    async fn prepare_tool_evidence(
        &self,
        _request: ContextPreparationRequest,
    ) -> Result<PreparedContext, ContextError> {
        Err(ContextError::Configuration(
            "this context service cannot recover from recorded tool evidence".into(),
        ))
    }

    /// Apply an active snapshot or create one when the configured budget requires it.
    async fn prepare(
        &self,
        request: ContextPreparationRequest,
    ) -> Result<PreparedContext, ContextError>;
}
/// Canonical task and key-decision lifecycle repository.
pub trait WorkRepository: Send + Sync {
    /// Create a new session-scoped task.
    fn create_task(&self, task: TaskRecord, actor: Actor) -> Result<TaskRecord, StoreError>;

    /// Append the complete next task state after validating immutable identity fields.
    fn update_task(&self, task: TaskRecord, actor: Actor) -> Result<TaskRecord, StoreError>;

    /// Reconstruct one task from canonical events.
    fn get_task(&self, id: &str) -> Result<Option<TaskRecord>, StoreError>;

    /// List bounded tasks with optional session and status filters.
    fn list_tasks(
        &self,
        session_id: Option<&str>,
        status: Option<TaskStatus>,
        limit: usize,
    ) -> Result<Vec<TaskRecord>, StoreError>;

    /// Create a new active key decision.
    fn create_decision(
        &self,
        decision: KeyDecision,
        actor: Actor,
    ) -> Result<KeyDecision, StoreError>;

    /// Append the complete next active key-decision state.
    fn update_decision(
        &self,
        decision: KeyDecision,
        actor: Actor,
    ) -> Result<KeyDecision, StoreError>;

    /// Reconstruct one key decision from canonical events.
    fn get_decision(&self, id: &str) -> Result<Option<KeyDecision>, StoreError>;

    /// List bounded workspace decisions, optionally filtering by origin session and status.
    fn list_decisions(
        &self,
        session_id: Option<&str>,
        status: Option<DecisionStatus>,
        limit: usize,
    ) -> Result<Vec<KeyDecision>, StoreError>;

    /// Archive one active decision through a new immutable event.
    fn archive_decision(&self, id: &str, actor: Actor) -> Result<KeyDecision, StoreError>;

    /// Atomically supersede one active decision and create its replacement.
    fn supersede_decision(
        &self,
        id: &str,
        replacement: KeyDecision,
        actor: Actor,
    ) -> Result<(KeyDecision, KeyDecision), StoreError>;

    /// Create a new draft plan.
    fn create_plan(&self, plan: PlanRecord, actor: Actor) -> Result<PlanRecord, StoreError>;

    /// Append a validated draft edit or lifecycle transition.
    fn update_plan(&self, plan: PlanRecord, actor: Actor) -> Result<PlanRecord, StoreError>;

    /// Reconstruct one canonical plan.
    fn get_plan(&self, id: &str) -> Result<Option<PlanRecord>, StoreError>;

    /// List bounded plans with optional session and status filters.
    fn list_plans(
        &self,
        session_id: Option<&str>,
        status: Option<PlanStatus>,
        limit: usize,
    ) -> Result<Vec<PlanRecord>, StoreError>;

    /// Create a new active bounded-autonomy goal.
    fn create_goal(&self, goal: GoalRecord, actor: Actor) -> Result<GoalRecord, StoreError>;

    /// Atomically consume one approved plan and create its linked active goal.
    fn create_goal_from_plan(
        &self,
        goal: GoalRecord,
        executed_plan: PlanRecord,
        actor: Actor,
    ) -> Result<(GoalRecord, PlanRecord), StoreError>;

    /// Append a terminal goal state transition without changing iteration consumption.
    fn update_goal(&self, goal: GoalRecord, actor: Actor) -> Result<GoalRecord, StoreError>;

    /// Atomically append exactly one iteration from the caller's observed count.
    fn record_goal_iteration(
        &self,
        goal: GoalRecord,
        expected_iterations_completed: u16,
        actor: Actor,
    ) -> Result<GoalRecord, StoreError>;

    /// Reconstruct one canonical goal.
    fn get_goal(&self, id: &str) -> Result<Option<GoalRecord>, StoreError>;

    /// List bounded goals with optional session and status filters.
    fn list_goals(
        &self,
        session_id: Option<&str>,
        status: Option<GoalStatus>,
        limit: usize,
    ) -> Result<Vec<GoalRecord>, StoreError>;

    /// Create one queued durable child-agent job.
    fn create_subagent(&self, job: SubagentJob, actor: Actor) -> Result<SubagentJob, StoreError>;

    /// Create one queued child job with a private content-addressed instruction snapshot.
    ///
    /// The default preserves compatibility for repository adapters that predate automatic
    /// instruction loading. Durable implementations should store the reference atomically
    /// with job creation and return it only through
    /// [`WorkRepository::subagent_instruction_snapshot_id`].
    fn create_subagent_with_instruction_snapshot(
        &self,
        job: SubagentJob,
        instruction_snapshot_id: Option<String>,
        actor: Actor,
    ) -> Result<SubagentJob, StoreError> {
        let _ = instruction_snapshot_id;
        self.create_subagent(job, actor)
    }

    /// Append one validated child-agent lifecycle transition.
    fn update_subagent(&self, job: SubagentJob, actor: Actor) -> Result<SubagentJob, StoreError>;

    /// Commit queued job creation and application-owned participant registration atomically.
    fn create_subagent_with_events(
        &self,
        job: SubagentJob,
        instruction_snapshot_id: Option<String>,
        actor: Actor,
        events: Vec<NewEvent>,
    ) -> Result<SubagentJob, StoreError> {
        if !events.is_empty() {
            return Err(StoreError::Adapter(
                "atomic child registration unavailable".into(),
            ));
        }
        self.create_subagent_with_instruction_snapshot(job, instruction_snapshot_id, actor)
    }

    /// Commit a job transition and application-owned inbox closure or new attempt atomically.
    fn update_subagent_with_events(
        &self,
        job: SubagentJob,
        actor: Actor,
        events: Vec<NewEvent>,
    ) -> Result<SubagentJob, StoreError> {
        if !events.is_empty() {
            return Err(StoreError::Adapter(
                "atomic child transition unavailable".into(),
            ));
        }
        self.update_subagent(job, actor)
    }

    /// Reconstruct one child-agent job.
    fn get_subagent(&self, id: &str) -> Result<Option<SubagentJob>, StoreError>;

    /// Return the private instruction snapshot reference for one child job.
    fn subagent_instruction_snapshot_id(&self, _id: &str) -> Result<Option<String>, StoreError> {
        Ok(None)
    }

    /// List bounded child-agent jobs.
    fn list_subagents(
        &self,
        session_id: Option<&str>,
        status: Option<SubagentStatus>,
        limit: usize,
    ) -> Result<Vec<SubagentJob>, StoreError>;

    /// Page all child jobs in ascending ID order with their creation snapshot references.
    /// The cursor is exclusive; zero limit returns an empty page. Recovery adapters must
    /// use bounded indexed discovery and canonical creation/tail reads.
    fn subagent_recovery_page(
        &self,
        _after_id: Option<&str>,
        limit: usize,
    ) -> Result<Vec<SubagentRecoveryEntry>, StoreError> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        Err(StoreError::Adapter(
            "paginated subagent recovery is unsupported by this work repository".into(),
        ))
    }
}
/// One current child job and its immutable private instruction snapshot reference.
pub type SubagentRecoveryEntry = (SubagentJob, Option<String>);

/// Canonical event-sourced memory lifecycle repository.
pub trait MemoryRepository: Send + Sync {
    /// Create a new active canonical record.
    fn create(&self, record: MemoryRecord, actor: Actor) -> Result<MemoryRecord, StoreError>;

    /// Load one reconstructed canonical record.
    fn get_memory(&self, id: &str) -> Result<Option<MemoryRecord>, StoreError>;

    /// Append a new active state for one existing record without changing identity or scope.
    fn update(&self, record: MemoryRecord, actor: Actor) -> Result<MemoryRecord, StoreError>;

    /// List bounded active canonical records before policy filtering.
    fn list_active(&self, limit: usize) -> Result<Vec<MemoryRecord>, StoreError>;

    /// List bounded canonical records with an optional lifecycle filter.
    fn list_memories(
        &self,
        status: Option<colossus_contracts::MemoryStatus>,
        limit: usize,
    ) -> Result<Vec<MemoryRecord>, StoreError>;

    /// Archive a canonical record using a new lifecycle event.
    fn archive(&self, id: &str, actor: Actor) -> Result<MemoryRecord, StoreError>;

    /// Atomically supersede one record and create its replacement.
    fn supersede(
        &self,
        id: &str,
        replacement: MemoryRecord,
        actor: Actor,
    ) -> Result<(MemoryRecord, MemoryRecord), StoreError>;
}
/// Canonical event-sourced research runs, evidence, and claims.
pub trait ResearchRepository: Send + Sync {
    /// Create one running research aggregate.
    fn create_run(&self, run: ResearchRun, actor: Actor) -> Result<ResearchRun, StoreError>;

    /// Append a validated lifecycle/progress update.
    fn update_run(&self, run: ResearchRun, actor: Actor) -> Result<ResearchRun, StoreError>;

    /// Reconstruct one canonical run.
    fn get_run(&self, id: &str) -> Result<Option<ResearchRun>, StoreError>;

    /// List bounded runs with optional session filtering.
    fn list_runs(
        &self,
        session_id: Option<&str>,
        limit: usize,
    ) -> Result<Vec<ResearchRun>, StoreError>;

    /// Append one canonical evidence source with a stable label.
    fn add_source(
        &self,
        source: ResearchSource,
        actor: Actor,
    ) -> Result<ResearchSource, StoreError>;

    /// List source records in stable label order.
    fn list_sources(&self, run_id: &str) -> Result<Vec<ResearchSource>, StoreError>;

    /// Append one source-backed canonical claim.
    fn add_claim(&self, claim: ResearchClaim, actor: Actor) -> Result<ResearchClaim, StoreError>;

    /// List claims in durable append order.
    fn list_claims(&self, run_id: &str) -> Result<Vec<ResearchClaim>, StoreError>;
}
/// Canonical native-integration repository, independent of portable plugin state.
pub trait IntegrationRepository: AggregateRepository {
    /// Reconstruct one integration connection.
    fn get_integration(&self, name: &str) -> Result<Option<IntegrationConnection>, StoreError>;

    /// List integration connections in deterministic name order.
    fn list_integrations(&self, limit: usize) -> Result<Vec<IntegrationConnection>, StoreError>;

    /// Append a validated next connection state using optimistic concurrency.
    fn save_integration(
        &self,
        connection: IntegrationConnection,
        actor: Actor,
    ) -> Result<IntegrationConnection, StoreError>;

    /// Append an explicit disconnection event without deleting history.
    fn disconnect_integration(
        &self,
        name: &str,
        actor: Actor,
        updated_at: &str,
    ) -> Result<IntegrationConnection, StoreError>;
}

/// Machine-scoped Agent Plugin lifecycle repository.
pub trait PluginRepository: Send + Sync {
    /// Return every installed lifecycle record in deterministic name/digest order.
    fn list_plugins(&self, limit: usize) -> Result<Vec<PluginInstallation>, StoreError>;

    /// Return one exact installed digest.
    fn get_plugin(
        &self,
        name: &str,
        digest: &str,
    ) -> Result<Option<PluginInstallation>, StoreError>;

    /// Return the active digest for one plugin name.
    fn active_plugin(&self, name: &str) -> Result<Option<PluginInstallation>, StoreError>;

    /// Append one validated installation.
    fn install_plugin(
        &self,
        installation: PluginInstallation,
        actor: Actor,
    ) -> Result<PluginInstallation, StoreError>;

    /// Atomically select or clear the active digest for one plugin name.
    fn set_active_plugin(
        &self,
        name: &str,
        digest: Option<&str>,
        actor: Actor,
        updated_at: &str,
    ) -> Result<Option<PluginInstallation>, StoreError>;

    /// Append an uninstall transition for one exact digest.
    fn uninstall_plugin(
        &self,
        name: &str,
        digest: &str,
        actor: Actor,
        updated_at: &str,
    ) -> Result<PluginInstallation, StoreError>;
}

/// Workflow definitions and run projections.
pub trait WorkflowRepository: Send + Sync {
    /// Persist a definition and immutable hash/provenance.
    fn register(
        &self,
        definition: &WorkflowDefinition,
        content_hash: &str,
        provenance: &str,
    ) -> Result<(), StoreError>;

    /// Load an exact definition version.
    fn definition(
        &self,
        name: &str,
        version: &str,
    ) -> Result<Option<(WorkflowDefinition, String)>, StoreError>;

    /// Load a run projection.
    fn run(&self, run_id: &str) -> Result<Option<WorkflowRun>, StoreError>;

    /// List bounded run projections.
    fn runs(&self, limit: usize) -> Result<Vec<WorkflowRun>, StoreError>;

    /// Persist one new hash-pinned workflow schedule.
    fn create_schedule(
        &self,
        schedule: &WorkflowSchedule,
        actor: Actor,
    ) -> Result<WorkflowSchedule, StoreError>;

    /// Persist an explicit enabled/disabled schedule transition.
    fn set_schedule_enabled(
        &self,
        schedule_id: &str,
        enabled: bool,
        updated_at: &str,
        actor: Actor,
    ) -> Result<WorkflowSchedule, StoreError>;

    /// Reconstruct one canonical schedule.
    fn schedule(&self, schedule_id: &str) -> Result<Option<WorkflowSchedule>, StoreError>;

    /// List bounded schedules in deterministic identifier order.
    fn schedules(&self, limit: usize) -> Result<Vec<WorkflowSchedule>, StoreError>;

    /// Persist one new hash-pinned authenticated workflow webhook.
    fn create_webhook(
        &self,
        webhook: &WorkflowWebhook,
        actor: Actor,
    ) -> Result<WorkflowWebhook, StoreError>;

    /// Persist an explicit enabled/disabled webhook transition.
    fn set_webhook_enabled(
        &self,
        webhook_id: &str,
        enabled: bool,
        updated_at: &str,
        actor: Actor,
    ) -> Result<WorkflowWebhook, StoreError>;

    /// Reconstruct one canonical webhook.
    fn webhook(&self, webhook_id: &str) -> Result<Option<WorkflowWebhook>, StoreError>;

    /// List bounded webhooks in deterministic identifier order.
    fn webhooks(&self, limit: usize) -> Result<Vec<WorkflowWebhook>, StoreError>;

    /// Reconstruct one accepted delivery by webhook and replay identifier.
    fn webhook_delivery(
        &self,
        webhook_id: &str,
        delivery_id: &str,
    ) -> Result<Option<WorkflowWebhookDelivery>, StoreError>;

    /// Persist one new hash-pinned repository-event subscription.
    fn create_subscription(
        &self,
        subscription: &WorkflowSubscription,
        actor: Actor,
    ) -> Result<WorkflowSubscription, StoreError>;

    /// Persist an explicit enabled/disabled subscription transition.
    fn set_subscription_enabled(
        &self,
        subscription_id: &str,
        enabled: bool,
        updated_at: &str,
        actor: Actor,
    ) -> Result<WorkflowSubscription, StoreError>;

    /// Reconstruct one canonical repository-event subscription.
    fn subscription(
        &self,
        subscription_id: &str,
    ) -> Result<Option<WorkflowSubscription>, StoreError>;

    /// List bounded subscriptions in deterministic identifier order.
    fn subscriptions(&self, limit: usize) -> Result<Vec<WorkflowSubscription>, StoreError>;

    /// Reconstruct one accepted source-event delivery for idempotent replay handling.
    fn subscription_delivery(
        &self,
        subscription_id: &str,
        source_event_id: &str,
    ) -> Result<Option<WorkflowSubscriptionDelivery>, StoreError>;
}
