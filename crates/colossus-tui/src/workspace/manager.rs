//! Bounded inventory, lazy preview and canonical archival coordination.

use super::*;
use crate::session_manager::{ManagerEntry, SessionTab, roster::AgentGroup};

pub(crate) struct PreviewData {
    pub(super) messages: Vec<InteractiveSessionBrowserMessage>,
    pub(super) work: Option<SidebarSnapshot>,
}

#[derive(Default)]
pub(super) struct PreviewRead {
    task: Option<tokio::task::JoinHandle<()>>,
    key: Option<(String, u64)>,
    last: Option<Instant>,
}

impl Drop for PreviewRead {
    fn drop(&mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}

impl Workspace {
    pub(super) fn open_manager(&mut self, tab: SessionTab) {
        crate::dictation::cancel(&mut self.active);
        self.active.text_selection.clear();
        self.active.selecting_text = false;
        self.active.workspace_center = true;
        let manager = &mut self.active.workspace_manager;
        manager.following = None;
        manager.tab = tab;
        manager.query.clear();
        manager.searching = false;
        manager.select(None);
        self.invalidate_catalog();
        self.update_manager();
        if tab == SessionTab::Open {
            self.active
                .workspace_manager
                .select(Some(self.active.session_id.clone()));
        } else if tab == SessionTab::Agents {
            self.active
                .workspace_manager
                .agents
                .select_parent(self.active.session_id.clone());
        }
    }

    pub(super) fn showing_agents(&self) -> bool {
        self.active.workspace_center && self.active.workspace_manager.tab == SessionTab::Agents
    }

    pub(super) fn follow_agent(&mut self, parent: String, job: String) {
        // Only resolve a row from a retained parent. A child must never go
        // through bootstrap or become an editable workspace session.
        let Some(state) = self.retained(&parent).filter(|state| {
            state.workspace == self.active.workspace
                && !state.workspace_archiving
                && !self.archived_catalog.iter().any(|entry| entry.id == parent)
        }) else {
            return;
        };
        let Some(node) = state.agents.get(&job).cloned() else {
            return;
        };
        self.switch(&parent);
        self.open_manager(SessionTab::Agents);
        let manager = &mut self.active.workspace_manager;
        manager.agents.focus_child(parent, job);
        manager.following = Some(crate::session_manager::follow::AgentTranscript::new(node));
    }

    pub(super) fn invalidate_catalog(&mut self) {
        self.catalog_generation = self.catalog_generation.wrapping_add(1);
        self.last_catalog = None;
        if let Some(task) = self.catalog_read.take() {
            task.abort();
        }
        self.preview_read.last = None;
        if let Some(task) = self.preview_read.task.take() {
            task.abort();
        }
    }

    fn retained(&self, id: &str) -> Option<&TuiState> {
        if id == self.active.session_id {
            Some(&self.active)
        } else {
            self.background.get(id)
        }
    }

