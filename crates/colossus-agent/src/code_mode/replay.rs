//! Compatibility for the previously released Code Mode presentation in protected provider turns.

use super::{CODE_EXEC, ModelToolDefinition, ProviderReplayToolScope, ToolInterface};
use super::{bind_code_catalog, legacy_workspace_projection};
use serde_json::json;

/// Identify the interface used to build the saved wire tool declarations.
pub fn saved_tool_interface(frozen: &[ModelToolDefinition]) -> Option<ToolInterface> {
    match frozen {
        [] => None,
        [cell] if cell.name == CODE_EXEC => {
            // An empty Hybrid child catalog also offers just the wrapper.
            // The bound marker is an interface hint, not replay authorization.
            let interface = cell
                .description
                .rsplit_once("\nTool interface ")
                .and_then(|(_, binding)| binding.split_once(". Catalog binding "))
                .map(|(interface, _)| interface);
            Some(match interface.and_then(|value| value.parse().ok()) {
                Some(ToolInterface::Hybrid) => ToolInterface::Hybrid,
                Some(ToolInterface::WorkspaceOnly) => ToolInterface::WorkspaceOnly,
                _ => ToolInterface::CodeOnly,
            })
        }
        tools if tools.iter().any(|tool| tool.name == CODE_EXEC) => Some(ToolInterface::Hybrid),
        _ => Some(ToolInterface::Direct),
    }
}

/// Reconstruct the declaration used by old continuations that retain only a hash.
pub(crate) fn replay_declarations(definitions: &[ModelToolDefinition]) -> Vec<ModelToolDefinition> {
    without_new_properties(definitions, true)
}

fn without_new_properties(
    definitions: &[ModelToolDefinition],
    before_inputs: bool,
) -> Vec<ModelToolDefinition> {
    let mut declarations = definitions.to_vec();
    if let Some(cell) = declarations.iter_mut().find(|tool| tool.name == CODE_EXEC)
        && let Some(properties) = cell
            .input_schema
            .get_mut("properties")
            .and_then(serde_json::Value::as_object_mut)
    {
        properties.remove("file");
        if before_inputs {
            properties.remove("inputs");
        }
    }
    declarations
}

fn scoped_projection(
    tools: &[ModelToolDefinition],
    scope: ProviderReplayToolScope<'_>,
) -> Option<Vec<Vec<ModelToolDefinition>>> {
    [
        None,
        Some(super::CodeWorkspaceTarget::Isolated),
        Some(super::CodeWorkspaceTarget::Host),
    ]
    .into_iter()
    .find_map(|target| {
        let current = super::project_for_target(scope.eligible, scope.interface, || target);
        let older = legacy_visual_replay_declarations(&current, scope);
        let mut candidates = vec![
            replay_declarations(&current),
            without_new_properties(&current, false),
            current,
        ];
        if let Some(older) = older {
            candidates.push(replay_declarations(&older));
            candidates.push(without_new_properties(&older, false));
            candidates.push(older);
        }
        candidates
            .iter()
            .any(|projection| tools == projection)
            .then_some(candidates)
    })
}

/// Reconstruct the same declaration before visual helpers were advertised.
/// Callers must still match the retained request hash or exact declaration.
pub fn legacy_visual_replay_declarations(
    projection: &[ModelToolDefinition],
    scope: ProviderReplayToolScope<'_>,
) -> Option<Vec<ModelToolDefinition>> {
    if !matches!(
        scope.interface,
        ToolInterface::Hybrid | ToolInterface::CodeOnly
    ) {
        return None;
    }
    let help = super::visual::declaration_help(scope.eligible);
    let cell = projection.last()?;
    if help.is_empty() || cell.name != CODE_EXEC {
        return None;
    }
    let description = cell.description.strip_suffix(&help)?;
    let mut replay = projection.to_vec();
    replay.last_mut()?.description = description.to_owned();
    Some(replay)
}

/// Verify the frozen projection against the currently authorized tool scope.
/// Direct replay may retain its original subset. Code Mode binds the complete
/// child catalog, even when the provider sees only the cell wrapper.
pub fn replay_tools_match(
    current: &[ModelToolDefinition],
    frozen: &[ModelToolDefinition],
    scope: Option<ProviderReplayToolScope<'_>>,
) -> bool {
    let Some(scope) = scope.filter(|scope| scope.interface != ToolInterface::Direct) else {
        return frozen.iter().all(|tool| current.contains(tool));
    };
    if current.is_empty() && frozen.is_empty() {
        return true;
    }
    // Invocation intersects the previous dual-target declaration with today's
    // placement. A change between two single-target declarations needs a new turn.
    let scoped = scoped_projection(current, scope);
    let same_placement = scoped
        .as_ref()
        .is_some_and(|candidates| candidates.iter().any(|candidate| frozen == candidate));
    if scope.interface == ToolInterface::WorkspaceOnly {
        return same_placement;
    }
    let old = |tools: &[ModelToolDefinition]| {
        tools == legacy_workspace_projection(scope.eligible, scope.interface)
            || previous_projection_matches(tools, scope)
    };
    same_placement || ((scoped.is_some() || old(current)) && old(frozen))
}

