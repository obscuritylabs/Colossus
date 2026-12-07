//! Credential-free choices captured from the authenticated application's server info.

/// One configured model choice; it carries no endpoint, credential, or new authority.
#[derive(Clone, Debug, Eq, PartialEq)]
#[cfg_attr(
    feature = "serialization",
    derive(serde::Serialize, serde::Deserialize)
)]
#[cfg_attr(feature = "serialization", serde(deny_unknown_fields))]
pub struct ConfiguredModelProfile {
    /// Support for model tool calls when the worker reports it.
    #[cfg_attr(
        feature = "serialization",
        serde(default, skip_serializing_if = "Option::is_none")
    )]
    pub tool_calls: Option<bool>,
    /// Existing profile accepted by an explicitly supported run preference.
    pub profile: String,
    /// Provider model identifier, for display only.
    pub model: String,
    /// Provider adapter kind, without an endpoint or credentials.
    pub provider: String,
    /// Configured provider profile label.
    pub provider_profile: String,
    /// Configured reasoning default, when explicitly set.
    pub reasoning_effort: Option<String>,
    /// Only caller-authorized roles whose default route selects this profile.
    pub default_roles: Vec<String>,
}

#[cfg(feature = "daemon")]
pub(crate) fn decode(
    profiles: Vec<colossus_api_proto::v1alpha1::ConfiguredModelProfile>,
    capabilities: &crate::ServerCapabilities,
) -> crate::SdkResult<Vec<ConfiguredModelProfile>> {
    if profiles.len() > 256 {
        return Err(crate::SdkError::IdentityMismatch);
    }
    let bounded = |value: &str, maximum| {
        !value.is_empty() && value.len() <= maximum && !value.chars().any(char::is_control)
    };
    let mut names = std::collections::BTreeSet::new();
    let mut default_roles = std::collections::BTreeSet::new();
    if profiles.iter().any(|profile| {
        !bounded(&profile.profile, 128)
            || !names.insert(profile.profile.as_str())
            || !bounded(&profile.model, 1024)
            || !bounded(&profile.provider, 512)
            || !bounded(&profile.provider_profile, 512)
            || profile.default_roles.len() > 64
            || profile.default_roles.iter().any(|role| {
                !bounded(role, 128)
                    || !default_roles.insert(role.as_str())
                    || default_roles.len() > 64
            })
            || profile.reasoning_effort.as_deref().is_some_and(|effort| {
                !matches!(
                    effort,
                    "none" | "minimal" | "low" | "medium" | "high" | "xhigh" | "max" | "ultra"
                )
            })
    }) {
        return Err(crate::SdkError::IdentityMismatch);
    }
    if !capabilities.contains("agent_runs.model_selection") {
        return Ok(Vec::new());
    }
    Ok(profiles
        .into_iter()
        .map(|profile| ConfiguredModelProfile {
            tool_calls: profile.tool_calls,
            profile: profile.profile,
            model: profile.model,
            provider: profile.provider,
            provider_profile: profile.provider_profile,
            reasoning_effort: profile.reasoning_effort,
            default_roles: profile.default_roles,
        })
        .collect())
}

#[cfg(feature = "daemon")]
pub(crate) fn decode_tool_interfaces(
    profiles: Vec<colossus_api_proto::v1alpha1::ToolInterfaceProfile>,
    capabilities: &crate::ServerCapabilities,
) -> crate::SdkResult<Vec<crate::ToolInterfaceProfile>> {
    if profiles.len() > 64 {
        return Err(crate::SdkError::IdentityMismatch);
    }
    let mut roles = std::collections::BTreeSet::new();
    profiles
        .into_iter()
        .map(|profile| {
            if profile.role.is_empty()
                || profile.role.len() > 128
                || profile.role.chars().any(char::is_control)
                || !roles.insert(profile.role.clone())
                || profile.unavailable_reason.as_ref().is_some_and(|reason| {
                    reason.len() > 256 || reason.chars().any(char::is_control)
                })
            {
                return Err(crate::SdkError::IdentityMismatch);
            }
            let default_interface = profile
                .default_interface
                .parse()
                .map_err(|_| crate::SdkError::IdentityMismatch)?;
            let allowed_interfaces = decode_choices(profile.allowed_interfaces, capabilities)?;
            let model_override_interfaces =
                decode_choices(profile.model_override_interfaces, capabilities)?;
            if !model_override_interfaces.is_empty()
                && !allowed_interfaces
                    .iter()
                    .all(|choice| model_override_interfaces.contains(choice))
            {
                return Err(crate::SdkError::IdentityMismatch);
            }
            Ok(crate::ToolInterfaceProfile {
                role: profile.role,
                default_interface,
                allowed_interfaces,
                model_override_interfaces,
                unavailable_reason: profile.unavailable_reason,
            })
        })
        .collect()
}

#[cfg(feature = "daemon")]
fn decode_choices(
    names: Vec<String>,
    capabilities: &crate::ServerCapabilities,
) -> crate::SdkResult<Vec<crate::ToolInterface>> {
    if names.len() > crate::ToolInterface::ALL.len() {
        return Err(crate::SdkError::IdentityMismatch);
    }
    let mut choices = Vec::new();
    for name in names {
        let choice = name
            .parse()
            .map_err(|_| crate::SdkError::IdentityMismatch)?;
        if choices.contains(&choice)
            || (choice != crate::ToolInterface::Direct
                && !capabilities.contains("tools.code_mode.v1"))
        {
            return Err(crate::SdkError::IdentityMismatch);
        }
        choices.push(choice);
    }
    Ok(choices)
}

#[cfg(all(test, feature = "daemon"))]
mod tests;
