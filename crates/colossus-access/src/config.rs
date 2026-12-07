use colossus_contracts::ToolNamePattern;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeSet, fmt, str::FromStr};
use thiserror::Error;

/// Stable built-in access profile.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccessProfile {
    /// Pure support tools with effectful actions denied.
    Minimal,
    /// Applicable development tools with consequential actions approval-gated.
    Development,
    /// Applicable trusted tools and actions, still bounded by hard safety and sandboxing.
    #[default]
    AllowAll,
    /// Exact tool selection and deny-by-default actions.
    Pinned,
}

impl fmt::Display for AccessProfile {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Minimal => "minimal",
            Self::Development => "development",
            Self::AllowAll => "allow_all",
            Self::Pinned => "pinned",
        })
    }
}

impl FromStr for AccessProfile {
    type Err = AccessError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "minimal" => Ok(Self::Minimal),
            "development" => Ok(Self::Development),
            "allow_all" | "allow-all" => Ok(Self::AllowAll),
            "pinned" => Ok(Self::Pinned),
            _ => Err(AccessError::Invalid(format!(
                "unknown access profile {value}; expected minimal, development, allow_all, or pinned"
            ))),
        }
    }
}

/// Tool-selection overrides within one profile.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ToolAccessConfig {
    /// Exact tool names or star patterns to expose in addition to profile selection.
    #[serde(default)]
    pub include: Vec<String>,
    /// Exact tool names or star patterns removed after profile and include selection.
    #[serde(default)]
    pub exclude: Vec<String>,
}

/// Built-in policy outcome overrides within one profile.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ActionAccessConfig {
    /// Exact actions to allow.
    #[serde(default)]
    pub allow: Vec<String>,
    /// Exact actions requiring an approval proof.
    #[serde(default)]
    pub require_approval: Vec<String>,
    /// Exact actions to deny.
    #[serde(default)]
    pub deny: Vec<String>,
}

impl ActionAccessConfig {
    /// Whether the configuration contains no built-in outcome overrides.
    pub fn is_empty(&self) -> bool {
        self.allow.is_empty() && self.require_approval.is_empty() && self.deny.is_empty()
    }
}

/// Unified model-visible tool and built-in policy selection.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct AccessConfig {
    /// Stable built-in profile.
    pub profile: AccessProfile,
    /// Tool exposure overrides.
    pub tools: ToolAccessConfig,
    /// Built-in action outcome overrides.
    pub actions: ActionAccessConfig,
}

impl Default for AccessConfig {
    fn default() -> Self {
        Self {
            profile: AccessProfile::AllowAll,
            tools: ToolAccessConfig::default(),
            actions: ActionAccessConfig::default(),
        }
    }
}

impl AccessConfig {
    /// An operator's exact or wildcard selection for the synthetic evaluator.
    #[must_use]
    pub fn code_mode_selection(&self) -> Option<bool> {
        colossus_contracts::code_mode_tool_selection(
            self.tools.include.iter().map(String::as_str),
            self.tools.exclude.iter().map(String::as_str),
        )
    }

    /// Whether an automatically enrolled application may receive the evaluator.
    #[must_use]
    pub fn grants_code_mode(&self) -> bool {
        self.code_mode_selection().unwrap_or(matches!(
            self.profile,
            AccessProfile::Development | AccessProfile::AllowAll
        ))
    }
}

/// Access metadata or selection failure.
#[derive(Debug, Error)]
pub enum AccessError {
    /// Invalid or contradictory operator configuration.
    #[error("invalid access configuration: {0}")]
    Invalid(String),
    /// A tool or action has no trusted descriptor.
    #[error("unclassified capability: {0}")]
    Unclassified(String),
}

/// Validate list uniqueness, overlap, and wildcard rules without runtime metadata.
pub fn validate_config(config: &AccessConfig, external_policy: bool) -> Result<(), AccessError> {
    validate_unique("access.tools.include", &config.tools.include)?;
    validate_unique("access.tools.exclude", &config.tools.exclude)?;
    for name in config.tools.include.iter().chain(&config.tools.exclude) {
        // Preserve existing exact extension names; only wildcard selectors use glob syntax.
        if name.contains('*') {
            ToolNamePattern::parse(name)
                .map_err(|error| AccessError::Invalid(format!("access.tools: {error}")))?;
        }
    }
    for name in &config.tools.exclude {
        if name == "*" {
            return Err(AccessError::Invalid(
                "access.tools.exclude does not accept *".into(),
            ));
        }
    }
    if config.tools.include.iter().any(|name| name == "*") && config.tools.include.len() != 1 {
        return Err(AccessError::Invalid(
            "access.tools.include * must be the only include entry".into(),
        ));
    }
    reject_overlap(
        "access.tools.include",
        &config.tools.include,
        "access.tools.exclude",
        &config.tools.exclude,
    )?;
    validate_unique("access.actions.allow", &config.actions.allow)?;
    validate_unique(
        "access.actions.requireApproval",
        &config.actions.require_approval,
    )?;
    validate_unique("access.actions.deny", &config.actions.deny)?;
    for action in config
        .actions
        .allow
        .iter()
        .chain(&config.actions.require_approval)
        .chain(&config.actions.deny)
    {
        if action.contains('*') {
            return Err(AccessError::Invalid(
                "action wildcards are unsupported; use access.profile: allow_all".into(),
            ));
        }
    }
    reject_overlap(
        "access.actions.allow",
        &config.actions.allow,
        "access.actions.requireApproval",
        &config.actions.require_approval,
    )?;
    reject_overlap(
        "access.actions.allow",
        &config.actions.allow,
        "access.actions.deny",
        &config.actions.deny,
    )?;
    reject_overlap(
        "access.actions.requireApproval",
        &config.actions.require_approval,
        "access.actions.deny",
        &config.actions.deny,
    )?;
    if external_policy && !config.actions.is_empty() {
        return Err(AccessError::Invalid(
            "access.actions overrides are unavailable with policy.kind: opa".into(),
        ));
    }
    Ok(())
}

fn validate_unique(label: &str, values: &[String]) -> Result<(), AccessError> {
    if values.iter().collect::<BTreeSet<_>>().len() != values.len() {
        return Err(AccessError::Invalid(format!(
            "{label} contains duplicate entries"
        )));
    }
    if values.iter().any(|value| value.trim().is_empty()) {
        return Err(AccessError::Invalid(format!(
            "{label} contains an empty entry"
        )));
    }
    Ok(())
}

fn reject_overlap(
    left_label: &str,
    left: &[String],
    right_label: &str,
    right: &[String],
) -> Result<(), AccessError> {
    let right = right.iter().collect::<BTreeSet<_>>();
    if let Some(overlap) = left.iter().find(|value| right.contains(value)) {
        return Err(AccessError::Invalid(format!(
            "{left_label} and {right_label} both contain {overlap}"
        )));
    }
    Ok(())
}
