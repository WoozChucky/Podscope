//! Desktop adapter from navigator pages to Kubernetes resource services.

use anyhow::Result;
use kube::Client;

use crate::page::Page;

pub use podscope_kube::rows::*;

pub fn kind_spec(page: &Page, discovery: &podscope_kube::discovery::DiscoveryCache) -> KindSpec {
    match page.resource_kind() {
        Some(kind) => podscope_kube::rows::kind_spec(&kind, discovery),
        None => KindSpec {
            title: "Resources".to_string(),
            namespaced: true,
            columns: vec!["Age".to_string()],
        },
    }
}

pub async fn fetch_rows(
    client: &Client,
    page: &Page,
    discovery: &podscope_kube::discovery::DiscoveryCache,
) -> Result<Vec<RowView>> {
    match page.resource_kind() {
        Some(kind) => podscope_kube::rows::fetch_rows(client, &kind, discovery).await,
        None => Ok(Vec::new()),
    }
}

pub async fn count_kinds(client: &Client) -> Vec<(Page, usize)> {
    podscope_kube::rows::count_kinds(client)
        .await
        .into_iter()
        .map(|(kind, count)| (Page::from(kind), count))
        .collect()
}
