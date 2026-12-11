//! An outstanding task holds only the evaluator and a serial broker channel.
//! All effects run in the owning turn, retaining task-local placement and policy.

use super::*;
use colossus_ports::{CodeModeEvaluator, CodeModeExecution};
use colossus_tools::{CodeCellRequest, WorkspaceCellRequest};
use std::time::Duration;
use tokio::{
    sync::{mpsc, oneshot},
    task::JoinHandle,
};

type Reply = oneshot::Sender<Result<Value, ToolError>>;
type Message = (CodeModeOperation, Reply);

struct WorkerBroker(mpsc::Sender<Message>);

#[async_trait]
impl CodeModeBroker for WorkerBroker {
    async fn request(&mut self, request: CodeModeOperation) -> Result<Value, ToolError> {
        let (reply, received) = oneshot::channel();
        self.0.send((request, reply)).await.map_err(|_| closed())?;
        received.await.map_err(|_| closed())?
    }
}

fn closed() -> ToolError {
    ToolError::Denied("code cell owner ended".into())
}

enum CellInput<'a> {
    JavaScript(&'a str),
    Workspace(WorkspaceCellRequest),
}

enum CellExecution {
    JavaScript {
        worker: JoinHandle<Result<String, ToolError>>,
        requests: mpsc::Receiver<Message>,
    },
    Command(Value),
}

struct ActiveCell {
    id: String,
    outer_call_id: String,
    eligible: Vec<ModelToolDefinition>,
    progress: CellProgress,
    execution: CellExecution,
    journal: Arc<dyn EventJournal>,
    context: ExecutionContext,
    version: u64,
    closed: bool,
}

impl Drop for ActiveCell {
    fn drop(&mut self) {
        // Only isolated computation or a request awaiting host acknowledgement can
        // be in this task. Effect futures never travel through the channel.
        if let CellExecution::JavaScript { worker, .. } = &self.execution {
            worker.abort();
        }
        if self.version != 0 && !self.closed {
            // The original admission remains durable even if the store becomes
            // unavailable during host teardown. Never claim a guest effect was cancelled.
            let _ = self.record("owner_ended", true);
        }
    }
}

