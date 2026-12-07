use colossus_contracts::ModelToolDefinition;
use serde_json::Value;
use std::{collections::BTreeMap, sync::LazyLock};

const MAX_TOOLS: usize = 6;
const MAX_SIGNATURE_BYTES: usize = 384;

// Tool descriptions are instructions on the provider wire. Only canonical,
// host-authored schemas can contribute names, keys or enum values to this text.
// External tools and modified built-ins remain available through discovery.
static BUILTIN_SCHEMAS: LazyLock<BTreeMap<String, Value>> = LazyLock::new(|| {
    colossus_tools::builtin_specs()
        .into_iter()
        .map(|spec| (spec.name, spec.input_schema))
        .collect()
});

/// Advertise the complete small catalog or use ordinary discovery for all of it.
pub(super) fn compact_catalog(eligible: &[ModelToolDefinition]) -> Option<String> {
    if eligible.is_empty() || eligible.len() > MAX_TOOLS {
        return None;
    }
    let mut text =
        String::from("\nAvailable tools.call names and argument shapes (? = optional): ");
    for (index, tool) in eligible.iter().enumerate() {
        let schema = BUILTIN_SCHEMAS.get(&tool.name)?;
        if schema != &tool.input_schema {
            return None;
        }
        // Object-level conditions or alternatives require the full schema.
        if schema.as_object()?.keys().any(|key| {
            !matches!(
                key.as_str(),
                "type" | "properties" | "required" | "additionalProperties"
            )
        }) {
            return None;
        }
        let required = schema.get("required")?.as_array()?;
        let properties = schema.get("properties")?.as_object()?;
        if index > 0 {
            text.push_str("; ");
        }
        text.push_str(&tool.name);
        text.push_str("({");
        for (index, (key, property)) in properties.iter().enumerate() {
            if index > 0 {
                text.push_str(", ");
            }
            text.push_str(key);
            if !required.iter().any(|field| field.as_str() == Some(key)) {
                text.push('?');
            }
            text.push(':');
            text.push_str(&scalar_type(property)?);
        }
        text.push_str("})");
        if text.len() > MAX_SIGNATURE_BYTES {
            return None;
        }
    }
    Some(text)
}

fn scalar_type(property: &Value) -> Option<String> {
    if property.as_object()?.keys().any(|key| {
        !matches!(
            key.as_str(),
            "type"
                | "enum"
                | "description"
                | "default"
                | "minLength"
                | "maxLength"
                | "minimum"
                | "maximum"
        )
    }) {
        return None;
    }
    let kind = property.get("type")?.as_str()?;
    match (kind, property.get("enum")) {
        ("string", Some(values)) => {
            let literals: Option<Vec<_>> = values
                .as_array()?
                .iter()
                .map(|literal| serde_json::to_string(literal.as_str()?).ok())
                .collect();
            Some(literals?.join("|"))
        }
        ("string" | "integer" | "number" | "boolean", None) => Some(kind.to_string()),
        _ => None,
    }
}
