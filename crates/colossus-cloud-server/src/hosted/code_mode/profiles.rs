//! Discovery from the network-reviewed project settings before a private runtime exists.
use super::*;

pub(super) fn configured_model_calls_tools(
    configuration: &ChatProjectConfig,
    role: &str,
    selected: Option<&str>,
) -> bool {
    let models = &configuration.runtime.models;
    let profile = selected.or_else(|| {
        models
            .roles
            .get(role)
            .or_else(|| models.roles.get("primary"))
            .map(String::as_str)
    });
    profile
        .and_then(|id| models.profiles.get(id))
        .is_some_and(|model| model.capabilities.capabilities().tool_calls)
}

#[derive(Clone, Copy, Default)]
pub(in crate::hosted) struct ResearchSources {
    pub(in crate::hosted) web: bool,
    pub(in crate::hosted) mcp: bool,
}

pub(in crate::hosted) fn research_sources(
    configuration: &ChatProjectConfig,
    availability: &ConnectionAvailabilities,
) -> ResearchSources {
    if !availability
        .roles
        .get("primary")
        .is_some_and(|role| role.enabled)
        || [
            "research_planner",
            RESEARCH_EXECUTION_ROLE,
            "research_synthesizer",
        ]
        .iter()
        .any(|role| {
            availability
                .roles
                .get(*role)
                .is_some_and(|entry| !entry.enabled)
        })
    {
        return ResearchSources::default();
    }
    let enabled = |role| {
        availability
            .roles
            .get(role)
            .is_some_and(|entry| entry.enabled)
    };
    let tools = configuration.runtime.controlled_research_tools(
        enabled("search:agent"),
        availability.mcp.values().any(|entry| entry.enabled),
    );
    ResearchSources {
        web: enabled("search:research") && tools.iter().any(|tool| tool == "web.search"),
        mcp: tools.iter().any(|tool| tool == "mcp.call"),
    }
}

pub(in crate::hosted) fn configured_profiles(
    configuration: &ChatProjectConfig,
    availability: &ConnectionAvailabilities,
    sources: ResearchSources,
    code_ready: bool,
) -> Vec<ToolInterfaceProfile> {
    if !availability
        .roles
        .get("primary")
        .is_some_and(|entry| entry.enabled)
    {
        return vec![];
    }
    let roles = &configuration.runtime.models.roles;
    let fallback = (sources.mcp || sources.web) && !roles.contains_key(RESEARCH_EXECUTION_ROLE);
    let any_tool_model = availability.models.iter().any(|(id, entry)| {
        entry.enabled && configured_model_calls_tools(configuration, "", Some(id))
    });
    roles
        .keys()
        .filter(|role| {
            availability
                .roles
                .get(*role)
                .is_some_and(|entry| entry.enabled)
        })
        .map(String::as_str)
        .chain(fallback.then_some(RESEARCH_EXECUTION_ROLE))
        .map(|role| {
            let allowed = &configuration.runtime.agent.allowed_tool_interfaces;
            let internal_worker = fallback && role == RESEARCH_EXECUTION_ROLE;
            let can_code = code_ready && (!internal_worker || sources.mcp);
            let capable: Vec<_> = allowed
                .iter()
                .copied()
                .filter(|interface| can_code || *interface == ToolInterface::Direct)
                .collect();
            let default_tools = configured_model_calls_tools(configuration, role, None);
            let allowed_interfaces: Vec<_> = capable
                .iter()
                .copied()
                .filter(|interface| default_tools || *interface == ToolInterface::Direct)
                .collect();
            ToolInterfaceProfile {
                role: role.into(),
                default_interface: configuration.runtime.agent.tool_interface_for(role, None),
                model_override_interfaces: if !default_tools
                    && any_tool_model
                    && !internal_worker
                    && capable != allowed_interfaces
                {
                    capable
                } else {
                    vec![]
                },
                unavailable_reason: unavailable_reason(&allowed_interfaces),
                allowed_interfaces,
            }
        })
        .collect()
}
