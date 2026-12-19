//! Present the primary conversation's tool interface. The operator's
//! `tools list` command continues to inspect the complete active registry.
use colossus_contracts::{ModelCapabilities, ProviderRoute, ToolInterface, ToolInterfaceProfile};
use colossus_runtime::{Runtime, tool_matches_model_and_goal};
use colossus_worker::{WorkerClient, WorkerOperation};
use serde_json::{Value, json};

// Workers predating interface selection only support the direct catalog.
pub(super) fn legacy_direct(ping: &Value, requested: Option<ToolInterface>) -> bool {
    ping.is_object()
        && matches!(requested, None | Some(ToolInterface::Direct))
        && ping.get("tool_interface_profiles_v2").is_none()
        && ping.get("tool_interface_profiles").is_none()
}

pub(super) async fn worker_line(client: &WorkerClient) -> Result<Value, String> {
    let requested = client.default_tool_interface();
    let ping = client.ping().await.map_err(|e| e.to_string())?;
    let registry = async || {
        client
            .call(WorkerOperation::ToolsList)
            .await
            .map_err(|e| e.to_string())
    };
    if legacy_direct(&ping, requested) {
        return registry().await;
    }
    let (profile, _) = crate::worker_interface_profiles(&ping, requested)?;
    let route: ProviderRoute = serde_json::from_value(
        client
            .call(WorkerOperation::ProviderRoute {
                role: "primary".into(),
            })
            .await
            .map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;
    list(
        &profile,
        requested,
        route.capabilities,
        &ping["workspace_capabilities"],
        registry,
    )
    .await
}

pub(super) async fn embedded(
    runtime: &Runtime,
    profile: &ToolInterfaceProfile,
    requested: Option<ToolInterface>,
    model: ModelCapabilities,
) -> Result<Value, String> {
    list(
        profile,
        requested,
        model,
        &json!(runtime.workspace_capabilities(|_| true)),
        async || serde_json::to_value(runtime.tool_specs()).map_err(|e| e.to_string()),
    )
    .await
}

pub(super) async fn list(
    profile: &ToolInterfaceProfile,
    requested: Option<ToolInterface>,
    model: ModelCapabilities,
    capabilities: &Value,
    registry: impl AsyncFnOnce() -> Result<Value, String>,
) -> Result<Value, String> {
    let interface = requested.unwrap_or(profile.default_interface);
    crate::cli::require_interface_choice(profile, interface)?;
    if !model.tool_calls {
        return Ok(json!([]));
    }
    let mut tools = Vec::new();
    if matches!(interface, ToolInterface::Direct | ToolInterface::Hybrid) {
        let Value::Array(mut rows) = registry().await? else {
            return Err("Invalid tool catalog.".into());
        };
        rows.retain(|row| {
            row["name"]
                .as_str()
                .is_some_and(|name| tool_matches_model_and_goal(name, model, None))
        });
        tools = rows;
    }
    let description = match interface {
        ToolInterface::Direct => return Ok(Value::Array(tools)),
        ToolInterface::Hybrid => "Hybrid. JavaScript can also call the listed tools.",
        ToolInterface::CodeOnly => "Code-only. JavaScript can call permitted registered tools.",
        ToolInterface::WorkspaceOnly => {
            "Workspace-only. JavaScript and permitted workspace operations. No registered tools, including MCP and plugins."
        }
    };
    tools.push(json!({
        "name": "code.exec",
        "description": description,
        "workspace": crate::workspace_summary(capabilities),
    }));
    Ok(Value::Array(tools))
}
