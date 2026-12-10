//! JavaScript conveniences for the visual tools already eligible in a cell.

use colossus_contracts::ModelToolDefinition;
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub(super) const DRIVER: &str = include_str!("visual.js");

const METHODS: [(&str, &[&str]); 2] = [
    (
        "browser",
        &[
            "open",
            "status",
            "tabs",
            "navigate",
            "snapshot",
            "click",
            "fill",
            "press",
            "scroll",
            "screenshot",
            "close",
        ],
    ),
    (
        "computer",
        &[
            "windows",
            "open",
            "status",
            "snapshot",
            "focus",
            "click",
            "type",
            "press",
            "scroll",
            "screenshot",
            "close",
        ],
    ),
];

fn namespaces(eligible: &[ModelToolDefinition]) -> impl Iterator<Item = (&'static str, Vec<&str>)> {
    METHODS
        .into_iter()
        .filter_map(move |(namespace, supported)| {
            let methods: Vec<_> = eligible
                .iter()
                .filter_map(|tool| tool.name.split_once('.'))
                .filter(|(prefix, method)| *prefix == namespace && supported.contains(method))
                .map(|(_, method)| method)
                .collect();
            (!methods.is_empty()).then_some((namespace, methods))
        })
}

pub(super) fn available(eligible: &[ModelToolDefinition]) -> bool {
    namespaces(eligible).next().is_some()
}

pub(super) fn input(source: String, eligible: &[ModelToolDefinition]) -> Value {
    json!({"code": source, "namespaces": namespaces(eligible).collect::<BTreeMap<_, _>>()})
}

pub(super) fn declaration_help(eligible: &[ModelToolDefinition]) -> String {
    let mut help = String::new();
    for (namespace, methods) in namespaces(eligible) {
        help.push_str(&format!(
            " In regular JavaScript cells, tools.{namespace} methods: {}.",
            methods.join(", ")
        ));
    }
    if !help.is_empty() {
        help.push_str(concat!(
            " Use the same tool arguments (see tools.describe(name)); the returned .data is parsed JSON on success.",
            " Chain fresh browser or computer observations before input.",
            " Return selected screenshot handles together with {colossus_image_handles:[a.images[0],b.images[0]],output:'caption'}."
        ));
    }
    help
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::code_mode::{CellProgress, ImageInputBudget, ModelImageReference};

    #[test]
    fn selections_fit_the_budget_of_the_delivering_call() {
        let image = ModelImageReference {
            artifact_id: format!("artifact-{}", "a".repeat(64)),
            file_name: "screen.png".into(),
            media_type: "image/png".into(),
            size_bytes: 128,
            sha256: "b".repeat(64),
            width_pixels: 32,
            height_pixels: 24,
            detail: Default::default(),
        };
        let progress = CellProgress {
            images: vec![("first".into(), image.clone()), ("second".into(), image)],
            ..Default::default()
        };
        let output = json!({"colossus_image_handles":["first","second"]}).to_string();
        for (count, bytes) in [(1, 256), (2, 255)] {
            let budget = ImageInputBudget {
                remaining_count: count,
                remaining_bytes: bytes,
            };
            assert!(
                progress
                    .select_output(output.clone(), Some(&budget))
                    .is_err()
            );
        }
        let budget = ImageInputBudget {
            remaining_count: 2,
            remaining_bytes: 256,
        };
        assert_eq!(
            progress
                .select_output(output, Some(&budget))
                .unwrap()
                .1
                .len(),
            2
        );
    }
}
