//! Reject unavailable routes before durable admission or private runtime composition.
use super::*;
use crate::global_settings::network;
use colossus_sdk::{CreateRunRequest, ResearchSourceKind, RunMode};

pub(super) fn review_request(
    configuration: &ChatProjectConfig,
    request: &CreateRunRequest,
) -> std::result::Result<(), CloudError> {
    let availability = network::assess(configuration);
    let role = requested_role(request);
    if !availability
        .roles
        .get("primary")
        .is_some_and(|entry| entry.enabled)
        || availability
            .roles
            .get(role)
            .is_some_and(|entry| !entry.enabled)
        || request.model_profile.as_ref().is_some_and(|profile| {
            !availability
                .models
                .get(profile)
                .is_some_and(|entry| entry.enabled)
        })
    {
        return Err(CloudError::PermissionDenied);
    }
    if request.mode == RunMode::Research {
        // Public run validation requires explicit, nonempty evidence lanes. There are
        // no implicit Web or MCP defaults to authorize here.
        for role in [
            "research_planner",
            "research_worker",
            "research_synthesizer",
        ] {
            // A genuinely unconfigured specialized role retains Core's Primary default.
            // An explicitly configured but blocked role never acquires that fallback.
            if availability
                .roles
                .get(role)
                .is_some_and(|entry| !entry.enabled)
            {
                return Err(CloudError::PermissionDenied);
            }
        }
        if request.research_sources.contains(&ResearchSourceKind::Web)
            && availability
                .roles
                .get("search:research")
                .is_some_and(|entry| !entry.enabled)
            || request.research_sources.contains(&ResearchSourceKind::Mcp)
                && !availability.mcp.values().any(|entry| entry.enabled)
        {
            return Err(CloudError::PermissionDenied);
        }
    }
    Ok(())
}

pub(super) fn requested_role(request: &CreateRunRequest) -> &str {
    if request.role.is_empty() {
        "primary"
    } else {
        &request.role
    }
}

