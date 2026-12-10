//! Explicit native Desktop and Fleet application tool grants.

use colossus_sdk::{ManagedAccessProfile, ManagedRuntimeConfig};

pub(crate) fn tool_grant(runtime: &ManagedRuntimeConfig) -> Vec<String> {
    if runtime.access_profile == ManagedAccessProfile::Minimal {
        return vec!["echo".into()];
    }
    let selectors = |id: &str| {
        runtime
            .field_overrides
            .iter()
            .find(|field| field.field_id == id)
            .and_then(|field| field.value.as_array())
            .into_iter()
            .flatten()
            .filter_map(serde_json::Value::as_str)
    };
    let permits_interface = runtime
        .field_overrides
        .iter()
        .find(|field| field.field_id == "agent.allowedToolInterfaces")
        .is_none_or(|field| {
            field.value.as_array().is_some_and(|interfaces| {
                interfaces.iter().any(|value| {
                    matches!(
                        value.as_str(),
                        Some("hybrid" | "code_only" | "workspace_only")
                    )
                })
            })
        });
    let code = permits_interface
        && colossus_contracts::code_mode_tool_selection(
            selectors("access.tools.include"),
            selectors("access.tools.exclude"),
        )
        .unwrap_or(matches!(
            runtime.access_profile,
            ManagedAccessProfile::Development | ManagedAccessProfile::AllowAll
        ));
    TRUSTED_BUILTIN_TOOL_GRANT
        .iter()
        .filter(|tool| **tool != "code.exec" || code)
        .map(|tool| (*tool).to_owned())
        .collect()
}

const TRUSTED_BUILTIN_TOOL_GRANT: &[&str] = &[
    "code.exec",
    "browser.open",
    "browser.status",
    "browser.tabs",
    "browser.tab.open",
    "browser.tab.select",
    "browser.tab.close",
    "browser.navigate",
    "browser.back",
    "browser.forward",
    "browser.reload",
    "browser.stop",
    "browser.snapshot",
    "browser.screenshot",
    "browser.screenshot.annotated",
    "browser.click",
    "browser.evaluate",
    "browser.cdp",
    "browser.hover",
    "browser.double_click",
    "browser.right_click",
    "browser.drag",
    "browser.click_at",
    "browser.drag_at",
    "browser.annotate",
    "browser.annotation.clear",
    "browser.fill",
    "browser.select",
    "browser.press",
    "browser.scroll",
    "browser.wait",
    "browser.upload",
    "browser.download",
    "browser.close",
    "computer.windows",
    "computer.open",
    "computer.status",
    "computer.snapshot",
    "computer.screenshot",
    "computer.focus",
    "computer.move",
    "computer.click",
    "computer.drag",
    "computer.scroll",
    "computer.type",
    "computer.press",
    "computer.close",
    "workflow.definition.list",
    "workflow.definition.get",
    "workflow.schedule.list",
    "workflow.schedule.get",
    "workflow.schedule.create",
    "workflow.task.schedule",
    "workflow.schedule.set_enabled",
    "workflow.schedule.delete",
    "agent.delegate",
    "agent.list",
    "agent.result",
    "agent.participants",
    "agent.send_message",
    "agent.inbox",
    "agent.await_message",
    "context.compact",
    "context.restore",
    "context.show",
    "context.snapshots",
    "decision.archive",
    "decision.create",
    "decision.list",
    "decision.supersede",
    "decision.update",
    "echo",
    "filesystem.list",
    "filesystem.read",
    "image.view",
    "filesystem.replace",
    "filesystem.search",
    "filesystem.write",
    "git.diff",
    "git.show",
    "git.status",
    "goal.show",
    "goal.update",
    "memory.archive",
    "memory.create",
    "memory.list",
    "memory.search",
    "memory.supersede",
    "memory.update",
    "mcp.call",
    "mcp.servers",
    "mcp.search",
    "mcp.tools",
    "network.http",
    "patch.apply",
    "patch.preview",
    "patch.reverse",
    "plan.create",
    "plan.approve_request",
    "plan.show",
    "plan.update",
    "repo.file_summary",
    "repo.map",
    "repo.references",
    "repo.symbol_search",
    "session.set_title",
    "shell.run",
    "shell.wait",
    "shell.read",
    "shell.list",
    "shell.stop",
    "plugin.list",
    "plugin.inspect",
    "plugin.skill.read",
    "plugin.resource.list",
    "plugin.resource.read",
    "task.create",
    "task.list",
    "task.update",
    "tool.search",
    "trace.export",
    "trace.show",
    "user.ask",
    "web.fetch",
    "web.search",
    "docs.fetch",
];

#[cfg(test)]
mod tests {
    use super::*;
    use colossus_sdk::ManagedFieldOverride;

    #[test]
    fn automatic_desktop_and_fleet_grants_respect_effective_tool_selectors() {
        for (profile, includes, excludes, expected) in [
            (ManagedAccessProfile::Pinned, vec!["echo"], vec![], false),
            (ManagedAccessProfile::Pinned, vec!["code.*"], vec![], true),
            (
                ManagedAccessProfile::Development,
                vec![],
                vec!["code.exec"],
                false,
            ),
            (
                ManagedAccessProfile::AllowAll,
                vec!["code.*"],
                vec!["*.exec"],
                false,
            ),
            (
                ManagedAccessProfile::Minimal,
                vec!["code.exec"],
                vec![],
                false,
            ),
        ] {
            let mut runtime = ManagedRuntimeConfig::echo(profile);
            runtime.field_overrides = [
                ("access.tools.include", includes),
                ("access.tools.exclude", excludes),
            ]
            .into_iter()
            .map(|(id, value)| ManagedFieldOverride {
                field_id: id.into(),
                value: serde_json::json!(value),
            })
            .collect();
            assert_eq!(
                tool_grant(&runtime).iter().any(|tool| tool == "code.exec"),
                expected
            );
        }
        let mut runtime = ManagedRuntimeConfig::echo(ManagedAccessProfile::AllowAll);
        runtime.field_overrides.push(ManagedFieldOverride {
            field_id: "agent.allowedToolInterfaces".into(),
            value: serde_json::json!(["direct"]),
        });
        assert!(!tool_grant(&runtime).iter().any(|tool| tool == "code.exec"));
    }
}
