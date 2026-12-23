use super::*;
use crate::{validate_identifier, validation::fingerprint};
use colossus_sdk::{
    CreateRunRequest, IdempotencyKey, InputContentPart, InteractionAnswer,
    RespondInteractionRequest,
};
use std::collections::BTreeSet;

use crate::storage::Admission;

mod plans;
mod tool_interface;

pub(super) fn stream(project: &str, task: &str) -> String {
    format!("cloud.task:{project}:{task}")
}
pub(super) fn command_stream(project: &str, node: &str, command: &str) -> String {
    format!("cloud.command:{project}:{node}:{command}")
}

impl CloudRepository {
    /// Open a lookup-only admission for a previously accepted caller key on this node.
    /// The normal create route still verifies visibility, thread binding and request equality.
    pub async fn retained_submission(
        &self,
        caller: &CloudCaller,
        node: &str,
        request: &CreateRunRequest,
    ) -> CloudResult<Option<Self>> {
        caller.require(CloudPermission::Execute)?;
        let task_id = super::threads::submission_id(caller, request)?;
        match self.task(caller.project_id(), &task_id).await {
            Ok(task) if task.node_id == node && task.subject == caller.subject() => {
                Ok(Some(Self {
                    reconcile_only: true,
                    ..self.clone()
                }))
            }
            Ok(_) => Err(CloudError::Conflict),
            Err(CloudError::NotFound) => Ok(None),
            Err(error) => Err(error),
        }
    }
    /// Atomically allocate a fixed-node task and its dispatch command. Identical retries reuse both.
    pub(super) async fn allocate_task(
        &self,
        caller: &CloudCaller,
        node_id: &str,
        request: CreateRunRequest,
        conversation: Option<(crate::CloudThread, u64)>,
    ) -> CloudResult<CloudTask> {
        self.allocate_task_with_branch(caller, node_id, request, conversation, None)
            .await
    }
    pub(super) async fn allocate_task_with_branch(
        &self,
        caller: &CloudCaller,
        node_id: &str,
        mut request: CreateRunRequest,
        conversation: Option<(crate::CloudThread, u64)>,
        branch_parent: Option<crate::CloudThread>,
    ) -> CloudResult<CloudTask> {
        caller.require(CloudPermission::Execute)?;
        if let Some((thread, _)) = &conversation {
            crate::visibility::require_thread(thread, caller)?;
        }
        let node = self.node_for_caller(caller, node_id).await?;
        if node.revoked || !node.roles.contains(&request.role) {
            return Err(CloudError::PermissionDenied);
        }
        // Only the source-bound branch service may install runtime branch context.
        if request.session_id.as_ref().is_some_and(|session| {
            conversation
                .as_ref()
                .and_then(|(thread, _)| thread.session_id.as_ref())
                != Some(session)
        }) || request.branch.is_some() != branch_parent.is_some()
            || !request.plugin_skill_ids.is_empty()
            || request.input.is_empty()
            || request.input.len() > 128
            || request.max_turns > u32::from(colossus_contracts::MAX_MODEL_TURNS_PER_RUN)
            || request.input.iter().any(|part| match part {
                InputContentPart::Text(_) => false,
                InputContentPart::Artifact(id) => {
                    node.execution_kind != crate::ExecutionKind::Hosted
                        || crate::validate_identifier(id).is_err()
                }
            })
        {
            return Err(CloudError::InvalidArgument);
        }
        if request.plan_action.is_some() {
            self.require_personal_plan(caller, &node, conversation.as_ref(), &request)
                .await?;
        }
        let input_bytes: usize = request
            .input
            .iter()
            .map(|part| match part {
                InputContentPart::Text(text) => text.len(),
                _ => 0,
            })
            .sum();
        if (input_bytes == 0
            && !request
                .input
                .iter()
                .any(|part| matches!(part, InputContentPart::Artifact(_))))
            || input_bytes > 1024 * 1024
        {
            return Err(CloudError::ResourceExhausted);
        }
        let task_id = super::threads::submission_id(caller, &request)?;
        request.idempotency_key =
            IdempotencyKey::new(format!("cloud-{}-{task_id}", caller.project_id()))
                .map_err(|_| CloudError::InvalidArgument)?;
        request.end_user_id = Some(caller.subject().into());
        let task = CloudTask {
            task_id: task_id.clone(),
            project_id: caller.project_id().into(),
            node_id: node_id.into(),
            subject: caller.subject().into(),
            created_at: super::threads::timestamp()?,
            updated_at: super::threads::timestamp()?,
            request: request.clone(),
            thread_id: conversation
                .as_ref()
                .map(|(thread, _)| thread.thread_id.clone()),
            source_read_only: false,
            history_complete: true,
            history_bounded: false,
            run_id: None,
            snapshot: None,
            dispatch_error: None,
            last_sequence: 0,
            released_bytes: 0,
            output_limited: false,
            revision: 1,
        };
        let command = PendingCommand {
            command_id: task_id.clone(),
            task_id: task_id.clone(),
            node_id: node_id.into(),
            command: Command::Create {
                request: Box::new(request),
            },
            reply: None,
            revision: 1,
        };
        let admission_stream = format!("cloud.admission:{}:{node_id}", caller.project_id());
        for _ in 0..8 {
            match self.task(caller.project_id(), &task_id).await {
                Ok(existing) => {
                    return if existing.request == task.request
                        && existing.node_id == task.node_id
                        && existing.subject == task.subject
                        && existing.thread_id == task.thread_id
                    {
                        Ok(existing)
                    } else {
                        Err(CloudError::Conflict)
                    };
                }
                Err(CloudError::NotFound) if self.reconcile_only => {
                    return Err(CloudError::Conflict);
                }
                Err(CloudError::NotFound) => {}
                Err(error) => return Err(error),
            }
            let (mut admission, revision) = match self.read::<Admission>(&admission_stream).await {
                Ok(value) => value,
                Err(CloudError::NotFound) => (Admission::default(), 0),
                Err(error) => return Err(error),
            };
            let mut active = BTreeSet::new();
            for id in &admission.active {
                let existing = self.task(caller.project_id(), id).await?;
                let settled = existing.snapshot.as_ref().is_some_and(|snapshot| {
                    snapshot.run.terminal.is_some()
                        && snapshot.run.status != colossus_sdk::RunStatus::OutcomeUnknown
                }) || existing
                    .dispatch_error
                    .as_ref()
                    .is_some_and(|error| error.code != colossus_sdk::ApiErrorCode::OutcomeUnknown);
                if !settled {
                    active.insert(id.clone());
                }
            }
            if active.len() >= colossus_cloud_protocol::MAX_ACTIVE_TASKS {
                return Err(CloudError::ResourceExhausted);
            }
            active.insert(task_id.clone());
            admission.active = active;
            let mut events = vec![
                self.event(
                    caller.subject(),
                    admission_stream.clone(),
                    revision,
                    "cloud.admission.allocated.v1",
                    &admission,
                )?,
                self.event(
                    caller.subject(),
                    format!(
                        "cloud.node-task:{}:{node_id}:{task_id}",
                        caller.project_id()
                    ),
                    0,
                    "cloud.node-task.allocated.v1",
                    &task_id,
                )?,
                self.event(
                    caller.subject(),
                    stream(caller.project_id(), &task_id),
                    0,
                    "cloud.task.allocated.v1",
                    &task,
                )?,
                self.event(
                    caller.subject(),
                    command_stream(caller.project_id(), node_id, &task_id),
                    0,
                    "cloud.command.created.v1",
                    &command,
                )?,
            ];
            if let Some(mut parent) = branch_parent.clone() {
                // Fence archive/revision changes atomically with child allocation.
                // No runtime transcript is copied into the cloud projection.
                let revision = parent.revision;
                parent.revision += 1;
                parent.updated_at = super::threads::timestamp()?;
                events.push(self.event(
                    caller.subject(),
                    super::threads::thread_stream(caller.project_id(), &parent.thread_id),
                    revision,
                    "cloud.thread.branch-created.v1",
                    &parent,
                )?);
            }
            if let Some((mut thread, expected_revision)) = conversation.clone() {
                if thread.revision != expected_revision {
                    return Err(CloudError::Conflict);
                }
                if thread.queued_task_ids.len() >= 64 {
                    return Err(CloudError::ResourceExhausted);
                }
                thread.queued_task_ids.push(task_id.clone());
                if thread.active_task_id.is_none() {
                    thread.active_task_id = Some(task_id.clone());
                }
                thread.revision = expected_revision + 1;
                thread.updated_at = super::threads::timestamp()?;
                events.push(self.queued_message(caller, &thread, &task)?);
                events.push(self.event(
                    caller.subject(),
                    super::threads::thread_stream(caller.project_id(), &thread.thread_id),
                    expected_revision,
                    "cloud.thread.turn-queued.v2",
                    &thread,
                )?);
            }
            // Existing idempotent results above remain readable across a peer outage.
            // Fence all new Fleet writes to the connection that released the profile.
            let placement = self
                .fleet_tool_placement(caller, &node, &task.request)
                .await?;
            let admission_owner = placement.map(|lease| self.with_lease(lease));
            match admission_owner
                .as_ref()
                .unwrap_or(self)
                .commit(events)
                .await
            {
                Ok(_) => return Ok(task),
                Err(colossus_ports::StoreError::Conflict { .. }) => {
                    continue;
                }
                Err(error) => return Err(error.into()),
            }
        }
        Err(CloudError::Conflict)
    }

