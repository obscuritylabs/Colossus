//! Durable, owner-partitioned discovery over released API events.

use super::*;
use crate::{ListThreadsRequest, ListThreadsResponse, ThreadSummary};
use chacha20poly1305::{KeyInit as _, XChaCha20Poly1305};
use colossus_contracts::ProjectionMutation;
use colossus_journal_format::{open_projection_value, protect_projection_value};
use colossus_ports::{KeyProvider, ProjectionHandler, ProjectionStore};
use serde::de::DeserializeOwned;
use serde_json::Value;

mod query;

/// Replaceable index of released thread metadata. Canonical runs still authorize operations.
pub const THREAD_CATALOG_PROJECTION: &str = "api-thread-catalog-v1";

/// Read the current catalog under the owning host's catch-up and reset coordination.
pub trait ThreadCatalogReader: Send + Sync {
    /// Read a bounded page for an authenticated owner.
    fn list_threads(
        &self,
        caller: &CallerContext,
        request: &ListThreadsRequest,
    ) -> ApiResult<ListThreadsResponse>;

    /// Locate a thread's candidate versions in the canonical owner index, newest first.
    /// Return None while rebuilding so the repository can use its legacy cursor.
    fn run_index_versions(
        &self,
        caller: &CallerContext,
        session: &str,
        before: Option<u64>,
        limit: usize,
    ) -> ApiResult<Option<Vec<u64>>>;
}