impl ActiveCell {
    fn release_identity<'a>(
        &'a self,
        delivery_call_id: &'a str,
    ) -> colossus_ports::CodeModeReleaseIdentity<'a> {
        colossus_ports::CodeModeReleaseIdentity {
            cell_id: &self.id,
            outer_call_id: &self.outer_call_id,
            delivery_call_id,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn start(
        evaluator: Arc<dyn CodeModeEvaluator>,
        input: CellInput<'_>,
        outer: &ToolCall,
        context: &ExecutionContext,
        eligible: &[ModelToolDefinition],
        interface: ToolInterface,
        state: &CodeCellState,
        control: RunControl,
        journal: Arc<dyn EventJournal>,
    ) -> Result<Self, ToolError> {
        let id = Uuid::now_v7().to_string();
        let run_id = context.run_id.clone().ok_or_else(closed)?;
        let spawn_evaluator = |source: &str| {
            let (send, requests) = mpsc::channel(1);
            let execution = CodeModeExecution {
                run_id,
                cell_id: id.clone(),
            };
            let source = source.to_owned();
            let worker = tokio::spawn(async move {
                evaluator
                    .evaluate(&execution, &source, &mut WorkerBroker(send), &control)
                    .await
            });
            CellExecution::JavaScript { worker, requests }
        };
        let mut visual_source = None;
        let (execution, workspace) = match input {
            CellInput::JavaScript(source)
                if interface != ToolInterface::WorkspaceOnly && visual::available(eligible) =>
            {
                visual_source = Some(source.to_owned());
                (spawn_evaluator(visual::DRIVER), None)
            }
            CellInput::JavaScript(source) => (spawn_evaluator(source), None),
            CellInput::Workspace(request) if request.input.is_object() => (
                CellExecution::Command(request.input),
                Some(workspace::WorkspaceState::for_command(request.target)),
            ),
            CellInput::Workspace(request) => {
                (spawn_evaluator(workspace::DRIVER), Some(request.into()))
            }
        };
        let mut cell = Self {
            id,
            outer_call_id: outer.call_id.clone(),
            eligible: eligible.to_vec(),
            execution,
            progress: CellProgress {
                state: state.clone(),
                visual_source,
                workspace,
                ..Default::default()
            },
            journal,
            context: context.clone(),
            version: 0,
            closed: false,
        };
        cell.record("started", false)?;
        Ok(cell)
    }

    fn record(&mut self, status: &str, terminal: bool) -> Result<(), ToolError> {
        self.journal
            .append(NewEvent {
                event_version: 1,
                stream_id: format!("codecell:{}", self.id),
                expected_stream_version: self.version,
                classification: EventClassification::Domain,
                event_type: "code.cell.lifecycle.v1".into(),
                actor: system_actor(),
                context: self.context.clone(),
                payload: json!({
                    "cell_id": self.id,
                    "outer_call_id": self.outer_call_id,
                    "status": status,
                    "child_calls": self.progress.ordinal
                }),
            })
            .map_err(|_| {
                ToolError::OutcomeUnknown(
                    "code cell lifecycle could not be durably recorded".into(),
                )
            })?;
        self.version += 1;
        self.closed = terminal;
        Ok(())
    }

    async fn pump(
        &mut self,
        service: &AgentService,
        context: &ExecutionContext,
        eligible: &[ModelToolDefinition],
        control: &RunControl,
        run: CodeCellRun<'_, '_>,
        wait: Option<u64>,
    ) -> Result<Option<String>, ToolError> {
        let eligible: Vec<_> = self
            .eligible
            .iter()
            .filter(|tool| eligible.contains(tool))
            .cloned()
            .collect();
        let mut bound = context.clone();
        bound.offered_tools = eligible.iter().map(|tool| tool.name.clone()).collect();
        let mut broker = CellBroker {
            service,
            cell_id: &self.id,
            outer_id: &self.outer_call_id,
            context: &bound,
            eligible: &eligible,
            control,
            run,
            progress: &mut self.progress,
        };
        let (worker, requests) = match &mut self.execution {
            CellExecution::Command(arguments) => {
                // Structured commands contain no guest source. Run on the owning turn
                // through the same broker, then settle and release as an ordinary cell.
                let result = broker
                    .request(workspace::command(std::mem::take(arguments)))
                    .await;
                if let Some(terminal) = broker.progress.terminal.take() {
                    return Err(terminal);
                }
                return result
                    .map(|output| Some(output.to_string()))
                    .map_err(|_| ToolError::Failed("code cell execution failed".into()));
            }
            CellExecution::JavaScript { worker, requests } => (worker, requests),
        };
        let deadline = async {
            if let Some(ms) = wait {
                tokio::time::sleep(Duration::from_millis(ms)).await;
            } else {
                std::future::pending::<()>().await;
            }
        };
        tokio::pin!(deadline);
        loop {
            if control.is_cancelled() {
                return Err(closed());
            }
            tokio::select! {
                biased;
                result = &mut *worker => {
                    return match result {
                        Ok(evaluated) => evaluated.map(Some),
                        Err(_) if broker.progress.ordinal != 0 => Err(ToolError::OutcomeUnknown(
                            "code evaluator stopped after child dispatch".into()
                        )),
                        Err(_) => Err(ToolError::Failed("isolated code evaluator stopped".into())),
                    };
                }
                () = control.interrupted() => return Err(closed()),
                () = &mut deadline => return Ok(None),
                request = requests.recv(), if !requests.is_closed() || !requests.is_empty() => {
                    if let Some((request, response)) = request {
                        if response.is_closed() {
                            continue;
                        }
                        // Complete an admitted effect even if the poll deadline expires or
                        // the worker goes away. Neither condition implies a rolled-back effect.
                        let result = broker.request(request).await;
                        let _ = response.send(result);
                        if let Some(terminal) = broker.progress.terminal.take() {
                            return Err(terminal);
                        }
                    }
                }
            }
        }
    }
}

/// One background cell at a time per run prevents scratch write races and stale handles.
#[derive(Default)]
pub(crate) struct CodeCells {
    state: CodeCellState,
    active: Option<ActiveCell>,
}

