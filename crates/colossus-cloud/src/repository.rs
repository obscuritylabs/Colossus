use crate::storage::{
    CloudStore, CloudTransaction, ConnectionLease, CursorMutation, EntityData, EntityKey,
    EntityKind, EntityMutation, EntityOrder, EntityQuery, ReleasedEvent,
};
use crate::{
    CloudCaller, CloudError, CloudNode, CloudPermission, CloudResult, CloudTask, PendingCommand,
};
use colossus_cloud_protocol::{CloudReply, Command};
use serde::Serialize;
use std::sync::Arc;

mod accounts;
mod branches;
mod delivery;
mod discovery;
pub use discovery::DiscoverySnapshot;
mod enrollment;
mod history;
mod hosted;
mod inventory;
mod message_authors;
mod nodes;
mod projects;
mod renewal;
mod tasks;
mod threads;
mod user_inventory;

/// Project-scoped application services backed by cloud-owned relational storage.
#[derive(Clone)]
pub struct CloudRepository {
    pub(super) store: Arc<dyn CloudStore>,
    lease: Option<ConnectionLease>,
    reconcile_only: bool,
    ingest: Arc<tokio::sync::Semaphore>,
}
pub(super) enum Write {
    Entity(Box<EntityMutation>),
    Event(ReleasedEvent),
    Cursor(CursorMutation),
}
impl CloudRepository {
    /// Bind independent cloud persistence. Runtime journals never enter this boundary.
    pub fn new(store: Arc<dyn CloudStore>) -> CloudResult<Self> {
        Ok(Self {
            store,
            lease: None,
            reconcile_only: false,
            ingest: Arc::new(tokio::sync::Semaphore::new(12)),
        })
    }
    /// Bind every mutation to the exact active connection generation.
    pub fn with_lease(&self, lease: ConnectionLease) -> Self {
        Self {
            lease: Some(lease),
            ..self.clone()
        }
    }
    /// Probe cloud database readiness without releasing project payloads.
    pub async fn check_readiness(&self) -> CloudResult<()> {
        self.store.readiness().await
    }
    /// Retain the cloud persistence authority for host composition and coordination.
    pub fn storage(&self) -> Arc<dyn CloudStore> {
        self.store.clone()
    }
    /// Query released conversation resources beneath the authenticated project and account.
    /// Visibility is enforced by storage before pagination; callers cannot nominate an owner.
    pub async fn query_entities(
        &self,
        caller: &CloudCaller,
        mut query: EntityQuery,
    ) -> CloudResult<Vec<crate::storage::EntityRecord>> {
        caller.require(CloudPermission::Read)?;
        if !matches!(
            query.kind,
            EntityKind::Node
                | EntityKind::Host
                | EntityKind::Workspace
                | EntityKind::Thread
                | EntityKind::Task
                | EntityKind::ThreadMessage
                | EntityKind::Command
                | EntityKind::Run
                | EntityKind::NodeTask
                | EntityKind::SessionMapping
        ) {
            return Err(CloudError::PermissionDenied);
        }
        query.project_id = caller.project_id().into();
        query.visible_to = Some(caller.subject().into());
        query.limit = query.limit.min(100);
        self.store.list(&query).await
    }
    async fn read<T: EntityData>(&self, identity: &str) -> CloudResult<(T, u64)> {
        let record = self.store.read(&key(identity)?).await?;
        Ok((T::from_entity(record.value)?, record.revision))
    }
    fn released_event<T: Serialize>(
        &self,
        _subject: &str,
        identity: String,
        version: u64,
        _operation: &str,
        value: &T,
    ) -> CloudResult<Write> {
        let value = serde_json::to_value(value).map_err(|_| CloudError::InvalidArgument)?;
        if let Some(scope) = identity.strip_prefix("cloud.output:") {
            let (project_id, scope_id) =
                scope.split_once(':').ok_or(CloudError::InvalidArgument)?;
            return Ok(Write::Event(ReleasedEvent {
                project_id: project_id.into(),
                scope_id: scope_id.into(),
                sequence: version + 1,
                value,
            }));
        }
        Err(CloudError::InvalidArgument)
    }
    fn event<T: EntityData>(
        &self,
        subject: &str,
        identity: String,
        version: u64,
        operation: &str,
        value: &T,
    ) -> CloudResult<Write> {
        let mut key = key(&identity)?;
        let value = value.entity_value();
        if key.kind == EntityKind::Invitation {
            let crate::storage::EntityValue::Invitation(invitation) = &value else {
                return Err(CloudError::InvalidArgument);
            };
            key.project_id = invitation.project_id.clone();
        }
        if !value.matches_kind(key.kind) {
            return Err(CloudError::InvalidArgument);
        }
        Ok(Write::Entity(Box::new(EntityMutation {
            key,
            expected_revision: version,
            value,
            actor: subject.into(),
            operation: operation.into(),
        })))
    }
    async fn append<T: EntityData>(
        &self,
        subject: &str,
        identity: String,
        version: u64,
        operation: &str,
        value: &T,
    ) -> CloudResult<()> {
        self.commit(vec![
            self.event(subject, identity, version, operation, value)?,
        ])
        .await?;
        Ok(())
    }
    async fn commit(&self, writes: Vec<Write>) -> Result<(), colossus_ports::StoreError> {
        let mut transaction = CloudTransaction {
            lease: self.lease.clone(),
            ..Default::default()
        };
        for write in writes {
            match write {
                Write::Entity(entity) => transaction.entities.push(*entity),
                Write::Event(event) => transaction.events.push(event),
                Write::Cursor(cursor) => transaction.cursors.push(cursor),
            }
        }
        self.store.commit(transaction).await
    }
}
// Application resource names encode an exact project and optional parent.
// Storage receives their explicit table kind, project, parent and entity identities.
pub(super) fn key(identity: &str) -> CloudResult<EntityKey> {
    let (kind, tail) = identity
        .split_once(':')
        .ok_or(CloudError::InvalidArgument)?;
    let kind = match kind {
        "cloud.node" => EntityKind::Node,
        "cloud.host" => EntityKind::Host,
        "cloud.workspace" => EntityKind::Workspace,
        "cloud.thread" => EntityKind::Thread,
        "cloud.task" => EntityKind::Task,
        "cloud.command" => EntityKind::Command,
        "cloud.run" => EntityKind::Run,
        "cloud.session" => EntityKind::SessionMapping,
        "cloud.invitation" => EntityKind::Invitation,
        "cloud.renewal" => EntityKind::Renewal,
        "cloud.admission" => EntityKind::Admission,
        "cloud.node-task" => EntityKind::NodeTask,
        "cloud.message" => EntityKind::ThreadMessage,
        _ => return Err(CloudError::InvalidArgument),
    };
    if kind == EntityKind::Invitation {
        return Ok(EntityKey {
            kind,
            project_id: String::new(),
            parent_id: None,
            id: tail.into(),
        });
    }
    let (project_id, rest) = tail.split_once(':').ok_or(CloudError::InvalidArgument)?;
    let (parent_id, id) = match kind {
        EntityKind::Command
        | EntityKind::Run
        | EntityKind::SessionMapping
        | EntityKind::NodeTask
        | EntityKind::ThreadMessage => {
            let (parent, id) = rest.split_once(':').ok_or(CloudError::InvalidArgument)?;
            (Some(parent.into()), id)
        }
        _ => (None, rest),
    };
    Ok(EntityKey {
        kind,
        project_id: project_id.into(),
        parent_id,
        id: id.into(),
    })
}
