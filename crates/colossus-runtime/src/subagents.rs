use super::*;

impl Runtime {
    /// Load one canonical durable child-agent job.
    pub fn get_subagent(&self, id: &str) -> Result<Option<SubagentJob>, RuntimeError> {
        self.work.get_subagent(id).map_err(Into::into)
    }

    /// List bounded durable child-agent jobs.
    pub fn list_subagents(
        &self,
        session_id: Option<&str>,
        status: Option<SubagentStatus>,
        limit: usize,
    ) -> Result<Vec<SubagentJob>, RuntimeError> {
        self.work
            .list_subagents(session_id, status, limit)
            .map_err(Into::into)
    }

    /// Queue a durable child-agent job from an embedded or terminal caller.
    pub async fn queue_subagent(
        &self,
        session_id: &str,
        task: &str,
        role: &str,
    ) -> Result<SubagentJob, RuntimeError> {
        self.native_session_lifecycle
            .during(
                session_id,
                Box::pin(async {
                    let lineage = format!("manual-{}", Uuid::now_v7());
                    let prepared = self.prepare_agent_instructions("", "")?;
                    let instruction_snapshot_id = if let Some(snapshot) = prepared.snapshot {
                        self.instruction_snapshots.persist(&snapshot)?;
                        Some(snapshot.id().to_owned())
                    } else {
                        None
                    };
                    serde_json::from_value(
                        scope_plugin_catalog(
                            prepared.plugins,
                            self.execute_work_operation(WorkOperation::SubagentCreate {
                                session_id: session_id.into(),
                                parent_run_id: lineage.clone(),
                                parent_call_id: lineage,
                                task: task.into(),
                                role: role.into(),
                                allowed_tools: None,
                                instruction_snapshot_id,
                            }),
                        )
                        .await?,
                    )
                    .map_err(|error| RuntimeError::Config(error.to_string()))
                }),
            )
            .await?
    }

    /// Return scheduler counts without changing queued state.
    pub fn subagent_queue_status(
        &self,
        session_id: Option<&str>,
    ) -> Result<SubagentQueueStatus, RuntimeError> {
        let jobs = self.work.list_subagents(session_id, None, 1_000)?;
        let count = |status| jobs.iter().filter(|job| job.status == status).count();
        let running = count(SubagentStatus::Running);
        Ok(SubagentQueueStatus {
            total: jobs.len(),
            queued: count(SubagentStatus::Queued),
            running,
            completed: count(SubagentStatus::Completed),
            failed: count(SubagentStatus::Failed),
            cancelled: count(SubagentStatus::Cancelled),
            interrupted: count(SubagentStatus::Interrupted),
            max_concurrent: self.subagent_max_concurrent,
            available_slots: self.subagent_max_concurrent.saturating_sub(running),
        })
    }

    /// Cancel one queued or running child job. Late child output is never committed.
    pub async fn cancel_subagent(&self, id: &str) -> Result<SubagentJob, RuntimeError> {
        let cancelled = serde_json::from_value(
            self.execute_work_operation(WorkOperation::SubagentStop {
                id: id.into(),
                status: SubagentStatus::Cancelled,
                error: "Subagent job was cancelled.".into(),
            })
            .await?,
        )
        .map_err(|error| RuntimeError::Config(error.to_string()))?;
        self.emit_subagent_update(&cancelled).await;
        self.instruction_snapshots.take_job_catalog(id);
        Ok(cancelled)
    }

    /// Requeue one failed, cancelled, or interrupted child job.
    pub async fn requeue_subagent(&self, id: &str) -> Result<SubagentJob, RuntimeError> {
        let session_id = self
            .work
            .get_subagent(id)?
            .ok_or_else(|| StoreError::NotFound(format!("subagent {id}")))?
            .session_id;
        self.native_session_lifecycle
            .during(
                &session_id,
                Box::pin(async {
                    serde_json::from_value(
                        self.execute_work_operation(WorkOperation::SubagentRequeue {
                            id: id.into(),
                        })
                        .await?,
                    )
                    .map_err(|error| RuntimeError::Config(error.to_string()))
                }),
            )
            .await?
    }

    /// Drain queued jobs with bounded local concurrency using normal child agent runs.
    pub async fn drain_subagents(&self) -> Result<SubagentQueueStatus, RuntimeError> {
        self.drain_subagents_with_events().await
    }

