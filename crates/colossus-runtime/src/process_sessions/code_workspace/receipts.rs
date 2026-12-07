//! Record run workspace identities before the first file or process effect.
use super::*;

#[derive(Clone, serde::Serialize, serde::Deserialize)]
struct ScratchReceipt {
    parent: PathBuf,
    parent_digest: String,
    directory_digest: String,
}

pub(in crate::process_sessions) struct ScratchCatalog {
    journal: Arc<dyn EventJournal>,
    lease: Arc<workspace_lease::WorkspaceOwnershipLease>,
    stream: String,
    state: StdMutex<(u64, BTreeMap<Uuid, ScratchReceipt>)>,
}

impl ScratchCatalog {
    pub(in crate::process_sessions) fn open(
        journal: Arc<dyn EventJournal>,
        lease: Arc<workspace_lease::WorkspaceOwnershipLease>,
    ) -> Result<Arc<Self>, StoreError> {
        let project = lease.identity();
        project.revalidate()?;
        let stream = format!("code-workspaces:{}", lease.object_digest());
        let (version, entries) =
            if let Some(event) = journal.read_stream_backwards(&stream, None, 1)?.pop() {
                let entries: BTreeMap<Uuid, ScratchReceipt> =
                    serde_json::from_value(journal.decrypt_payload(&event)?)
                        .map_err(|error| StoreError::Verification(error.to_string()))?;
                (event.stream_version, entries)
            } else {
                (0, BTreeMap::new())
            };
        let catalog = Arc::new(Self {
            journal,
            lease,
            stream,
            state: StdMutex::new((version, entries.clone())),
        });
        for (id, receipt) in entries {
            if catalog.reclaim(id, &receipt).is_err() {
                tracing::warn!("retaining unverifiable Code Mode scratch receipt");
            }
        }
        Ok(catalog)
    }

    pub(super) fn project(&self) -> workspace_lease::WorkspaceIdentity {
        self.lease.identity()
    }

    fn reclaim(self: &Arc<Self>, id: Uuid, receipt: &ScratchReceipt) -> Result<(), ToolError> {
        let project = self.project();
        project.revalidate().map_err(process_failure)?;
        let parent =
            colossus_home::detect_workspace_identity(&receipt.parent).map_err(process_failure)?;
        if parent.sha256() != receipt.parent_digest
            || parent.canonical_path() != receipt.parent
            || receipt.parent.starts_with(project.canonical_path())
        {
            return Err(process_failure("scratch parent changed"));
        }
        let path = receipt.parent.join(format!(".colossus-code-{id}"));
        match fs::symlink_metadata(&path) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                parent.revalidate().map_err(process_failure)?;
                return self.retire(id).map_err(process_failure);
            }
            Err(error) => return Err(process_failure(error)),
            Ok(metadata) if !metadata.is_dir() || metadata.is_symlink() => {
                return Err(process_failure("scratch object changed"));
            }
            Ok(_) => {}
        }
        let root = ConfinedRoot::bind(&path).map_err(process_failure)?;
        let identity = root.workspace_identity().map_err(process_failure)?;
        if identity.sha256() != receipt.directory_digest {
            return Err(process_failure("scratch identity changed"));
        }
        root.revalidate().map_err(process_failure)?;
        drop(RunDirectory {
            root,
            project,
            serial: TokioMutex::new(()),
            receipt: Some((Arc::clone(self), id)),
        });
        Ok(())
    }

    pub(super) fn register(&self, id: Uuid, root: &ConfinedRoot) -> Result<(), ToolError> {
        let path = root
            .path()
            .parent()
            .ok_or_else(|| process_failure("missing scratch parent"))?;
        let parent = colossus_home::detect_workspace_identity(path).map_err(process_failure)?;
        let identity = root.workspace_identity().map_err(process_failure)?;
        parent.revalidate().map_err(process_failure)?;
        self.record(
            id,
            Some(ScratchReceipt {
                parent: parent.canonical_path().to_owned(),
                parent_digest: parent.sha256().to_owned(),
                directory_digest: identity.sha256().to_owned(),
            }),
        )
        .map_err(process_failure)
    }

    pub(super) fn retire(&self, id: Uuid) -> Result<(), StoreError> {
        self.record(id, None)
    }

    fn record(&self, id: Uuid, receipt: Option<ScratchReceipt>) -> Result<(), StoreError> {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut next = state.1.clone();
        if let Some(receipt) = receipt {
            if next.len() >= RETAINED_SESSIONS {
                return Err(StoreError::Adapter(
                    "Code Mode scratch receipt capacity exhausted".into(),
                ));
            }
            next.insert(id, receipt);
        } else {
            next.remove(&id);
        }
        self.journal.append(NewEvent {
            event_version: 1,
            stream_id: self.stream.clone(),
            expected_stream_version: state.0,
            classification: EventClassification::System,
            event_type: "code_workspace.catalog".into(),
            actor: system_actor("code-workspaces"),
            context: ExecutionContext::default(),
            payload: serde_json::to_value(&next)
                .map_err(|error| StoreError::Adapter(error.to_string()))?,
        })?;
        state.0 += 1;
        state.1 = next;
        Ok(())
    }
}