/// Reducer and reader sharing one record format and the journal's payload-protection policy.
pub struct ThreadCatalog {
    keys: Arc<dyn KeyProvider>,
    cursor_cipher: XChaCha20Poly1305,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct IndexedThread {
    owner: String,
    activity: u64,
    summary: ThreadSummary,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct IndexedTitle {
    session_id: String,
    revision: u64,
    title: String,
}

fn invalid(message: &str) -> StoreError {
    StoreError::Verification(message.into())
}

fn id_key(owner: &str, session: &str) -> String {
    EventSourcedRunRepository::owner_thread_stream(owner, session)
}

fn title_key(session: &str) -> String {
    format!("title:{}", hex::encode(Sha256::digest(session.as_bytes())))
}

fn member_prefix(owner: &str, session: &str) -> String {
    format!("member:{}:", id_key(owner, session))
}

fn recent_prefix(owner: &str, include_archived: bool) -> String {
    let view = if include_archived { "all" } else { "active" };
    format!("{view}:{}:", hex::encode(Sha256::digest(owner.as_bytes())))
}

impl IndexedThread {
    fn recent_key(&self, include_archived: bool) -> String {
        format!(
            "{}{:016x}",
            recent_prefix(&self.owner, include_archived),
            !self.activity
        )
    }
}

impl ThreadCatalog {
    /// Use the keys belonging to the same runtime namespace as the projection store.
    pub fn new(keys: Arc<dyn KeyProvider>) -> Result<Self, StoreError> {
        let mut cursor_key = zeroize::Zeroizing::new([0_u8; 32]);
        getrandom::fill(cursor_key.as_mut())
            .map_err(|_| StoreError::Adapter("thread cursor key unavailable".into()))?;
        Ok(Self {
            keys,
            cursor_cipher: XChaCha20Poly1305::new((&*cursor_key).into()),
        })
    }

    fn seal(&self, identity: &str, value: &impl Serialize) -> Result<Value, StoreError> {
        let value =
            serde_json::to_value(value).map_err(|_| invalid("invalid thread catalog record"))?;
        protect_projection_value(
            self.keys.as_ref(),
            THREAD_CATALOG_PROJECTION,
            identity,
            &value,
        )
    }

    fn open<T: DeserializeOwned>(&self, identity: &str, value: Value) -> Result<T, StoreError> {
        let value = open_projection_value(
            self.keys.as_ref(),
            THREAD_CATALOG_PROJECTION,
            identity,
            value,
        )?;
        serde_json::from_value(value).map_err(|_| invalid("invalid thread catalog record"))
    }

    fn project_title(
        &self,
        event: &EventEnvelope,
        payload: &Value,
    ) -> Result<Vec<ProjectionMutation>, StoreError> {
        let session = event
            .stream_id
            .strip_prefix("session-title:")
            .ok_or_else(|| invalid("invalid title stream"))?;
        if event.context.session_id.as_deref() != Some(session) || event.stream_version == 0 {
            return Err(invalid("invalid title identity"));
        }
        let title =
            canonical_session_title(payload).ok_or_else(|| invalid("invalid session title"))?;
        let key = title_key(session);
        let value = self.seal(
            &key,
            &IndexedTitle {
                session_id: session.into(),
                revision: event.stream_version,
                title: title.into(),
            },
        )?;
        Ok(vec![ProjectionMutation::Upsert { key, value }])
    }

    fn project_member(
        event: &EventEnvelope,
        payload: &Value,
    ) -> Result<Vec<ProjectionMutation>, StoreError> {
        let owner = &event.actor.id;
        let session = event
            .context
            .session_id
            .as_deref()
            .ok_or_else(|| invalid("missing membership session"))?;
        let run =
            RunIndexed::deserialize(payload).map_err(|_| invalid("invalid owner membership"))?;
        if event.actor.actor_type != ActorType::Application
            || event.classification != EventClassification::System
            || event.event_version != 1
            || event.stream_version == 0
            || event.stream_id != EventSourcedRunRepository::owner_run_index_stream(owner)
            || event.context.run_id.as_deref() != Some(run.run_id.as_str())
        {
            return Err(invalid("invalid catalog owner membership"));
        }
        let key = format!(
            "{}{:016x}",
            member_prefix(owner, session),
            !event.stream_version
        );
        Ok(vec![ProjectionMutation::Upsert {
            key,
            value: Value::Null,
        }])
    }

    fn projected_run(
        &self,
        store: &dyn ProjectionStore,
        event: &EventEnvelope,
        payload: &Value,
        changes: &mut Vec<ProjectionMutation>,
    ) -> Result<Run, StoreError> {
        let run_id = event
            .context
            .run_id
            .as_deref()
            .ok_or_else(|| invalid("missing catalog run ID"))?;
        let owner = &event.actor.id;
        if event.stream_id != EventSourcedRunRepository::run_stream(run_id) {
            return Err(invalid("invalid catalog run stream"));
        }
        let seed_key = format!("seed:{}", id_key(owner, run_id));
        if event.event_type == RUN_CREATED_EVENT {
            let created = RunCreated::deserialize(payload)
                .map_err(|_| invalid("invalid catalog run creation"))?;
            if event.stream_version != 1
                || created.id != run_id
                || event.context.session_id.as_ref() != Some(&created.session_id)
                || created.execution.application_id != *owner
                || created.execution.request.mode != created.mode
            {
                return Err(invalid("invalid catalog run owner"));
            }
            let mut initial = initial_run_from_created(event, &created);
            initial.skill_ids.clear();
            changes.push(ProjectionMutation::Upsert {
                value: self.seal(&seed_key, &initial)?,
                key: seed_key,
            });
            return Ok(initial);
        }

        let seed = store
            .get(self.name(), &seed_key)?
            .ok_or_else(|| invalid("missing catalog run creation"))?;
        let initial: Run = self.open(&seed_key, seed)?;
        if initial.id != run_id
            || event.context.session_id.as_ref() != Some(&initial.session_id)
            || event.stream_version < 2
            || event.stream_version > MAX_RUN_STREAM_EVENTS as u64
        {
            return Err(invalid("invalid catalog run update identity"));
        }
        let update = StoredUpdate::deserialize(payload)
            .map_err(|_| invalid("invalid catalog run update"))?;
        if update.format_version != STORED_UPDATE_FORMAT_VERSION {
            return Err(invalid("unsupported catalog run update"));
        }
        let mut run = update
            .prior_state
            .restore(&initial, event.stream_version - 1);
        apply_update(
            &mut run,
            event.stream_version,
            &event.occurred_at,
            &update.kind,
        )
        .map_err(|_| invalid("invalid catalog run transition"))?;
        Ok(run)
    }

    fn project_thread(
        &self,
        store: &dyn ProjectionStore,
        event: &EventEnvelope,
        payload: &Value,
    ) -> Result<Vec<ProjectionMutation>, StoreError> {
        let owner = &event.actor.id;
        let session = event
            .context
            .session_id
            .as_deref()
            .ok_or_else(|| invalid("missing catalog thread ID"))?;
        if event.actor.actor_type != ActorType::Application
            || event.classification != EventClassification::Domain
            || event.event_version != 1
            || event.global_sequence == 0
        {
            return Err(invalid("invalid catalog event identity"));
        }
        let key = id_key(owner, session);
        let previous: Option<IndexedThread> = store
            .get(self.name(), &key)?
            .map(|v| self.open(owner, v))
            .transpose()?;
        if previous.as_ref().is_some_and(|row| {
            row.owner != *owner
                || row.summary.session_id != session
                || row.activity >= event.global_sequence
        }) {
            return Err(invalid("thread catalog owner or order mismatch"));
        }
        let mut changes = Vec::new();
        if let Some(row) = &previous {
            changes.push(ProjectionMutation::Delete {
                key: row.recent_key(true),
            });
            if !row.summary.archived {
                changes.push(ProjectionMutation::Delete {
                    key: row.recent_key(false),
                });
            }
        }
        let row = if matches!(
            event.event_type.as_str(),
            THREAD_ARCHIVED_EVENT | THREAD_RESTORED_EVENT
        ) {
            let lifecycle = ThreadLifecycleEvent::deserialize(payload)
                .map_err(|_| invalid("invalid thread lifecycle"))?;
            if event.stream_id != key
                || lifecycle.session_id != session
                || lifecycle.archived != (event.event_type == THREAD_ARCHIVED_EVENT)
            {
                return Err(invalid("invalid catalog thread lifecycle identity"));
            }
            let mut row =
                previous.ok_or_else(|| invalid("missing catalog thread for lifecycle"))?;
            // Archiving controls visibility. Run activity still defines the order.
            row.summary.archived = lifecycle.archived;
            row
        } else {
            let run = self.projected_run(store, event, payload, &mut changes)?;
            let pending_interaction_count = u32::from(run.pending_interaction.is_some());
            let archived = previous.as_ref().is_some_and(|row| row.summary.archived);
            let title = previous.map_or(run.title, |row| row.summary.title);
            IndexedThread {
                owner: owner.clone(),
                activity: event.global_sequence,
                summary: ThreadSummary {
                    session_id: run.session_id,
                    latest_run_id: run.id,
                    title,
                    title_revision: 0,
                    status: run.status,
                    mode: run.mode,
                    role: run.role,
                    created_at: run.created_at,
                    updated_at: run.updated_at,
                    last_sequence: run.last_sequence,
                    pending_interaction_count,
                    etag: run.etag,
                    archived,
                },
            }
        };
        let value = self.seal(owner, &row)?;
        changes.push(ProjectionMutation::Upsert {
            key,
            value: value.clone(),
        });
        if !row.summary.archived {
            changes.push(ProjectionMutation::Upsert {
                key: row.recent_key(false),
                value: value.clone(),
            });
        }
        changes.push(ProjectionMutation::Upsert {
            key: row.recent_key(true),
            value,
        });
        Ok(changes)
    }
}

impl ProjectionHandler for ThreadCatalog {
    fn name(&self) -> &'static str {
        THREAD_CATALOG_PROJECTION
    }

    fn applies_to(&self, event: &EventEnvelope) -> bool {
        match event.event_type.as_str() {
            RUN_CREATED_EVENT | RUN_UPDATE_EVENT => event.stream_id.starts_with("api-run:"),
            RUN_INDEXED_EVENT => event.stream_id.starts_with("api-run-index:"),
            THREAD_ARCHIVED_EVENT | THREAD_RESTORED_EVENT => {
                event.stream_id.starts_with("api-thread:")
            }
            SESSION_TITLE_INDEX_EVENT => event.stream_id.starts_with("session-title:"),
            _ => false,
        }
    }

    fn project(
        &self,
        store: &dyn ProjectionStore,
        event: &EventEnvelope,
        payload: &Value,
    ) -> Result<Vec<ProjectionMutation>, StoreError> {
        match event.event_type.as_str() {
            SESSION_TITLE_INDEX_EVENT => self.project_title(event, payload),
            RUN_INDEXED_EVENT => Self::project_member(event, payload),
            _ => self.project_thread(store, event, payload),
        }
    }
}