    pub(super) fn update_manager(&mut self) {
        if !self.showing_agents() {
            self.active.workspace_manager.following = None;
            self.active.workspace_manager.agents.clear_groups();
        }
        if !self.active.workspace_center {
            return;
        }
        let tab = self.active.workspace_manager.tab;
        self.active.workspace_manager.catalog_error = match tab {
            SessionTab::History => self.catalog_errors[0].clone(),
            SessionTab::Archived => self.catalog_errors[1].clone(),
            SessionTab::Open | SessionTab::Agents => None,
        };
        let summaries = match tab {
            SessionTab::Open => self
                .order
                .iter()
                .filter_map(|id| {
                    self.retained(id).map(|state| {
                        self.catalog
                            .iter()
                            .find(|entry| &entry.id == id)
                            .cloned()
                            .unwrap_or_else(|| SessionSummary {
                                id: id.clone(),
                                title: first_prompt(state),
                                created_at: String::new(),
                                updated_at: String::new(),
                                message_count: state.footer.message_count,
                                last_run_id: None,
                                last_user_preview: first_prompt(state),
                            })
                    })
                })
                .collect::<Vec<_>>(),
            SessionTab::History => self.catalog.clone(),
            SessionTab::Archived => self.archived_catalog.clone(),
            SessionTab::Agents => {
                let groups = self
                    .active
                    .workspace_sessions
                    .iter()
                    .filter_map(|row| {
                        let state = self.retained(&row.id)?;
                        (state.workspace == self.active.workspace
                            && !state.workspace_archiving
                            && !self.archived_catalog.iter().any(|entry| entry.id == row.id))
                        .then(|| AgentGroup::new(row, state))
                    })
                    .collect();
                self.active.workspace_manager.entries.clear();
                self.active.workspace_manager.agents.update(groups);
                return;
            }
        };
        let entries = summaries
            .into_iter()
            .take(MAX_CATALOG_SESSIONS)
            .map(|summary| {
                let state = self.retained(&summary.id);
                let status = state.map_or(WorkspaceSessionStatus::Ready, |state| {
                    self.active
                        .workspace_sessions
                        .iter()
                        .find(|row| row.id == state.session_id)
                        .map_or(WorkspaceSessionStatus::Ready, |row| row.status)
                });
                let detail = state.map_or_else(
                    || {
                        if tab == SessionTab::Archived {
                            "Archived conversation".into()
                        } else {
                            "Saved conversation · open to continue".into()
                        }
                    },
                    |state| {
                        format!(
                            "{} · {} queued · {:?} mode",
                            state
                                .activity
                                .as_deref()
                                .unwrap_or(if state.workspace_archiving {
                                    "Updating archive…"
                                } else {
                                    "Open in this terminal"
                                }),
                            state.queue.len(),
                            state.mode
                        )
                    },
                );
                ManagerEntry {
                    companion_allowed: tab == SessionTab::Open && self.can_pin(&summary.id),
                    summary,
                    status,
                    open: state.is_some(),
                    detail: sanitize_approval_field(&detail.chars().take(256).collect::<String>()),
                    archive_allowed: state.is_none_or(can_close),
                    unsaved: state.is_some_and(|state| !state.session_saved),
                }
            })
            .collect();
        self.active.workspace_manager.entries = entries;
        self.active
            .workspace_manager
            .companion_id
            .clone_from(&self.companion_id);
        self.active.workspace_manager.reconcile();
        let id = self.active.workspace_manager.selected.clone();
        if let Some(messages) = id
            .as_deref()
            .and_then(|id| self.retained(id))
            .map(live_preview)
        {
            self.active.workspace_manager.preview.messages = messages;
        }
    }

    pub(super) fn refresh_preview(&mut self, host: Arc<dyn InteractiveHost>) {
        if self.showing_agents()
            && let Some(view) = &self.active.workspace_manager.following
        {
            if !view.needs_page(&self.active.agents)
                || self
                    .preview_read
                    .task
                    .as_ref()
                    .is_some_and(|task| !task.is_finished())
                || self
                    .preview_read
                    .last
                    .is_some_and(|time| time.elapsed() < Duration::from_secs(1))
            {
                return;
            }
            let generation = self.catalog_generation;
            let status = view.status(&self.active.agents);
            let session = view.job.child_session_id.clone();
            let events = self.events.clone();
            self.preview_read.last = Some(Instant::now());
            self.preview_read.task = Some(tokio::spawn(async move {
                let page =
                    tokio::time::timeout(Duration::from_secs(5), host.subagent_messages(&session))
                        .await
                        .ok()
                        .and_then(Result::ok);
                let _ = events
                    .send(WorkspaceEvent::AgentPage {
                        generation,
                        status,
                        page,
                    })
                    .await;
            }));
            return;
        }
        if !self.active.workspace_center || self.showing_agents() {
            if let Some(task) = self.preview_read.task.take() {
                task.abort();
            }
            self.preview_read.key = None;
            return;
        }
        let manager = &self.active.workspace_manager;
        let Some(id) = manager.selected.clone() else {
            return;
        };
        let generation = manager.preview.generation;
        let key = (id.clone(), generation);
        let changed = self.preview_read.key.as_ref() != Some(&key);
        if !changed
            && (self
                .preview_read
                .task
                .as_ref()
                .is_some_and(|task| !task.is_finished())
                || self
                    .preview_read
                    .last
                    .is_some_and(|time| time.elapsed() < Duration::from_secs(5)))
        {
            return;
        }
        if let Some(task) = self.preview_read.task.take() {
            task.abort();
        }
        self.preview_read.key = Some(key);
        self.preview_read.last = Some(Instant::now());
        self.active.workspace_manager.preview.loading = true;
        let open = self.retained(&id).is_some();
        let events = self.events.clone();
        self.preview_read.task = Some(tokio::spawn(async move {
            let read = async {
                let (messages, work) = tokio::join!(
                    async {
                        if open {
                            Ok(Vec::new())
                        } else {
                            host.preview_session(&id).await
                        }
                    },
                    host.session_work_status(&id)
                );
                Ok(PreviewData {
                    messages: messages?,
                    work: work.unwrap_or(None),
                })
            };
            let result = tokio::time::timeout(Duration::from_secs(5), read)
                .await
                .unwrap_or_else(|_| Err("session preview timed out".into()));
            let _ = events
                .send(WorkspaceEvent::Preview {
                    id,
                    generation,
                    result,
                })
                .await;
        }));
    }

