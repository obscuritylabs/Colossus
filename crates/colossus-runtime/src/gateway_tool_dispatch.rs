use super::*;

mod extensions;
mod filesystem;
mod images;
mod network;
mod process;
mod repository;
mod work;
mod workspace;
pub(crate) use workspace::{ProjectVersions, WorkspaceFiles};

// Keep each tool family in its own async state machine. Polling one tool must
// not reserve stack for every unrelated filesystem, MCP, and workflow path.
#[async_trait]
impl ToolExecutor for GatewayToolExecutor {
    async fn execute(
        &self,
        call: ToolCall,
        context: ExecutionContext,
    ) -> Result<ToolResult, ToolError> {
        match call.name.as_str() {
            "image.view" => Box::pin(self.execute_image_view(call, context)).await,
            "echo" | "filesystem.list" | "filesystem.read" | "filesystem.search"
            | "filesystem.write" | "filesystem.replace" => {
                Box::pin(self.execute_filesystem(call, context)).await
            }
            "git.status" | "git.diff" | "git.show" | "repo.map" | "repo.symbol_search"
            | "repo.references" | "repo.file_summary" | "patch.preview" | "patch.apply"
            | "patch.reverse" => Box::pin(self.execute_repository(call, context)).await,
            "shell.wait" | "shell.read" | "shell.list" | "shell.stop" => {
                Box::pin(self.execute_process_session(call, context)).await
            }
            "shell.run" => Box::pin(self.execute_process(call, context)).await,
            "workflow.definition.list"
            | "workflow.definition.get"
            | "workflow.schedule.list"
            | "workflow.schedule.get"
            | "workflow.schedule.create"
            | "workflow.task.schedule"
            | "workflow.schedule.set_enabled"
            | "workflow.schedule.delete" => {
                let output = Box::pin(self.execute_workflow_tool(&call, context)).await?;
                Ok(ToolResult {
                    images: Vec::new(),
                    call_id: call.call_id,
                    name: call.name,
                    output,
                    exit_code: 0,
                })
            }
            "session.set_title"
            | "task.create"
            | "task.update"
            | "task.list"
            | "decision.create"
            | "decision.update"
            | "decision.list"
            | "decision.archive"
            | "decision.supersede"
            | "agent.delegate"
            | "agent.result"
            | "agent.list"
            | "goal.show"
            | "goal.update"
            | "plan.create"
            | "plan.update"
            | "plan.show"
            | "plan.approve_request"
            | "memory.create"
            | "memory.update"
            | "memory.list"
            | "memory.search"
            | "memory.archive"
            | "memory.supersede" => Box::pin(self.execute_work(call, context)).await,
            "plugin.list"
            | "plugin.inspect"
            | "plugin.skill.read"
            | "plugin.resource.list"
            | "plugin.resource.read"
            | "mcp.servers"
            | "mcp.search"
            | "mcp.tools"
            | "mcp.call" => Box::pin(self.execute_extensions(call, context)).await,
            "web.search" | "network.http" | "web.fetch" | "docs.fetch" => {
                Box::pin(self.execute_network(call, context)).await
            }
            _ => {
                let output = self
                    .execute_integration_tool(&call, context)
                    .await?
                    .ok_or_else(|| ToolError::Unknown(call.name.clone()))?;
                Ok(ToolResult {
                    images: Vec::new(),
                    call_id: call.call_id,
                    name: call.name,
                    output,
                    exit_code: 0,
                })
            }
        }
    }
}