    /// Read the task's released state only inside the authenticated project.
    pub async fn get_task(&self, caller: &CloudCaller, task_id: &str) -> CloudResult<CloudTask> {
        caller.require(CloudPermission::Read)?;
        self.task_for_caller(caller, task_id).await
    }

    /// Read a bounded page of task identities using the journal's indexed project namespace.
    pub async fn list_tasks(
        &self,
        caller: &CloudCaller,
        after: Option<&str>,
        limit: usize,
    ) -> CloudResult<Vec<CloudTask>> {
        caller.require(CloudPermission::Read)?;
        if let Some(after) = after {
            validate_identifier(after)?;
        }
        self.query_entities(
            caller,
            EntityQuery {
                kind: EntityKind::Task,
                after: after.map(str::to_owned),
                limit: limit.min(100),
                ..Default::default()
            },
        )
        .await?
        .into_iter()
        .map(|record| record.value.try_into())
        .collect()
    }

    /// Queue cooperative cancellation beneath explicit control permission.
    pub async fn cancel_task(
        &self,
        caller: &CloudCaller,
        task_id: &str,
        mutation_id: &str,
    ) -> CloudResult<PendingCommand> {
        caller.require(CloudPermission::Control)?;
        let task = self.task_for_caller(caller, task_id).await?;
        if task.source_read_only {
            return Err(CloudError::PermissionDenied);
        }
        let run_id = task.run_id.clone().ok_or(CloudError::Conflict)?;
        self.queue_mutation(
            caller,
            &task,
            mutation_id,
            Command::Cancel {
                run_id,
                idempotency_key: IdempotencyKey::new(format!(
                    "cloud-cancel-{task_id}-{mutation_id}"
                ))
                .map_err(|_| CloudError::InvalidArgument)?,
            },
        )
        .await
    }