    pub(super) fn receive_preview(
        &mut self,
        id: &str,
        generation: u64,
        result: Result<PreviewData, String>,
    ) {
        if !self.active.workspace_center
            || self.showing_agents()
            || self.active.workspace_manager.selected.as_deref() != Some(id)
            || self.active.workspace_manager.preview.generation != generation
            || self.active.workspace_manager.preview.id.as_deref() != Some(id)
        {
            return;
        }
        let live = self.retained(id).map(live_preview);
        self.preview_read.last = Some(Instant::now());
        let preview = &mut self.active.workspace_manager.preview;
        preview.loading = false;
        match result {
            Ok(mut data) => {
                if data.messages.len() > 8 {
                    data.messages.drain(..data.messages.len() - 8);
                }
                data.messages.retain(|message| {
                    matches!(
                        message.role,
                        ModelMessageRole::User | ModelMessageRole::Assistant
                    )
                });
                for message in &mut data.messages {
                    message.content = message.content.chars().take(2_000).collect();
                }
                if let Some(work) = data.work.as_mut() {
                    work.tasks.truncate(3);
                    work.goals.truncate(2);
                    work.mcp_servers.clear();
                    for (title, _) in &mut work.tasks {
                        *title =
                            sanitize_approval_field(&title.chars().take(256).collect::<String>());
                    }
                    for (title, _) in &mut work.goals {
                        *title =
                            sanitize_approval_field(&title.chars().take(256).collect::<String>());
                    }
                }
                preview.messages = live.unwrap_or(data.messages);
                preview.work = data.work;
                preview.failed = false;
            }
            Err(_) => {
                preview.failed = true;
            }
        }
    }

    pub(super) fn archive_session(
        &mut self,
        id: String,
        archived: bool,
        host: Arc<dyn InteractiveHost>,
    ) {
        if self.opening {
            self.active.append_entry(error_entry(
                "Wait for the session to finish opening before updating its archive state.",
            ));
            self.active.workspace_center = false;
            return;
        }
        if self.archive_target.is_some() {
            self.active.append_entry(error_entry(
                "Wait for the current archive update to finish.",
            ));
            self.active.workspace_center = false;
            return;
        }
        if archived && self.retained(&id).is_some_and(|state| !can_close(state)) {
            self.active.append_entry(error_entry(
                "Stop work, then send or clear the draft and queued inputs before closing the conversation.",
            ));
            self.active.workspace_center = false;
            return;
        }
        let replacement_needed =
            archived && id == self.active.session_id && self.background.is_empty();
        let unsaved = archived && self.retained(&id).is_some_and(|state| !state.session_saved);
        if id == self.active.session_id {
            self.active.workspace_archiving = true;
        } else if let Some(state) = self.background.get_mut(&id) {
            state.workspace_archiving = true;
        }
        let workspace = self.active.workspace.clone();
        let events = self.events.clone();
        self.archive_target = Some(id.clone());
        self.archive_task = Some(tokio::spawn(async move {
            let update = async {
                let replacement = if replacement_needed {
                    let snapshot = host.bootstrap(BootstrapRequest::default()).await?;
                    if snapshot.workspace != workspace || snapshot.session_id == id {
                        return Err("The host returned an invalid replacement conversation.".into());
                    }
                    Some(snapshot)
                } else {
                    None
                };
                if unsaved {
                    host.close_session_draft(&id)?;
                } else {
                    host.set_session_archived(&id, archived).await?;
                }
                Ok(replacement)
            };
            let result = tokio::time::timeout(Duration::from_secs(30), update)
                .await
                .unwrap_or_else(|_| {
                    Err("Archive update timed out; refresh to inspect its canonical state.".into())
                });
            let _ = events
                .send(WorkspaceEvent::Archived {
                    id,
                    archived,
                    result: Box::new(result),
                })
                .await;
        }));
    }

