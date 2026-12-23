//! Workspace dependency and experimental-feature boundary checks.

use std::collections::{HashMap, HashSet};
use std::process::Command;

use serde_json::Value;

fn workspace_packages() -> HashMap<String, Value> {
    let output = Command::new(env!("CARGO"))
        .args(["metadata", "--no-deps", "--format-version", "1"])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()
        .expect("run cargo metadata");
    assert!(output.status.success(), "cargo metadata failed");
    let metadata: Value = serde_json::from_slice(&output.stdout).expect("valid cargo metadata");
    metadata["packages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|package| {
            (
                package["name"].as_str().unwrap().to_string(),
                package.clone(),
            )
        })
        .collect()
}

fn dependency_names(package: &Value) -> Vec<&str> {
    package["dependencies"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|dependency| dependency["name"].as_str())
        .collect()
}

#[test]
fn workspace_packages_explain_their_responsibilities() {
    for (name, package) in workspace_packages() {
        let description = package["description"].as_str().unwrap_or_default();
        assert!(
            description.trim().len() >= 12,
            "{name} needs a meaningful Cargo description"
        );
    }
}

#[test]
fn backend_and_plugin_contracts_do_not_depend_on_desktop_ui() {
    let packages = workspace_packages();
    for name in [
        "podscope-settings",
        "podscope-kube",
        "podscope-integrations",
        "podscope-observability",
        "podscope-ai",
        "podscope-tools",
        "podscope-plugin-api",
        "podscope-plugin-host",
    ] {
        let package = packages.get(name).expect("expected workspace package");
        assert!(
            !dependency_names(package).contains(&"dioxus"),
            "{name} must not directly depend on desktop UI"
        );
    }
    let tools = dependency_names(packages.get("podscope-tools").unwrap());
    assert!(
        !tools.contains(&"podscope-ai"),
        "read-only tools and MCP must not depend on AI provider code"
    );
    let api = dependency_names(packages.get("podscope-plugin-api").unwrap());
    for forbidden in ["kube", "k8s-openapi", "dioxus", "wasmtime", "reqwest"] {
        assert!(
            !api.contains(&forbidden),
            "plugin contracts must remain data-only: {forbidden}"
        );
    }
}

#[test]
fn desktop_does_not_transitively_enable_experimental_plugin_execution() {
    let packages = workspace_packages();
    let mut pending = vec!["podscope".to_string()];
    let mut seen = HashSet::new();
    while let Some(name) = pending.pop() {
        if !seen.insert(name.clone()) {
            continue;
        }
        if let Some(package) = packages.get(&name) {
            for dependency in dependency_names(package) {
                if packages.contains_key(dependency) {
                    pending.push(dependency.to_string());
                }
            }
        }
    }
    for forbidden in [
        "podscope-plugin-host",
        "podscope-plugin-worker",
        "podscope-plugin-sdk",
        "podscope-marketplace",
    ] {
        assert!(
            !seen.contains(forbidden),
            "desktop must not enable experimental {forbidden} before its safety gate"
        );
    }
}
