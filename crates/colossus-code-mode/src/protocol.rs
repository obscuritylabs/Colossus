use colossus_ports::{CODE_VISUAL_INPUT, CodeModeBroker, CodeModeOperation, RunControl, ToolError};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::Value;
use std::{future::Future, io, time::Duration};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

pub(super) const SOURCE_LIMIT: usize = 65_536;
pub(super) const OUTPUT_LIMIT: usize = 65_536;
pub(super) const FRAME_LIMIT: usize = 1024 * 1024;
const OPERATIONS: u32 = 64;
const COMPUTE_TIME: Duration = Duration::from_secs(30);

#[derive(Default)]
pub(super) struct RequestLimit {
    visual_input: bool,
}

impl RequestLimit {
    pub(super) fn admit(&mut self, id: u32, operation: &CodeModeOperation) -> bool {
        if id == 1
            && matches!(operation, CodeModeOperation::Describe { name } if name == CODE_VISUAL_INPUT)
        {
            self.visual_input = true;
        }
        id <= OPERATIONS + u32::from(self.visual_input)
    }
}

pub(super) const COMPUTE_BUDGET_VERSION: u32 = 2;
/// The worker announces its framing version only after its containment is active.
pub const WORKER_PROTOCOL_VERSION: u32 = COMPUTE_BUDGET_VERSION;

/// Versions for which the host can interpret every terminal outcome before
/// sending source or admitting a child operation.
#[must_use]
pub const fn supports_worker_protocol(version: u32) -> bool {
    matches!(version, 1 | WORKER_PROTOCOL_VERSION)
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum FromWorker {
    Ready {
        version: u32,
    },
    Request {
        id: u32,
        operation: CodeModeOperation,
    },
    Done {
        output: String,
    },
    Failed {
        message: String,
    },
    ComputeBudgetExceeded {},
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum ToWorker {
    Start { source: String },
    Reply { id: u32, result: Value },
}

pub(super) fn encode<T: Serialize>(value: &T) -> io::Result<Vec<u8>> {
    let payload = serde_json::to_vec(value)?;
    if payload.len() > FRAME_LIMIT {
        return Err(io::Error::other("code-mode frame exceeds its limit"));
    }
    Ok(payload)
}

pub(super) fn read_sync<T: DeserializeOwned>(mut input: impl io::Read) -> io::Result<T> {
    let mut size = [0; 4];
    input.read_exact(&mut size)?;
    let size = frame_size(u32::from_be_bytes(size))?;
    let mut buffer = vec![0; size];
    input.read_exact(&mut buffer)?;
    Ok(serde_json::from_slice(&buffer)?)
}

pub(super) fn write_sync<T: Serialize>(mut output: impl io::Write, value: &T) -> io::Result<()> {
    let payload = encode(value)?;
    output.write_all(&(payload.len() as u32).to_be_bytes())?;
    output.write_all(&payload)?;
    output.flush()
}

fn frame_size(size: u32) -> io::Result<usize> {
    if size == 0 || size as usize > FRAME_LIMIT {
        return Err(io::Error::other("invalid code-mode frame length"));
    }
    Ok(size as usize)
}

async fn receive(reader: &mut (impl AsyncRead + Unpin)) -> io::Result<FromWorker> {
    let size = frame_size(reader.read_u32().await?)?;
    let mut bytes = vec![0; size];
    reader.read_exact(&mut bytes).await?;
    Ok(serde_json::from_slice(&bytes)?)
}

async fn send(writer: &mut (impl AsyncWrite + Unpin), value: &ToWorker) -> io::Result<()> {
    let bytes = encode(value)?;
    writer.write_u32(bytes.len() as u32).await?;
    writer.write_all(&bytes).await?;
    writer.flush().await
}

async fn guarded<T>(
    control: &RunControl,
    remaining: &mut Duration,
    future: impl Future<Output = io::Result<T>>,
) -> Result<T, ToolError> {
    let started = tokio::time::Instant::now();
    let deadline = started + *remaining;
    tokio::pin!(future);
    loop {
        if control.is_cancelled() {
            return Err(ToolError::Failed("code cell cancelled".into()));
        }
        tokio::select! {
            biased;
            () = tokio::time::sleep_until(deadline) => return Err(ToolError::Failed("code worker timed out".into())),
            result = &mut future => {
                *remaining = remaining.saturating_sub(started.elapsed());
                return result.map_err(|_| ToolError::Failed("code worker transport failed".into()));
            }
            () = tokio::time::sleep(Duration::from_millis(50)) => {}
        }
    }
}

/// Run a cell over an authenticated single-use stream to a restricted worker. The
/// owner must terminate its worker when this returns or the future is dropped.
/// Once the broker starts an effect, it owns settlement even during cancellation.
pub async fn evaluate_stream<R: AsyncRead + Unpin + Send, W: AsyncWrite + Unpin + Send>(
    mut input: R,
    mut output: W,
    source: &str,
    broker: &mut dyn CodeModeBroker,
    control: &RunControl,
) -> Result<String, ToolError> {
    if source.len() > SOURCE_LIMIT {
        return Err(ToolError::Failed("code-mode source limit exceeded".into()));
    }
    let mut remaining = COMPUTE_TIME;
    let version = match guarded(control, &mut remaining, receive(&mut input)).await? {
        FromWorker::Ready { version } if supports_worker_protocol(version) => version,
        _ => return Err(ToolError::Failed("unsupported code-mode protocol".into())),
    };
    guarded(
        control,
        &mut remaining,
        send(
            &mut output,
            &ToWorker::Start {
                source: source.to_owned(),
            },
        ),
    )
    .await?;
    let mut expected = 1;
    let mut dispatched = false;
    let mut requests = RequestLimit::default();
    loop {
        match guarded(control, &mut remaining, receive(&mut input))
            .await
            .map_err(|e| unsettled(dispatched, e))?
        {
            FromWorker::Done { output } if output.len() <= OUTPUT_LIMIT => return Ok(output),
            FromWorker::ComputeBudgetExceeded {} if version >= COMPUTE_BUDGET_VERSION => {
                return Err(ToolError::CodeComputeBudgetExceeded);
            }
            FromWorker::Failed { message } if message.len() <= OUTPUT_LIMIT => {
                return Err(ToolError::Failed(message));
            }
            FromWorker::Request { id, operation }
                if id == expected && requests.admit(id, &operation) =>
            {
                if control.is_cancelled() {
                    return Err(unsettled(
                        dispatched,
                        ToolError::Failed("code cell cancelled".into()),
                    ));
                }
                expected += 1;
                dispatched |= matches!(operation, CodeModeOperation::Call { .. });
                let result = match broker.request(operation).await {
                    Ok(value) => serde_json::json!({ "ok": true, "value": value }),
                    Err(error @ (ToolError::Denied(_) | ToolError::OutcomeUnknown(_))) => {
                        return Err(error);
                    }
                    Err(error) => serde_json::json!({ "ok": false, "message": error.to_string() }),
                };
                guarded(
                    control,
                    &mut remaining,
                    send(&mut output, &ToWorker::Reply { id, result }),
                )
                .await
                .map_err(|e| unsettled(dispatched, e))?;
            }
            _ => {
                return Err(unsettled(
                    dispatched,
                    ToolError::Failed("invalid sequence or budget in code-mode response".into()),
                ));
            }
        }
    }
}

fn unsettled(dispatched: bool, transport: ToolError) -> ToolError {
    if dispatched {
        ToolError::OutcomeUnknown(
            "code worker disconnected after a nested tool was dispatched".into(),
        )
    } else {
        transport
    }
}