/// Verify an old tool projection during local settlement of completed effects.
/// Hybrid includes its full child catalog on the frozen request. Code-only
/// hides its children, so local recovery requires a matching registry digest.
/// Subsequent dispatch still requires the agent's current authorized scope.
pub fn legacy_code_tools_recoverable(
    registered: &[ModelToolDefinition],
    frozen: &[ModelToolDefinition],
    interface: ToolInterface,
) -> bool {
    let Some((_, visible_children)) = frozen.split_last() else {
        return false;
    };
    let eligible = match interface {
        ToolInterface::Hybrid
            if visible_children
                .iter()
                .all(|tool| registered.contains(tool)) =>
        {
            visible_children
        }
        ToolInterface::CodeOnly | ToolInterface::WorkspaceOnly => registered,
        _ => return false,
    };
    let scope = ProviderReplayToolScope {
        interface,
        eligible,
    };
    // Modern declarations can also need strict reconstruction at settlement.
    scoped_projection(frozen, scope).is_some()
        || (interface != ToolInterface::WorkspaceOnly
            && (frozen == legacy_workspace_projection(eligible, interface)
                || previous_projection_matches(frozen, scope)))
}

fn previous_projection_matches(
    frozen: &[ModelToolDefinition],
    scope: ProviderReplayToolScope<'_>,
) -> bool {
    let Some((cell, visible_children)) = frozen.split_last() else {
        return false;
    };
    let expected_children = if scope.interface == ToolInterface::Hybrid {
        scope.eligible
    } else {
        &[]
    };
    visible_children == expected_children
        && (*cell == super::cell_definition(scope.eligible, scope.interface)
            || *cell == previous_cell_definition(scope))
}

fn previous_cell_definition(scope: ProviderReplayToolScope<'_>) -> ModelToolDefinition {
    // Exact provider-neutral declaration from f81c7349. The complete original
    // description and schema are required, including the argument help.
    let mut cell = ModelToolDefinition {
        name: CODE_EXEC.into(),
        description: concat!(
            "Run standard JavaScript in a fresh async function. Access workspace files and other external data only through the tools object. ",
            "Return a string or JSON value to see it on the next model turn. ",
            "Discover tools with {\"code\":\"return await tools.search('read')\"}. Each match has a name and description. ",
            "Copy the exact name from a match. To inspect it in the same cell, use ",
            "`const [match] = await tools.search('read'); return await tools.describe(match.name)`. ",
            "The description includes input_schema. Once you have the name and arguments, use ",
            "`const result = await tools.call(name, args); return result.output`. ",
            "For JSON text, use JSON.parse(result.output). Calls are sequential and retain ordinary authorization. ",
            "The result also has exit_code and images (cell-local handles). To select a released image, ",
            "return {colossus_image_handle: result.images[0], output: 'caption'}. ",
            "Use await store(key,value) and await load(key) for small JSON values across successful cells in this run.",
            " Send {code} to run to completion. For one background cell per run send {op:'start',code}, then {op:'wait',cell_id,wait_ms} until complete, or {op:'cancel',cell_id}. Wait dispatches pending host requests serially and settles any in-flight effect before yielding. Pure compute can progress between waits."
        ).into(),
        input_schema: json!({"type":"object", "additionalProperties":false, "properties":{
            "op":{"type":"string","enum":["start","wait","cancel"]},
            "code":{"type":"string", "minLength":1, "maxLength":65536,
                "description":"Async JavaScript function body. Use an explicit return to see its value. Example: return await tools.search('read')"},
            "cell_id":{"type":"string","minLength":36,"maxLength":36},
            "wait_ms":{"type":"integer","minimum":1,"maximum":30000}
        }}),
    };
    bind_code_catalog(&mut cell, scope.eligible, scope.interface);
    cell
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_code_catalog_preserves_its_bound_interface() {
        for interface in [
            ToolInterface::Hybrid,
            ToolInterface::CodeOnly,
            ToolInterface::WorkspaceOnly,
        ] {
            let projection = super::super::project_tool_interface(&[], interface);
            assert_eq!(projection.len(), 1);
            assert_eq!(saved_tool_interface(&projection), Some(interface));
        }
    }

    #[test]
    fn visual_helpers_preserve_prior_scoped_declarations_at_the_same_authority() {
        let registry = colossus_tools::StaticToolRegistry::builtins(
            &["browser.snapshot", "computer.screenshot", "shell.run"].map(str::to_owned),
        )
        .unwrap();
        let eligible = colossus_tools::model_definitions(&registry);
        for interface in [ToolInterface::Hybrid, ToolInterface::CodeOnly] {
            let scope = ProviderReplayToolScope {
                interface,
                eligible: &eligible,
            };
            let target = || Some(super::super::CodeWorkspaceTarget::Isolated);
            let current = super::super::project_for_target(&eligible, interface, target);
            let older = legacy_visual_replay_declarations(&current, scope).unwrap();
            assert_ne!(older, current);
            assert!(replay_tools_match(&current, &older, Some(scope)));
            assert!(legacy_code_tools_recoverable(&eligible, &older, interface));
            let reduced = &eligible[1..];
            let changed = super::super::project_for_target(reduced, interface, target);
            assert!(!replay_tools_match(
                &changed,
                &older,
                Some(ProviderReplayToolScope {
                    interface,
                    eligible: reduced
                })
            ));
        }
    }
}