    pub(super) async fn drain_subagents_with_events(
        &self,
    ) -> Result<SubagentQueueStatus, RuntimeError> {
        let _drain_guard = self.subagent_drain_lock.lock().await;
        let mut subagent_notifications = self.subagent_notify.subscribe();
        let mut set = JoinSet::new();
        loop {
            let available = self.subagent_max_concurrent.saturating_sub(set.len());
            let queued = if available == 0 {
                Vec::new()
            } else {
                self.work
                    .list_subagents(None, Some(SubagentStatus::Queued), 1_000)?
                    .into_iter()
                    .take(available)
                    .collect::<Vec<_>>()
            };
            for job in queued {
                let started: SubagentJob = serde_json::from_value(
                    self.execute_work_operation(WorkOperation::SubagentStart { id: job.id })
                        .await?,
                )
                .map_err(|error| RuntimeError::Config(error.to_string()))?;
                self.emit_subagent_update(&started).await;
                let job = started;
                let agent = Arc::clone(&self.agent);
                let max_turns = self.agent_max_turns;
                let prepared = (|| -> Result<_, RuntimeError> {
                    let retained = self.instruction_snapshots.take_job_catalog(&job.id);
                    let snapshot = self
                        .work
                        .subagent_instruction_snapshot_id(&job.id)?
                        .map(|id| self.instruction_snapshots.load(&id))
                        .transpose()?
                        .map(Arc::new);
                    let catalog = match retained {
                        Some(catalog) => catalog,
                        None => match &snapshot {
                            Some(snapshot) => {
                                self.plugin_catalog.restore(snapshot.plugin_digests())?
                            }
                            None => self.plugin_catalog.restore(&BTreeMap::new())?,
                        },
                    };
                    let selections = snapshot
                        .as_ref()
                        .map(|snapshot| snapshot.plugin_skill_ids().to_vec())
                        .unwrap_or_default();
                    let base = snapshot
                        .as_ref()
                        .map(|snapshot| snapshot.compose())
                        .unwrap_or_default();
                    let inherited =
                        compose_plugins(&catalog.records, &base, &selections, &[], true)?
                            .instructions;
                    let initiator = subagent_initiator(
                        self.journal.as_ref(),
                        &job.parent_run_id,
                        &job.session_id,
                    )?;
                    Ok((snapshot, catalog, selections, inherited, initiator))
                })();
                let (snapshot, catalog, selections, inherited_instructions, initiator) =
                    match prepared {
                        Ok(prepared) => prepared,
                        Err(error) => {
                            let terminal: SubagentJob = serde_json::from_value(self.execute_work_operation(WorkOperation::SubagentStop {
                            id: job.id.clone(), status: SubagentStatus::Failed,
                            error: bounded_tool_text(&format!("Captured delegation context is unavailable; start a new run. {error}"), 4096),
                        }).await?).map_err(|error| RuntimeError::Config(error.to_string()))?;
                            self.emit_subagent_update(&terminal).await;
                            continue;
                        }
                    };
                let interactions =
                    subagent_interaction_context(&self.subagent_event_sinks, &job.parent_run_id);
                set.spawn(
                    interactions.scope(scope_run_snapshots(snapshot, catalog, async move {
                        let child_instructions = format!(
                            "You are a durable Colossus child agent for job {}. Complete only the assigned task. Nested delegation is disabled. Return a concise result for the parent.",
                            job.id
                        );
                        let instructions = if inherited_instructions.is_empty() {
                            child_instructions
                        } else {
                            format!("{inherited_instructions}\n\n{child_instructions}")
                        };
                        let result = agent
                            .run_subagent_with_skills_as(
                                &job.role,
                                &instructions,
                                &job.task,
                                max_turns,
                                &job.child_session_id,
                                &job.id,
                                job.allowed_tools.as_deref(),
                                &selections,
                                initiator,
                            )
                            .await;
                        (job.id, result)
                    }))
                    .instrument(tracing::Span::current()),
                );
            }
            if set.is_empty() {
                break;
            }
            let joined = if set.len() < self.subagent_max_concurrent {
                tokio::select! {
                    joined = set.join_next() => joined,
                    notification = subagent_notifications.changed() => {
                        notification.map_err(|_| RuntimeError::Config(
                            "subagent scheduling notification channel disconnected".into()
                        ))?;
                        continue;
                    },
                }
            } else {
                set.join_next().await
            };
            let Some(joined) = joined else {
                continue;
            };
            let (id, result) = joined.map_err(|error| {
                RuntimeError::Config(format!("subagent scheduler join failed: {error}"))
            })?;
            let current = self
                .work
                .get_subagent(&id)?
                .ok_or_else(|| StoreError::NotFound(format!("subagent {id}")))?;
            if current.status == SubagentStatus::Cancelled {
                continue;
            }
            let transition = match result {
                Ok(result) => {
                    self.execute_work_operation(WorkOperation::SubagentComplete {
                        id: id.clone(),
                        child_run_id: result.run_id,
                        output: bounded_tool_text(&result.output, 64 * 1024),
                    })
                    .await
                }
                Err(error) => {
                    self.execute_work_operation(WorkOperation::SubagentStop {
                        id: id.clone(),
                        status: SubagentStatus::Failed,
                        error: bounded_tool_text(&error.to_string(), 64 * 1024),
                    })
                    .await
                }
            };
            match transition {
                Ok(value) => {
                    let terminal: SubagentJob = serde_json::from_value(value)
                        .map_err(|error| RuntimeError::Config(error.to_string()))?;
                    self.emit_subagent_update(&terminal).await;
                }
                Err(error) => {
                    let latest = self
                        .work
                        .get_subagent(&id)?
                        .ok_or_else(|| StoreError::NotFound(format!("subagent {id}")))?;
                    if latest.status != SubagentStatus::Cancelled {
                        return Err(error);
                    }
                }
            }
        }
        self.subagent_queue_status(None)
    }

