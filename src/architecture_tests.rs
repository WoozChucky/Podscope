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

/// The packages that `name` needs to build and run, itself included, also
/// through others. Dependencies of tests are left out.
fn all_dependencies(name: &str) -> HashSet<String> {
    let output = Command::new(env!("CARGO"))
        .args(["tree", "--locked", "--prefix", "none", "--format", "{p}"])
        .args(["--edges", "normal,build", "--package", name])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()
        .expect("run cargo tree");
    assert!(output.status.success(), "cargo tree failed for {name}");
    let tree = String::from_utf8(output.stdout).expect("package names are UTF-8");
    let names = tree.lines().filter_map(|line| line.split(' ').next());
    names.map(String::from).collect()
}

fn is_ui_toolkit(package: &str) -> bool {
    ["dioxus", "gpui", "wry", "tao"]
        .iter()
        .any(|toolkit| package.starts_with(toolkit))
}

#[test]
fn only_the_front_ends_depend_on_a_ui_toolkit() {
    for name in [
        "podscope-core",
        "podscope-settings",
        "podscope-kube",
        "podscope-integrations",
        "podscope-observability",
        "podscope-ai",
        "podscope-tools",
        "podscope-plugin-api",
        "podscope-plugin-host",
    ] {
        let toolkit = all_dependencies(name)
            .into_iter()
            .find(|p| is_ui_toolkit(p));
        assert_eq!(toolkit, None, "{name} must not depend on a UI toolkit");
    }
    let web = all_dependencies("podscope-ui-dioxus");
    assert!(
        web.contains("dioxus"),
        "the check must see indirect packages"
    );
    assert!(!web.iter().any(|package| package.starts_with("gpui")));
    let native = all_dependencies("podscope-ui-gpui");
    assert!(native.contains("gpui"));
    let web_only = |package: &&String| is_ui_toolkit(package) && !package.starts_with("gpui");
    assert_eq!(native.iter().find(web_only), None);
    // Releases are built with the default features.
    let app = all_dependencies("podscope");
    assert!(app.contains("podscope-ui-dioxus") && app.contains("podscope-ui-gpui"));
}

#[test]
fn backend_and_plugin_contracts_keep_their_boundaries() {
    let packages = workspace_packages();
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