    /// Queue an exact prompt/approval answer. Approval authority is independent of cancellation.
    pub async fn respond_task(
        &self,
        caller: &CloudCaller,
        task_id: &str,
        mutation_id: &str,
        request: RespondInteractionRequest,
    ) -> CloudResult<PendingCommand> {
        caller.require(
            if matches!(request.response, InteractionAnswer::Approval { .. }) {
                CloudPermission::Approve
            } else {
                CloudPermission::Control
            },
        )?;
        let task = self.task_for_caller(caller, task_id).await?;
        self.queue_interaction_response(caller, &task, mutation_id, request)
            .await
    }

    /// Answer an exact interaction in the caller's personal hosted-chat environment.
    /// Current execution and control authority plus both immutable owner bindings are
    /// required. This grants no approval authority for shared nodes or other tasks;
    /// the runtime independently checks its application grant and one-use receipt.
    pub async fn respond_personal_task(
        &self,
        caller: &CloudCaller,
        task_id: &str,
        mutation_id: &str,
        request: RespondInteractionRequest,
    ) -> CloudResult<PendingCommand> {
        caller.require(CloudPermission::Execute)?;
        caller.require(CloudPermission::Control)?;
        let task = self.task_for_caller(caller, task_id).await?;
        let thread_id = task
            .thread_id
            .as_deref()
            .ok_or(CloudError::PermissionDenied)?;
        let thread = self.thread_for_caller(caller, thread_id).await?;
        let node = self.node_for_caller(caller, &task.node_id).await?;
        if thread.owner_user_id.as_deref() != Some(caller.subject())
            || node.owner_user_id.as_deref() != Some(caller.subject())
        {
            return Err(CloudError::PermissionDenied);
        }
        self.queue_interaction_response(caller, &task, mutation_id, request)
            .await
    }

    async fn queue_interaction_response(
        &self,
        caller: &CloudCaller,
        task: &CloudTask,
        mutation_id: &str,
        mut request: RespondInteractionRequest,
    ) -> CloudResult<PendingCommand> {
        if task.source_read_only {
            return Err(CloudError::PermissionDenied);
        }
        if task.run_id.as_deref() != Some(&request.run_id) {
            return Err(CloudError::PermissionDenied);
        }
        request.idempotency_key =
            IdempotencyKey::new(format!("cloud-respond-{}-{mutation_id}", task.task_id))
                .map_err(|_| CloudError::InvalidArgument)?;
        self.queue_mutation(
            caller,
            task,
            mutation_id,
            Command::Respond {
                request: Box::new(request),
            },
        )
        .await
    }