    async fn emit_subagent_update(&self, job: &SubagentJob) {
        let events = self
            .subagent_event_sinks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&job.parent_run_id)
            .cloned();
        if let Some(sink) = events {
            let _ = sink
                .events
                .send(BufferedRunEvent {
                    envelope: RunEventEnvelope {
                        code_cell: None,
                        schema_version: 1,
                        run_id: job.parent_run_id.clone(),
                        session_id: job.session_id.clone(),
                        event: RunEvent::SubagentUpdated {
                            job: Box::new(job.clone()),
                        },
                    },
                    delivered: None,
                })
                .await;
        }
    }
}

fn subagent_initiator(
    journal: &dyn EventJournal,
    parent_run_id: &str,
    session_id: &str,
) -> Result<Actor, RuntimeError> {
    // Only the trusted manual queue path creates this lineage; model delegation
    // always carries the UUID of an already-started parent run.
    if parent_run_id
        .strip_prefix("manual-")
        .is_some_and(|id| Uuid::parse_str(id).is_ok())
    {
        return Ok(terminal_actor());
    }
    // The first prepared request records the authenticated initiator before any
    // delegate tool can execute. Read a bounded canonical prefix, so completed
    // parents and explicitly requeued children retain the same owner.
    journal
        .read_stream_from(&format!("run:{parent_run_id}"), 0, 16)?
        .into_iter()
        .find(|event| {
            event.event_type == "model.request.prepared.v1"
                && event.context.run_id.as_deref() == Some(parent_run_id)
                && event.context.session_id.as_deref() == Some(session_id)
                && matches!(
                    event.actor.actor_type,
                    ActorType::Application | ActorType::User
                )
                && !event.actor.id.is_empty()
        })
        .map(|event| event.actor)
        .ok_or_else(|| {
            RuntimeError::Config("Delegated run has no canonical parent initiator.".into())
        })
}

#[cfg(test)]
mod ownership_tests {
    use super::*;
    use colossus_testkit::InMemoryEventJournal;

    #[test]
    fn delegated_initiator_is_canonical_and_survives_parent_completion() {
        let journal = InMemoryEventJournal::default();
        let run = Uuid::now_v7().to_string();
        assert!(subagent_initiator(&journal, &run, "chat").is_err());
        let owner = Actor {
            actor_type: ActorType::Application,
            id: "app:owner".into(),
        };
        let context = ExecutionContext {
            run_id: Some(run.clone()),
            session_id: Some("chat".into()),
            ..ExecutionContext::default()
        };
        for (version, event_type, actor) in [
            (0, "model.request.prepared.v1", owner.clone()),
            (1, "run.completed.v1", system_actor("test")),
        ] {
            journal
                .append(NewEvent {
                    stream_id: format!("run:{run}"),
                    expected_stream_version: version,
                    event_version: 1,
                    classification: EventClassification::Domain,
                    event_type: event_type.into(),
                    actor,
                    context: context.clone(),
                    payload: json!({}),
                })
                .expect("parent evidence");
        }
        assert_eq!(
            subagent_initiator(&journal, &run, "chat").expect("completed parent owner"),
            owner
        );
        assert!(subagent_initiator(&journal, &run, "other-chat").is_err());
        assert!(subagent_initiator(&journal, "manual-invalid", "chat").is_err());
        assert_eq!(
            subagent_initiator(&journal, &format!("manual-{}", Uuid::now_v7()), "chat")
                .expect("trusted manual queue"),
            terminal_actor()
        );
    }
}