    pub(super) fn receive_archive(
        &mut self,
        id: &str,
        archived: bool,
        result: Result<Option<InteractiveSnapshot>, String>,
        host: Arc<dyn InteractiveHost>,
    ) {
        self.archive_target = None;
        if id == self.active.session_id {
            self.active.workspace_archiving = false;
        }
        if let Some(state) = self.background.get_mut(id) {
            state.workspace_archiving = false;
        }
        let replacement = match result {
            Ok(replacement) => replacement,
            Err(error) => {
                self.active.append_entry(error_entry(&format!(
                    "Session archive update failed: {error}"
                )));
                self.active.workspace_center = false;
                self.invalidate_catalog();
                return;
            }
        };
        // A draft's save reply may have been lost after committing. Closing the
        // local pane still does not change the canonical catalog observation.
        let closed_draft = archived && self.retained(id).is_some_and(|state| !state.session_saved);
        if !closed_draft {
            let summary = self
                .catalog
                .iter()
                .chain(&self.archived_catalog)
                .find(|entry| entry.id == id)
                .cloned();
            self.catalog.retain(|entry| entry.id != id);
            self.archived_catalog.retain(|entry| entry.id != id);
            if let Some(summary) = summary {
                if archived {
                    self.archived_catalog.insert(0, summary);
                } else {
                    self.catalog.insert(0, summary);
                }
            }
        }
        if archived {
            let manager = std::mem::take(&mut self.active.workspace_manager);
            if id == self.active.session_id {
                if let Some(next) = self.order.iter().find(|next| next.as_str() != id).cloned() {
                    self.switch(&next);
                } else if let Some(snapshot) = replacement {
                    self.observe_approval_mode(
                        snapshot.footer.approval_mode.clone(),
                        snapshot.footer.approval_mode_revision,
                    );
                    let mut next = TuiState::from_snapshot(snapshot);
                    self.inherit_preferences(&mut next);
                    self.inherit_skill_completions(&mut next);
                    next.footer.approval_mode.clone_from(&self.approval_mode);
                    next.footer.approval_mode_revision = self.approval_mode_revision;
                    next.dictation.port = self.active.dictation.port.clone();
                    next.preview_cache.set_picker(Picker::halfblocks());
                    let next_id = next.session_id.clone();
                    self.add_channel(next_id.clone());
                    self.order.push(next_id.clone());
                    self.background.insert(next_id.clone(), next);
                    self.switch(&next_id);
                    if host.refreshes_skill_completions(SkillCompletionRefresh::PaneOpened) {
                        self.refresh_skill_completions(host);
                    }
                } else {
                    self.active.append_entry(error_entry(
                        "Archived session retained until a replacement can be opened.",
                    ));
                    self.active.workspace_archiving = true;
                    self.active.workspace_center = false;
                    self.invalidate_catalog();
                    return;
                }
            }
            if let Some(mut detached) = self.background.remove(id) {
                // Archival admits only an idle state. Its adapter is shared
                // with other sessions, which may have begun recording while
                // this asynchronous update was pending.
                detached.dictation.port = None;
            }
            self.channels.remove(id);
            self.order.retain(|entry| entry != id);
            self.unread.remove(id);
            self.active.workspace_manager = manager;
            self.active.workspace_manager.select(None);
        } else {
            self.active.workspace_manager.tab = SessionTab::History;
            self.active.workspace_manager.select(None);
            self.active.workspace_manager.select(Some(id.into()));
        }
        self.active.workspace_center = true;
        self.invalidate_catalog();
        self.update_manager();
    }
}

fn can_close(state: &TuiState) -> bool {
    !state.is_busy()
        && state.overlay.is_none()
        && !state.workspace_archiving
        && state.draft().is_empty()
        && state.queue.is_empty()
        && state.pending_prompts.is_empty()
        && state.pending_setting_command.is_none()
        && state.pending_plan_command.is_none()
        && state.pending_plan_execution.is_none()
        && state.pending_images.is_empty()
        && !state.dictation.active
}

fn live_preview(state: &TuiState) -> Vec<InteractiveSessionBrowserMessage> {
    let mut messages = state
        .transcript
        .iter()
        .rev()
        .filter_map(|entry| {
            let role = match entry.kind {
                TranscriptKind::User => ModelMessageRole::User,
                TranscriptKind::Assistant => ModelMessageRole::Assistant,
                _ => return None,
            };
            let text = entry
                .document
                .blocks
                .iter()
                .filter_map(|block| match block {
                    PresentationBlock::Text(text) | PresentationBlock::Markdown(text) => {
                        Some(text.as_str())
                    }
                    _ => None,
                })
                .flat_map(|text| std::iter::once('\n').chain(text.chars()))
                .skip(1)
                .take(2_000)
                .collect::<String>();
            (!text.trim().is_empty()).then_some(InteractiveSessionBrowserMessage {
                role,
                content: text,
            })
        })
        .take(8)
        .collect::<Vec<_>>();
    messages.reverse();
    messages
}