    /// Queue an independently read-authorized inbox inspection for this task's fixed node.
    pub async fn inspect_inboxes(
        &self,
        caller: &CloudCaller,
        task_id: &str,
        request_id: &str,
        participant_id: Option<String>,
        after_sequence: u64,
    ) -> CloudResult<PendingCommand> {
        caller.require(CloudPermission::Read)?;
        let task = self.task_for_caller(caller, task_id).await?;
        // Shared conversation visibility does not convey private collaboration ownership.
        if task.source_read_only {
            return Err(CloudError::PermissionDenied);
        }
        let root_run_id = task.run_id.clone().ok_or(CloudError::Conflict)?;
        if let Some(id) = &participant_id {
            validate_identifier(id)?;
        }
        self.queue_mutation(
            caller,
            &task,
            request_id,
            Command::InspectInboxes {
                root_run_id,
                participant_id,
                after_sequence,
            },
        )
        .await
    }

    /// Queue one stable opt-in auxiliary prediction under execution authority.
    pub async fn predict_next_prompt(
        &self,
        caller: &CloudCaller,
        task_id: &str,
    ) -> CloudResult<PendingCommand> {
        caller.require(CloudPermission::Execute)?;
        let task = self.task_for_caller(caller, task_id).await?;
        if task.source_read_only {
            return Err(CloudError::PermissionDenied);
        }
        // An optional prediction must never wake or send an unknown operation to
        // an older/offline connector. Advertisement is metadata, not authority.
        let now = u64::try_from(time::OffsetDateTime::now_utc().unix_timestamp())
            .map_err(|_| CloudError::Storage)?;
        let presence = self
            .store
            .read_lease(caller.project_id(), &task.node_id, now)
            .await?;
        if !presence
            .capabilities
            .iter()
            .any(|capability| capability == colossus_sdk::NEXT_PROMPT_CAPABILITY)
        {
            return Err(CloudError::Conflict);
        }
        if task
            .snapshot
            .as_ref()
            .is_none_or(|snapshot| snapshot.run.status != colossus_sdk::RunStatus::Completed)
        {
            return Err(CloudError::Conflict);
        }
        let source_run_id = task.run_id.clone().ok_or(CloudError::Conflict)?;
        self.queue_mutation(
            caller,
            &task,
            "next-prompt-prediction-v1",
            Command::PredictNextPrompt { source_run_id },
        )
        .await
    }

    async fn queue_mutation(
        &self,
        caller: &CloudCaller,
        task: &CloudTask,
        mutation_id: &str,
        command: Command,
    ) -> CloudResult<PendingCommand> {
        validate_identifier(mutation_id)?;
        if self.node(caller.project_id(), &task.node_id).await?.revoked {
            return Err(CloudError::PermissionDenied);
        }
        let command_id = fingerprint(
            &serde_json::to_vec(&(task.task_id.as_str(), caller.subject(), mutation_id))
                .map_err(|_| CloudError::InvalidArgument)?,
        )[..32]
            .to_owned();
        let pending = PendingCommand {
            command_id: command_id.clone(),
            task_id: task.task_id.clone(),
            node_id: task.node_id.clone(),
            command,
            reply: None,
            revision: 1,
        };
        let stream = command_stream(caller.project_id(), &task.node_id, &command_id);
        match self
            .append(
                caller.subject(),
                stream.clone(),
                0,
                "cloud.command.created.v1",
                &pending,
            )
            .await
        {
            Ok(()) => Ok(pending),
            Err(CloudError::Conflict) => {
                let (existing, _) = self.read::<PendingCommand>(&stream).await?;
                if existing.command != pending.command || existing.task_id != pending.task_id {
                    return Err(CloudError::Conflict);
                }
                Ok(existing)
            }
            Err(error) => Err(error),
        }
    }

    pub(super) async fn task_for_caller(
        &self,
        caller: &CloudCaller,
        task_id: &str,
    ) -> CloudResult<CloudTask> {
        let task = self.task(caller.project_id(), task_id).await?;
        self.node_for_caller(caller, &task.node_id).await?;
        if let Some(thread) = &task.thread_id {
            self.thread_for_caller(caller, thread).await?;
        }
        Ok(task)
    }
    pub(super) async fn task(&self, project: &str, task_id: &str) -> CloudResult<CloudTask> {
        validate_identifier(project)?;
        validate_identifier(task_id)?;
        let (task, revision) = self.read::<CloudTask>(&stream(project, task_id)).await?;
        if task.project_id != project || task.task_id != task_id || task.revision != revision {
            return Err(CloudError::Storage);
        }
        Ok(task)
    }
}
