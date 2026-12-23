//! Bounded, explicitly unverified catalog metadata for a future marketplace.
//!
//! This crate cannot fetch, install, update, verify signatures or run plugins.
//! A digest supplied by a catalog is not proof of authenticity. A future
//! downloader must authenticate metadata and recheck URLs, DNS and redirects.

use std::collections::HashSet;

use podscope_plugin_api::Manifest;
use semver::Version;
use serde::Deserialize;
use url::Url;

pub const MAX_CATALOG_BYTES: usize = 1024 * 1024;
const MAX_ENTRIES: usize = 1000;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct CatalogDocument {
    schema_version: u32,
    entries: Vec<CatalogEntry>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CatalogEntry {
    pub manifest: Manifest,
    pub artifact: Artifact,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Artifact {
    pub url: String,
    /// A catalog-provided digest, not a publisher signature or trust decision.
    pub sha256: String,
}

/// The only supported trust state until signed metadata is designed and verified.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Trust {
    Unverified,
}

#[derive(Debug)]
pub struct Catalog {
    entries: Vec<CatalogEntry>,
}

impl Catalog {
    pub fn trust(&self) -> Trust {
        Trust::Unverified
    }

    pub fn entries(&self) -> &[CatalogEntry] {
        &self.entries
    }

    /// Case-insensitive text filtering only; catalog text remains untrusted.
    pub fn search(&self, query: &str) -> Vec<&CatalogEntry> {
        if query.len() > 256 {
            return Vec::new();
        }
        let query = query.trim().to_lowercase();
        self.entries
            .iter()
            .filter(|entry| {
                query.is_empty()
                    || entry.manifest.id.to_lowercase().contains(&query)
                    || entry.manifest.name.to_lowercase().contains(&query)
                    || entry.manifest.description.to_lowercase().contains(&query)
            })
            .collect()
    }
}

impl CatalogEntry {
    /// A compatibility check only. It does not authenticate or approve a plugin.
    pub fn compatible_with(&self, host_api: &Version) -> bool {
        self.manifest.validate(host_api).is_ok()
    }
}

/// Parse an untrusted JSON catalog with strict size and shape limits.
pub fn parse_unverified_catalog(bytes: &[u8]) -> Result<Catalog, String> {
    if bytes.len() > MAX_CATALOG_BYTES {
        return Err("Catalog exceeds the size limit.".into());
    }
    let document: CatalogDocument =
        serde_json::from_slice(bytes).map_err(|error| format!("Invalid catalog: {error}"))?;
    if document.schema_version != 1 || document.entries.len() > MAX_ENTRIES {
        return Err("Unsupported catalog version or too many entries.".into());
    }
    let mut ids = HashSet::new();
    for entry in &document.entries {
        let min = Version::parse(&entry.manifest.api.min)
            .map_err(|_| "Invalid plugin minimum API version.")?;
        entry
            .manifest
            .validate(&min)
            .map_err(|error| format!("Invalid catalog manifest: {error}"))?;
        if !ids.insert(&entry.manifest.id) {
            return Err("Duplicate plugin ID in catalog.".into());
        }
        if entry.artifact.sha256.len() != 64
            || !entry
                .artifact
                .sha256
                .bytes()
                .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
        {
            return Err("Invalid artifact digest.".into());
        }
        let url = Url::parse(&entry.artifact.url).map_err(|_| "Invalid artifact URL.")?;
        if url.scheme() != "https"
            || url.host_str().is_none()
            || !url.username().is_empty()
            || url.password().is_some()
            || url.fragment().is_some()
            || url.port().is_some_and(|port| port != 443)
        {
            return Err("Artifact URL must be a plain HTTPS URL on port 443.".into());
        }
    }
    Ok(Catalog {
        entries: document.entries,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn entry() -> serde_json::Value {
        json!({
            "manifest": {
                "id":"example.viewer", "publisher":"example", "name":"Viewer",
                "description":"Read-only dashboard", "version":"1.0.0",
                "api":{"min":"0.1.0", "max":"0.2.0"},
                "permissions":[], "contributions":[]
            },
            "artifact":{"url":"https://plugins.example.com/viewer.wasm", "sha256":"a".repeat(64)}
        })
    }

    fn parse(value: &serde_json::Value) -> Result<Catalog, String> {
        parse_unverified_catalog(&serde_json::to_vec(value).unwrap())
    }

    #[test]
    fn catalog_is_unverified_and_compatibility_does_not_imply_trust() {
        let catalog = parse(&json!({"schema_version":1, "entries":[entry()]})).unwrap();
        assert_eq!(catalog.trust(), Trust::Unverified);
        assert_eq!(catalog.search("VIEW").len(), 1);
        assert!(catalog.search(&"x".repeat(257)).is_empty());
        assert!(catalog.entries()[0].compatible_with(&Version::new(0, 1, 0)));
        assert!(!catalog.entries()[0].compatible_with(&Version::new(0, 3, 0)));
    }

    #[test]
    fn rejects_unknown_schema_and_invalid_manifest() {
        assert!(parse(&json!({"schema_version":2, "entries":[]})).is_err());
        let mut item = entry();
        item["manifest"]["publisher"] = json!("builtin");
        item["manifest"]["id"] = json!("builtin.viewer");
        assert!(parse(&json!({"schema_version":1, "entries":[item]})).is_err());
        let mut item = entry();
        item["manifest"]["permissions"] = json!([{"type":"network", "host":"example.com"}]);
        assert!(parse(&json!({"schema_version":1, "entries":[item]})).is_err());
    }

    #[test]
    fn rejects_invalid_urls_digests_duplicates_and_oversized_input() {
        for url in [
            "http://example.com/a",
            "https://user@example.com/a",
            "https://example.com:8443/a",
            "https://example.com/a#fragment",
        ] {
            let mut item = entry();
            item["artifact"]["url"] = json!(url);
            assert!(
                parse(&json!({"schema_version":1, "entries":[item]})).is_err(),
                "{url}"
            );
        }
        let mut item = entry();
        item["artifact"]["sha256"] = json!("invalid");
        assert!(parse(&json!({"schema_version":1, "entries":[item]})).is_err());
        assert!(parse(&json!({"schema_version":1, "entries":[entry(), entry()]})).is_err());
        assert!(parse_unverified_catalog(&vec![b' '; MAX_CATALOG_BYTES + 1]).is_err());
    }
}