impl HostedExecution {
    /// Caller retains lifecycle admission so definitions and policy cannot change mid-review.
    pub(crate) async fn require_request(
        &self,
        caller: &CloudCaller,
        request: &CreateRunRequest,
    ) -> std::result::Result<(), CloudError> {
        let configuration = self
            .project_config(caller.project_id())
            .await?
            .ok_or(CloudError::NotFound)?;
        review_request(&configuration, request)?;
        self.require_tool_interface(caller, &configuration, request)
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::global_settings::network::{ConnectionNetworkMode, ConnectionNetworkPolicy};
    use colossus_sdk::{IdempotencyKey, InputContentPart, ResearchDepth};
    use serde_json::json;

    fn configuration(blocked_role: Option<&str>) -> ChatProjectConfig {
        let mut runtime =
            colossus_runtime::RuntimeConfig::controlled_chat_template("/unused/state.redb");
        let provider = serde_json::from_value(json!({
            "kind":"open_ai_compatible", "baseUrl":"https://blocked.example/v1"
        }))
        .unwrap();
        runtime
            .providers
            .profiles
            .insert("blocked".into(), provider);
        let mut model = runtime.models.profiles.values().next().unwrap().clone();
        model.provider_profile = "blocked".into();
        runtime.models.profiles.insert("blocked".into(), model);
        if let Some(role) = blocked_role {
            runtime.models.roles.insert(role.into(), "blocked".into());
        }
        let mut configuration = ChatProjectConfig::new(runtime);
        configuration.connection_network_policy = ConnectionNetworkPolicy {
            mode: ConnectionNetworkMode::AllowList,
            allowed_origins: Default::default(),
        };
        configuration
    }

    fn request() -> CreateRunRequest {
        CreateRunRequest {
            tool_interface: None,
            model_profile: None,
            reasoning_effort: None,
            plugin_skill_ids: vec![],
            input: vec![InputContentPart::Text("Test policy admission".into())],
            session_id: None,
            end_user_id: None,
            role: "primary".into(),
            mode: RunMode::Execute,
            goal_max_iterations: 0,
            research_depth: None,
            research_sources: vec![],
            plan_action: None,
            branch: None,
            max_turns: 1,
            idempotency_key: IdempotencyKey::new("network-admission").unwrap(),
        }
    }

    fn research_request() -> CreateRunRequest {
        let mut input = request();
        input.mode = RunMode::Research;
        input.research_depth = Some(ResearchDepth::Quick);
        input.research_sources = vec![ResearchSourceKind::Repo];
        input
    }

    #[test]
    fn research_tool_preferences_use_the_worker_without_changing_outer_role() {
        use colossus_sdk::ToolInterface;

        let mut configuration = configuration(None);
        let agent = &mut configuration.runtime.agent;
        agent
            .role_tool_interfaces
            .insert("research_worker".into(), ToolInterface::CodeOnly);
        let mut research = research_request();
        let execution = request();
        let interface = |request: &CreateRunRequest| {
            agent.tool_interface_for(
                crate::hosted::code_mode::tool_interface_role(request),
                request.tool_interface,
            )
        };
        assert_eq!(requested_role(&research), "primary");
        assert_eq!(interface(&research), ToolInterface::CodeOnly);
        assert_eq!(interface(&execution), ToolInterface::Direct);
        research.tool_interface = Some(ToolInterface::Hybrid);
        assert_eq!(interface(&research), ToolInterface::Hybrid);

        agent
            .role_tool_interfaces
            .insert("primary".into(), ToolInterface::CodeOnly);
        agent
            .role_tool_interfaces
            .insert("research_worker".into(), ToolInterface::Direct);
        research.tool_interface = None;
        assert_eq!(
            agent.tool_interface_for(
                crate::hosted::code_mode::tool_interface_role(&research),
                None
            ),
            ToolInterface::Direct
        );
    }

    #[test]
    fn hosted_profiles_use_only_available_research_sources_and_model_routes() {
        use super::super::code_mode::configured_profiles;
        use colossus_sdk::ToolInterface;

        let mut config = configuration(None);
        let profiles = |config: &ChatProjectConfig| {
            let routes = network::assess(config);
            configured_profiles(
                config,
                &routes,
                super::super::code_mode::research_sources(config, &routes),
                true,
            )
        };
        let worker = |config: &ChatProjectConfig| {
            profiles(config)
                .into_iter()
                .find(|p| p.role == "research_worker")
        };
        config.runtime.models.roles.remove("research_worker");
        assert!(worker(&config).is_none());
        config
            .connection_network_policy
            .allowed_origins
            .insert("https://mcp.example".into());
        config.runtime.mcp.servers = serde_json::from_value(json!({"source":{"transport":"streamable_http","url":"https://mcp.example/mcp","allowedTools":["*"]}})).unwrap();
        let default = config.runtime.models.roles["primary"].clone();
        config
            .runtime
            .models
            .profiles
            .get_mut(&default)
            .unwrap()
            .capabilities
            .tool_calls = true.into();
        assert!(
            worker(&config)
                .unwrap()
                .allowed_interfaces
                .contains(&ToolInterface::CodeOnly)
        );
        config.runtime.access.tools.exclude.push("mcp.call".into());
        assert!(worker(&config).is_none());
        config.runtime.access.tools.exclude.clear();
        config
            .runtime
            .models
            .roles
            .insert("research_planner".into(), "blocked".into());
        assert!(worker(&config).is_none());
        config.runtime.models.roles.remove("research_planner");
        let capable = config.runtime.models.profiles[&default].clone();
        config
            .runtime
            .models
            .profiles
            .insert("capable".into(), capable);
        config
            .runtime
            .models
            .profiles
            .get_mut(&default)
            .unwrap()
            .capabilities
            .tool_calls = false.into();
        let primary = profiles(&config)
            .into_iter()
            .find(|p| p.role == "primary")
            .unwrap();
        assert_eq!(primary.allowed_interfaces, [ToolInterface::Direct]);
        assert!(
            primary
                .model_override_interfaces
                .contains(&ToolInterface::CodeOnly)
        );
        assert_eq!(
            worker(&config).unwrap().allowed_interfaces,
            [ToolInterface::Direct]
        );
        assert!(
            worker(&config)
                .unwrap()
                .model_override_interfaces
                .is_empty()
        );
        // Explicitly configured node roles also serve ordinary Execute runs.
        config
            .runtime
            .models
            .roles
            .insert("research_worker".into(), default);
        config.runtime.mcp.servers.clear();
        assert!(
            worker(&config)
                .unwrap()
                .model_override_interfaces
                .contains(&ToolInterface::CodeOnly)
        );
    }

    #[test]
    fn blocked_models_and_explicit_roles_cannot_be_admitted_or_overridden() {
        let configuration = configuration(Some("planner"));
        assert!(review_request(&configuration, &request()).is_ok());
        let mut input = request();
        input.model_profile = Some("blocked".into());
        assert_eq!(
            review_request(&configuration, &input),
            Err(CloudError::PermissionDenied)
        );
        input.model_profile = None;
        input.role = "planner".into();
        assert_eq!(
            review_request(&configuration, &input),
            Err(CloudError::PermissionDenied)
        );
        input.model_profile = configuration.runtime.models.roles.get("primary").cloned();
        assert_eq!(
            review_request(&configuration, &input),
            Err(CloudError::PermissionDenied)
        );
    }

    #[test]
    fn research_rejects_blocked_internal_routes_before_execution() {
        for role in [
            "research_planner",
            "research_worker",
            "research_synthesizer",
        ] {
            let configuration = configuration(Some(role));
            let mut input = request();
            assert!(review_request(&configuration, &input).is_ok());
            input = research_request();
            assert_eq!(
                review_request(&configuration, &input),
                Err(CloudError::PermissionDenied)
            );
        }
    }

    #[test]
    fn requested_research_lanes_cannot_use_blocked_connections() {
        let mut configuration = configuration(None);
        configuration.runtime.search = serde_json::from_value(json!({
            "profiles":{"blocked":{"kind":"searxng","endpoint":"https://blocked.example/search"}},
            "roles":{"research":"blocked"}
        }))
        .unwrap();
        configuration.runtime.mcp.servers = serde_json::from_value(json!({
            "blocked":{"transport":"streamable_http","url":"https://blocked.example/mcp","allowedTools":["*"]}
        })).unwrap();
        let mut input = research_request();
        for source in [ResearchSourceKind::Web, ResearchSourceKind::Mcp] {
            input.research_sources = vec![source];
            assert_eq!(
                review_request(&configuration, &input),
                Err(CloudError::PermissionDenied)
            );
        }
    }

    #[test]
    fn unconfigured_roles_are_left_to_existing_transport_validation() {
        let configuration = configuration(None);
        for role in ["planner", "research_planner", "unknown_role"] {
            let mut input = request();
            input.role = role.into();
            assert!(review_request(&configuration, &input).is_ok());
        }
        // The public API separately validates explicit Research depth and lanes.
        // Only the requested lanes participate in this network policy review.
        assert!(review_request(&configuration, &research_request()).is_ok());
    }

    #[test]
    fn an_unreferenced_blocked_profile_does_not_poison_other_routes() {
        let current = configuration(None);
        assert!(review_request(&current, &request()).is_ok());
        let mut input = request();
        input.role.clear();
        assert!(review_request(&current, &input).is_ok());
        let blocked_primary = configuration(Some("primary"));
        assert_eq!(
            review_request(&blocked_primary, &request()),
            Err(CloudError::PermissionDenied)
        );
    }
}