impl CodeCells {
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn dispatch(
        &mut self,
        service: &AgentService,
        outer: &ToolCall,
        context: &ExecutionContext,
        eligible: &[ModelToolDefinition],
        control: &RunControl,
        run: CodeCellRun<'_, '_>,
    ) -> Result<ToolResult, ToolError> {
        let op = colossus_tools::code_cell_request(outer)?;
        let evaluator = service
            .code_evaluator
            .as_ref()
            .ok_or_else(|| ToolError::Denied("isolated evaluator unavailable".into()))?;
        let (new_cell, wait) = match op {
            CodeCellRequest::Start(source) => (Some((CellInput::JavaScript(source), true)), None),
            CodeCellRequest::Execute(source) => {
                (Some((CellInput::JavaScript(source), false)), None)
            }
            CodeCellRequest::Workspace(request) => {
                if run
                    .workspace
                    .is_none_or(|offered| offered.target != request.target)
                    || !workspace::available(eligible)
                {
                    return Err(ToolError::Denied(
                        "workspace requires eligible shell.run".into(),
                    ));
                }
                (Some((CellInput::Workspace(request), false)), None)
            }
            CodeCellRequest::Wait(id, ms) => {
                self.check_owner(id)?;
                (None, Some(ms))
            }
            CodeCellRequest::Cancel(id) => {
                self.check_owner(id)?;
                self.active
                    .take()
                    .expect("validated cell")
                    .record("cancelled", true)?;
                return Ok(status(outer, id, "cancelled"));
            }
        };
        if let Some((input, background)) = new_cell {
            if let Some(cell) = &self.active {
                // Repeat only the opaque identifier already disclosed to this owner.
                let wait = json!({"op":"wait", "cell_id":cell.id});
                return Err(invalid(&format!(
                    "A cell is running. To cancel it, change op to cancel. To wait, send {wait}"
                )));
            }
            service.verify_code_placement().await?;
            if control.is_cancelled() {
                return Err(closed());
            }
            let cell = ActiveCell::start(
                evaluator.clone(),
                input,
                outer,
                context,
                eligible,
                run.interface,
                &self.state,
                control.clone(),
                service.journal.clone(),
            )?;
            let started = status(outer, &cell.id, "running");
            self.active = Some(cell);
            if background {
                return Ok(started);
            }
        }
        let mut cell = self.active.take().expect("active cell");
        let interface = run.interface;
        let result = cell
            .pump(service, context, eligible, control, run, wait)
            .await;
        let evaluated = match result {
            Err(error @ (ToolError::Failed(_) | ToolError::CodeComputeBudgetExceeded)) => {
                cell.record("failed", true)?;
                let (category, diagnostic) = cell.progress.failure_diagnostic(&error, interface);
                service
                    .release_code_output(
                        &diagnostic,
                        context,
                        cell.release_identity(&outer.call_id),
                    )
                    .await
                    .map_err(safe_cell_error)?;
                service.verify_code_placement().await?;
                if control.is_cancelled() {
                    return Err(closed());
                }
                return Ok(tool_error_result(outer, category, &diagnostic));
            }
            Err(error) => {
                cell.record(tool_error_code(&error), true)?;
                return Err(safe_cell_error(error));
            }
            Ok(value) => value,
        };
        let Some(output) = evaluated else {
            let pending = status(outer, &cell.id, "running");
            self.active = Some(cell);
            return Ok(pending);
        };
        if control.is_cancelled() {
            cell.record("cancelled", true)?;
            return Err(closed());
        }
        if output.len() > 65_536 {
            cell.record("failed", true)?;
            return Err(ToolError::Failed("code cell output limit exceeded".into()));
        }
        if let Err(error) = service
            .release_code_output(&output, context, cell.release_identity(&outer.call_id))
            .await
        {
            cell.record(tool_error_code(&error), true)?;
            return Err(safe_cell_error(error));
        }
        if let Err(error) = service.verify_code_placement().await {
            cell.record("placement_lost", true)?;
            return Err(error);
        }
        if control.is_cancelled() {
            cell.record("cancelled", true)?;
            return Err(closed());
        }
        let (output, images) = match cell
            .progress
            .select_output(output, context.image_input_budget.as_ref())
        {
            Ok(selection) => selection,
            Err(error) => {
                cell.record("failed", true)?;
                return Err(error);
            }
        };
        cell.record("completed", true)?;
        self.state = std::mem::take(&mut cell.progress.state);
        let output = if wait.is_some() {
            json!({"status":"completed", "cell_id":cell.id, "output":output}).to_string()
        } else {
            output
        };
        Ok(ToolResult {
            call_id: outer.call_id.clone(),
            name: CODE_EXEC.into(),
            output,
            exit_code: 0,
            images,
        })
    }

    fn check_owner(&self, id: &str) -> Result<(), ToolError> {
        if self.active.as_ref().is_some_and(|cell| cell.id == id) {
            return Ok(());
        }
        Err(invalid(
            "no outstanding cell in this run has that identifier",
        ))
    }
}

impl CellProgress {
    fn failure_diagnostic(
        &self,
        error: &ToolError,
        interface: ToolInterface,
    ) -> (&'static str, String) {
        // Raw worker and adapter errors can contain unreleased tool data.
        let (category, mut message) = if matches!(error, ToolError::CodeComputeBudgetExceeded) {
            (
                "compute_budget_exceeded",
                "The cell exhausted its compute budget. Reduce the work per cell or use a simpler transformation.".to_owned(),
            )
        } else {
            let mut message = "code cell execution failed".to_owned();
            if let Some(hint) = self.last_catalog_hint {
                message.push_str(". ");
                message.push_str(hint);
            } else if self.workspace.is_some() {
                message.push_str(". Check the workspace operation and the arguments in the code.exec declaration. workspace.exec returns {stdout, stderr, exit_code, truncated}. Explicitly return the needed value from JavaScript cells.");
            } else if interface == ToolInterface::WorkspaceOnly {
                message.push_str(". A plain cell runs JavaScript with load and store. Use the code.exec declaration for the workspace operations available on this turn.");
            } else if self.settled_children != 0 {
                message.push_str(". Each tools.call result has {output: string, exit_code, images}. File text is r.output. Process that string and explicitly return the selected value.");
            } else if self.operations == 0 {
                message.push_str(". The cell stopped before requesting any tools. Node.js require, fs, and console.log are unavailable. Choose a listed name or discover it with tools.search. Use `const r = await tools.call(name, args); return r.output;`.");
            }
            ("execution_error", message)
        };
        if self.settled_children != 0 {
            message.push_str(&format!(
                " Review the recorded child outcomes before retrying ({} completed).",
                self.settled_children
            ));
        }
        (category, message)
    }
}

fn status(outer: &ToolCall, id: &str, state: &str) -> ToolResult {
    ToolResult {
        call_id: outer.call_id.clone(),
        name: CODE_EXEC.into(),
        output: json!({"status":state,"cell_id":id}).to_string(),
        exit_code: 0,
        images: vec![],
    }
}
