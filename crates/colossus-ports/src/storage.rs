use super::*;
use colossus_contracts::ProjectionMutation;

/// Trusted distributed ownership boundary for one effect-capable runtime.
///
/// Implementations must validate the exact immutable runtime namespace, owner,
/// monotonic fencing generation and expiry against their shared authority. A
/// cached local heartbeat alone is not sufficient. Failure is fail-closed.
pub trait RuntimeExecutionFence: Send + Sync {
    /// Verify ownership immediately before admission, recovery or external effects.
    fn verify(&self) -> Result<(), StoreError>;
}

/// Durable payload-protection mode selected for a canonical journal.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum JournalPayloadProtection {
    /// Authenticated encryption with external key material and signed anchors.
    #[default]
    Encrypted,
    /// Hash-chained canonical JSON without encryption or signed anchors.
    Plaintext,
}

impl JournalPayloadProtection {
    /// Stable value persisted beside journal head metadata.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Encrypted => "encrypted",
            Self::Plaintext => "plaintext",
        }
    }
}

/// Selects journal payload protection and supplies keys when encryption is active.
pub trait KeyProvider: Send + Sync {
    /// Payload-protection mode requested by this provider.
    fn payload_protection(&self) -> JournalPayloadProtection {
        JournalPayloadProtection::Encrypted
    }

    /// Active key identifier and exactly 32 bytes of key material.
    fn active_key(&self) -> Result<(String, [u8; 32]), StoreError>;

    /// Resolve historical key material by identifier.
    fn key_by_id(&self, key_id: &str) -> Result<[u8; 32], StoreError>;

    /// Persist an independently protected, versioned journal anchor.
    fn store_anchor(&self, anchor: &SecureAnchor) -> Result<(), StoreError>;

    /// Load the last independently protected, versioned journal anchor.
    fn load_anchor(&self) -> Result<Option<SecureAnchor>, StoreError>;
}

/// Signs and verifies immutable chain checkpoints.
pub trait CheckpointSigner: Send + Sync {
    /// Stable public key identifier.
    fn key_id(&self) -> &str;

    /// Sign the canonical checkpoint message.
    fn sign(&self, message: &[u8]) -> Result<Vec<u8>, StoreError>;

    /// Verify a checkpoint signature.
    fn verify(&self, message: &[u8], signature: &[u8]) -> Result<(), StoreError>;
}

/// Pure event-to-projection reducer.
pub trait ProjectionHandler: Send + Sync {
    /// Stable name containing a schema version.
    fn name(&self) -> &'static str;

    /// Return whether this event can change the projection.
    fn applies_to(&self, _event: &EventEnvelope) -> bool {
        true
    }

    /// Return whether projection logic needs the decrypted event payload.
    fn requires_payload(&self) -> bool {
        true
    }

    /// Return whether this particular event needs a decrypted payload.
    fn requires_event_payload(&self, _event: &EventEnvelope) -> bool {
        self.requires_payload()
    }

    /// Produce mutations using a read-only view that includes earlier events in the batch.
    fn project(
        &self,
        store: &dyn ProjectionStore,
        event: &EventEnvelope,
        payload: &Value,
    ) -> Result<Vec<ProjectionMutation>, StoreError>;
}

/// Disposable projection state.
pub trait ProjectionStore: Send + Sync {
    /// Last globally applied sequence for a named projection.
    fn position(&self, projection: &str) -> Result<u64, StoreError>;

    /// Load one projection-local record.
    fn get(&self, projection: &str, key: &str) -> Result<Option<Value>, StoreError>;

    /// Fetch named records from one partition. Missing keys are omitted.
    fn get_many(
        &self,
        projection: &str,
        keys: &[String],
    ) -> Result<std::collections::BTreeMap<String, Value>, StoreError> {
        let mut records = std::collections::BTreeMap::new();
        for key in keys {
            if let Some(value) = self.get(projection, key)? {
                records.insert(key.clone(), value);
            }
        }
        Ok(records)
    }

    /// List bounded projection-local records in key order.
    fn list(
        &self,
        projection: &str,
        key_prefix: &str,
        limit: usize,
    ) -> Result<Vec<(String, Value)>, StoreError>;

    /// List bounded projection-local records in key order after an exclusive key cursor.
    fn list_after(
        &self,
        projection: &str,
        key_prefix: &str,
        after_key: Option<&str>,
        limit: usize,
    ) -> Result<Vec<(String, Value)>, StoreError>;

    /// Atomically apply mutations and advance an optimistic projection position.
    fn apply(&self, batch: ProjectionBatch) -> Result<(), StoreError>;

    /// Apply independent projection batches, using one transaction when supported.
    fn apply_all(&self, batches: &[ProjectionBatch]) -> Result<(), StoreError> {
        for batch in batches {
            self.apply(batch.clone())?;
        }
        Ok(())
    }

    /// Delete a projection so it can be rebuilt.
    fn reset(&self, projection: &str) -> Result<(), StoreError>;
}

/// Durable multi-consumer queue over journal projection work.
///
/// Each consumer owns an independent optimistic checkpoint. Acknowledgment is
/// intentionally separate from reading so an external adapter failure leaves
/// the work visible after a retry or restart.
pub trait ExternalWorkQueue: Send + Sync {
    /// Last durably acknowledged global sequence for one consumer.
    fn position(&self, consumer: &str) -> Result<u64, StoreError>;

    /// Read bounded pending work after the consumer's durable position.
    fn pending(&self, consumer: &str, limit: usize) -> Result<Vec<ProjectionWorkItem>, StoreError>;

    /// Acknowledge exactly the next item using optimistic concurrency.
    fn acknowledge(
        &self,
        consumer: &str,
        expected_position: u64,
        item: &ProjectionWorkItem,
    ) -> Result<u64, StoreError> {
        self.acknowledge_batch(consumer, expected_position, std::slice::from_ref(item))
    }

    /// Atomically acknowledge one non-empty contiguous batch.
    fn acknowledge_batch(
        &self,
        consumer: &str,
        expected_position: u64,
        items: &[ProjectionWorkItem],
    ) -> Result<u64, StoreError>;

    /// Reset one consumer checkpoint so all journal work is replayed.
    fn reset(&self, consumer: &str) -> Result<(), StoreError>;

    /// Load durable retry state when the failure still applies to pending work.
    fn retry_state(&self, consumer: &str) -> Result<Option<ExternalWorkRetryState>, StoreError>;

    /// Persist one failed attempt and compute bounded exponential backoff.
    fn record_failure(
        &self,
        consumer: &str,
        item: Option<&ProjectionWorkItem>,
        failed_at: &str,
        retryable: bool,
        error_code: &str,
        error: &str,
    ) -> Result<ExternalWorkRetryState, StoreError>;

    /// Clear retry state after successful adapter progress or operator reset.
    fn clear_failure(&self, consumer: &str) -> Result<(), StoreError>;
}
