//! Draft, data-only plugin contracts. Not a stable external API yet.
//!
//! Validation is necessary but does not grant capabilities. A host must
//! authenticate the actual worker and check the current grant for every call.

use std::collections::HashSet;

use semver::Version;
use serde::{Deserialize, Serialize};

pub const MAX_MANIFEST_BYTES: usize = 64 * 1024;
pub const MAX_UI_BYTES: usize = 256 * 1024;
/// Hard limits for the experimental one-shot worker protocol.
pub const MAX_COMPONENT_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_WORKER_RESPONSE_BYTES: usize = MAX_UI_BYTES + 1024;
const MAX_PERMISSIONS: usize = 64;
const MAX_NAMESPACES: usize = 32;
const MAX_CONTRIBUTIONS: usize = 64;
const MAX_UI_COMPONENTS: usize = 128;
const MAX_TEXT_BYTES: usize = 4096;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub id: String,
    pub publisher: String,
    pub name: String,
    pub description: String,
    pub version: String,
    pub api: ApiRange,
    pub permissions: Vec<Permission>,
    pub contributions: Vec<Contribution>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApiRange {
    pub min: String,
    pub max: String,
}

/// The initial contract permits only explicit resource reads. A host must
/// additionally enforce namespace scope, response filtering and Kubernetes RBAC.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case", deny_unknown_fields)]
pub enum Permission {
    ReadResource {
        /// Empty for the Kubernetes core API group.
        group: String,
        /// Exact resource plural, never a wildcard or subresource.
        resource: String,
        scope: ResourceScope,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case", deny_unknown_fields)]
pub enum ResourceScope {
    Cluster,
    Namespaces { names: Vec<String> },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Contribution {
    pub id: String,
    pub title: String,
    pub kind: ContributionKind,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ContributionKind {
    Page,
    Command,
    ResourceDetail,
}

/// Parse a bounded manifest and validate it for the host API version.
pub fn parse_manifest(bytes: &[u8], host_api: &Version) -> Result<Manifest, String> {
    if bytes.len() > MAX_MANIFEST_BYTES {
        return Err("Manifest exceeds the size limit.".into());
    }
    let manifest: Manifest =
        serde_json::from_slice(bytes).map_err(|error| format!("Invalid manifest: {error}"))?;
    manifest.validate(host_api)?;
    Ok(manifest)
}

fn simple_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 63
        && value
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
        && value.as_bytes()[0].is_ascii_alphanumeric()
        && value.as_bytes()[value.len() - 1].is_ascii_alphanumeric()
}

fn group_id(value: &str) -> bool {
    value.is_empty() || (value.len() <= 253 && value.split('.').all(simple_id))
}

fn bounded_text(value: &str, max: usize) -> bool {
    !value.trim().is_empty() && value.len() <= max && !value.chars().any(|c| c.is_control())
}

impl Manifest {
    pub fn validate(&self, host_api: &Version) -> Result<(), String> {
        if matches!(self.publisher.as_str(), "builtin" | "podscope")
            || !simple_id(&self.publisher)
            || !self
                .id
                .strip_prefix(&format!("{}.", self.publisher))
                .is_some_and(simple_id)
        {
            return Err("Plugin ID must be publisher.name using lowercase identifiers.".into());
        }
        if !bounded_text(&self.name, 120) || !bounded_text(&self.description, 1000) {
            return Err("Plugin name or description is empty or too long.".into());
        }
        Version::parse(&self.version).map_err(|_| "Invalid plugin version.")?;
        let min = Version::parse(&self.api.min).map_err(|_| "Invalid minimum API version.")?;
        let max = Version::parse(&self.api.max).map_err(|_| "Invalid maximum API version.")?;
        if min > max || host_api < &min || host_api > &max {
            return Err("Plugin is incompatible with this host API version.".into());
        }
        if self.permissions.len() > MAX_PERMISSIONS || self.contributions.len() > MAX_CONTRIBUTIONS
        {
            return Err("Too many permissions or contributions.".into());
        }
        let mut permissions = HashSet::new();
        for permission in &self.permissions {
            if !permissions.insert(permission) {
                return Err("Duplicate permission.".into());
            }
            match permission {
                Permission::ReadResource {
                    group,
                    resource,
                    scope,
                } => {
                    if !group_id(group) || !simple_id(resource) || resource == "secrets" {
                        return Err("Invalid or forbidden resource permission.".into());
                    }
                    if let ResourceScope::Namespaces { names } = scope {
                        if names.is_empty()
                            || names.len() > MAX_NAMESPACES
                            || names.iter().any(|name| !simple_id(name))
                            || names.iter().collect::<HashSet<_>>().len() != names.len()
                        {
                            return Err("Invalid namespace scope.".into());
                        }
                    }
                }
            }
        }
        let mut ids = HashSet::new();
        for contribution in &self.contributions {
            if !simple_id(&contribution.id)
                || !bounded_text(&contribution.title, 120)
                || !ids.insert(&contribution.id)
            {
                return Err("Invalid or duplicate contribution.".into());
            }
        }
        Ok(())
    }
}

/// Flat declarative UI: no raw HTML, scripts or embedded arbitrary URLs.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UiDocument {
    pub components: Vec<UiComponent>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case", deny_unknown_fields)]
pub enum UiComponent {
    Text {
        text: String,
    },
    Status {
        label: String,
        level: StatusLevel,
    },
    Button {
        id: String,
        label: String,
    },
    Table {
        columns: Vec<String>,
        rows: Vec<Vec<String>>,
    },
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum StatusLevel {
    Neutral,
    Success,
    Warning,
    Error,
}

pub fn parse_ui(bytes: &[u8]) -> Result<UiDocument, String> {
    if bytes.len() > MAX_UI_BYTES {
        return Err("UI document exceeds the size limit.".into());
    }
    let document: UiDocument =
        serde_json::from_slice(bytes).map_err(|error| format!("Invalid UI document: {error}"))?;
    document.validate()?;
    Ok(document)
}

impl UiDocument {
    pub fn validate(&self) -> Result<(), String> {
        if self.components.len() > MAX_UI_COMPONENTS {
            return Err("Too many UI components.".into());
        }
        let mut button_ids = HashSet::new();
        let mut content_bytes = 0usize;
        for component in &self.components {
            match component {
                UiComponent::Text { text } if text.len() <= MAX_TEXT_BYTES => {}
                UiComponent::Status { label, .. } if bounded_text(label, 120) => {}
                UiComponent::Button { id, label }
                    if simple_id(id) && bounded_text(label, 120) && button_ids.insert(id) => {}
                UiComponent::Table { columns, rows }
                    if !columns.is_empty()
                        && columns.len() <= 20
                        && rows.len() <= 100
                        && columns.iter().all(|column| bounded_text(column, 120))
                        && rows.iter().all(|row| {
                            row.len() == columns.len()
                                && row.iter().all(|cell| cell.len() <= MAX_TEXT_BYTES)
                        }) => {}
                _ => return Err("Invalid or oversized UI component.".into()),
            }
            let added = match component {
                UiComponent::Text { text } => text.len(),
                UiComponent::Status { label, .. } => label.len(),
                UiComponent::Button { id, label } => id.len() + label.len(),
                UiComponent::Table { columns, rows } => {
                    columns.iter().map(String::len).sum::<usize>()
                        + rows
                            .iter()
                            .flat_map(|row| row.iter())
                            .map(String::len)
                            .sum::<usize>()
                }
            };
            content_bytes = content_bytes.saturating_add(added);
            if content_bytes > MAX_UI_BYTES {
                return Err("UI content exceeds the size limit.".into());
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn manifest() -> serde_json::Value {
        json!({
            "id": "example.cluster-view", "publisher": "example",
            "name": "Cluster View", "description": "Read-only dashboard",
            "version": "1.2.3", "api": {"min": "0.1.0", "max": "0.2.0"},
            "permissions": [{"type": "read-resource", "group": "", "resource": "pods",
                "scope": {"type": "namespaces", "names": ["default"]}}],
            "contributions": [{"id": "overview", "title": "Overview", "kind": "page"}]
        })
    }

    fn parse(value: &serde_json::Value) -> Result<Manifest, String> {
        parse_manifest(&serde_json::to_vec(value).unwrap(), &Version::new(0, 1, 0))
    }

    #[test]
    fn accepts_explicit_scoped_read_only_manifest() {
        let value = parse(&manifest()).unwrap();
        assert_eq!(value.id, "example.cluster-view");
        assert_eq!(value.permissions.len(), 1);
    }

    #[test]
    fn rejects_forbidden_or_ambiguous_permissions() {
        for resource in ["secrets", "pods/status", "*", "Pods"] {
            let mut value = manifest();
            value["permissions"][0]["resource"] = json!(resource);
            assert!(parse(&value).is_err(), "{resource}");
        }
        let mut value = manifest();
        value["permissions"][0]["scope"]["names"] = json!(["*"]);
        assert!(parse(&value).is_err());
        value["permissions"] = json!([{"type": "network", "host": "example.com"}]);
        assert!(parse(&value).is_err());
    }

    #[test]
    fn rejects_reserved_publishers_and_unknown_fields() {
        let mut value = manifest();
        value["publisher"] = json!("builtin");
        value["id"] = json!("builtin.viewer");
        assert!(parse(&value).is_err());
        value["publisher"] = json!("podscope");
        value["id"] = json!("podscope.viewer");
        assert!(parse(&value).is_err());
        let mut value = manifest();
        value["permissions"][0]["extra"] = json!("unexpected");
        assert!(parse(&value).is_err());
    }

    #[test]
    fn rejects_incompatible_duplicate_and_oversized_manifests() {
        let mut value = manifest();
        value["api"]["min"] = json!("0.2.0");
        assert!(parse(&value).is_err());
        let mut value = manifest();
        value["contributions"] = json!([
            {"id":"overview", "title":"One", "kind":"page"},
            {"id":"overview", "title":"Two", "kind":"command"}
        ]);
        assert!(parse(&value).is_err());
        assert!(
            parse_manifest(&vec![b' '; MAX_MANIFEST_BYTES + 1], &Version::new(0, 1, 0)).is_err()
        );
    }

    #[test]
    fn validates_bounded_declarative_ui() {
        let good = json!({"components": [
            {"type":"text", "text":"<script>untrusted text</script>"},
            {"type":"button", "id":"refresh", "label":"Refresh"},
            {"type":"table", "columns":["Name"], "rows":[["pod"]]}
        ]});
        assert!(parse_ui(&serde_json::to_vec(&good).unwrap()).is_ok());
        let bad = json!({"components": [{"type":"html", "html":"<script/>"}]});
        assert!(parse_ui(&serde_json::to_vec(&bad).unwrap()).is_err());
        let bad_table =
            json!({"components": [{"type":"table", "columns":["Name"], "rows":[["a", "b"]]}]});
        assert!(parse_ui(&serde_json::to_vec(&bad_table).unwrap()).is_err());
        assert!(parse_ui(&vec![b' '; MAX_UI_BYTES + 1]).is_err());
        let oversized = UiDocument {
            components: (0..100)
                .map(|_| UiComponent::Text {
                    text: "x".repeat(MAX_TEXT_BYTES),
                })
                .collect(),
        };
        assert!(oversized.validate().is_err());
    }
}
