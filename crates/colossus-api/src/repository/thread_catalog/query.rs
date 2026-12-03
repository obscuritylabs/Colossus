use super::*;
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use chacha20poly1305::{
    XNonce,
    aead::{Aead as _, Payload},
};

impl ThreadCatalog {
    /// Return pointers into the authenticated owner index for one selected session.
    /// The run repository verifies each pointer before disclosing any run.
    pub fn member_versions(
        &self,
        store: &dyn ProjectionStore,
        owner: &str,
        session: &str,
        before: Option<u64>,
        limit: usize,
    ) -> Result<Vec<u64>, StoreError> {
        let prefix = member_prefix(owner, session);
        let after = before.map(|version| format!("{prefix}{:016x}", !version));
        store
            .list_after(self.name(), &prefix, after.as_deref(), limit)?
            .into_iter()
            .map(|(key, _)| {
                key.strip_prefix(&prefix)
                    .filter(|rank| rank.len() == 16)
                    .and_then(|rank| u64::from_str_radix(rank, 16).ok())
                    .map(|rank| !rank)
                    .filter(|version| *version > 0)
                    .ok_or_else(|| invalid("invalid thread membership coordinate"))
            })
            .collect()
    }

    fn cursor(&self, prefix: &str, activity: u64) -> Result<String, StoreError> {
        let mut nonce = [0_u8; 24];
        getrandom::fill(&mut nonce)
            .map_err(|_| StoreError::Adapter("thread cursor nonce unavailable".into()))?;
        let sealed = self
            .cursor_cipher
            .encrypt(
                XNonce::from_slice(&nonce),
                Payload {
                    msg: &activity.to_be_bytes(),
                    aad: prefix.as_bytes(),
                },
            )
            .map_err(|_| invalid("cannot protect thread cursor"))?;
        let mut value = nonce.to_vec();
        value.extend(sealed);
        Ok(format!("t1.{}", URL_SAFE_NO_PAD.encode(value)))
    }

    fn decode_cursor(&self, value: &str, prefix: &str) -> Option<u64> {
        let bytes = URL_SAFE_NO_PAD.decode(value.strip_prefix("t1.")?).ok()?;
        if bytes.len() != 48 {
            return None;
        }
        let (nonce, sealed) = bytes.split_at(24);
        let value = self
            .cursor_cipher
            .decrypt(
                XNonce::from_slice(nonce),
                Payload {
                    msg: sealed,
                    aad: prefix.as_bytes(),
                },
            )
            .ok()?;
        let activity = u64::from_be_bytes(value.try_into().ok()?);
        (activity != 0).then_some(activity)
    }

    /// Return distinct owner-bound rows from one ordered range plus a batch of title overrides.
    /// The host checks the projection's watermark before calling this reader.
    pub fn read_page(
        &self,
        store: &dyn ProjectionStore,
        caller: &CallerContext,
        request: &ListThreadsRequest,
    ) -> ApiResult<ListThreadsResponse> {
        caller.require_scope(scopes::RUNS_READ)?;
        request
            .validate()
            .map_err(|error| error.with_correlation_id(caller.request_id().clone()))?;
        let owner = caller.principal().application_id();
        let prefix = recent_prefix(owner, request.include_archived);
        let after = request
            .page_token
            .as_deref()
            .map(|token| {
                self.decode_cursor(token, &prefix)
                    .map(|seq| format!("{prefix}{:016x}", !seq))
                    .ok_or_else(|| {
                        ApiError::invalid(
                            ApiErrorReason::InvalidArgument,
                            "page_token",
                            "invalid thread listing cursor",
                        )
                        .with_correlation_id(caller.request_id().clone())
                    })
            })
            .transpose()?;
        self.read_rows(store, owner, request, &prefix, after.as_deref())
            .map_err(|error| ApiError::from_store(&error, caller.request_id()))
    }

    fn read_rows(
        &self,
        store: &dyn ProjectionStore,
        owner: &str,
        request: &ListThreadsRequest,
        prefix: &str,
        after: Option<&str>,
    ) -> Result<ListThreadsResponse, StoreError> {
        let limit = request.bounded_page_size();
        let rows = store.list_after(self.name(), prefix, after, limit + 1)?;
        let has_more = rows.len() > limit;
        let mut threads = Vec::with_capacity(rows.len().min(limit));
        let mut last_activity = None;
        for (key, value) in rows.into_iter().take(limit) {
            let row: IndexedThread = self.open(owner, value)?;
            if row.owner != owner
                || row.activity == 0
                || row.recent_key(request.include_archived) != key
                || (!request.include_archived && row.summary.archived)
                || last_activity.is_some_and(|last| last <= row.activity)
            {
                return Err(invalid("invalid ordered thread catalog record"));
            }
            last_activity = Some(row.activity);
            threads.push(row.summary);
        }
        if !threads.is_empty() {
            let keys: Vec<_> = threads
                .iter()
                .map(|thread| title_key(&thread.session_id))
                .collect();
            let mut titles = store.get_many(self.name(), &keys)?;
            for (thread, key) in threads.iter_mut().zip(keys) {
                if let Some(value) = titles.remove(&key) {
                    let title: IndexedTitle = self.open(&key, value)?;
                    if title.session_id != thread.session_id || title.revision == 0 {
                        return Err(invalid("invalid thread catalog title identity"));
                    }
                    thread.title = title.title;
                    thread.title_revision = title.revision;
                }
            }
        }
        let next_page_token = last_activity
            .filter(|_| has_more)
            .map(|seq| self.cursor(prefix, seq))
            .transpose()?;
        Ok(ListThreadsResponse {
            threads,
            next_page_token,
        })
    }
}
