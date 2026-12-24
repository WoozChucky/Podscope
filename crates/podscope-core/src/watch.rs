//! Desktop adapter from navigator pages to resource watches.

use anyhow::Result;
use kube::Client;

use crate::page::Page;
use crate::rows::RowView;

pub use podscope_kube::watch::{RowDelta, WatchDenied};

pub fn apply_delta(rows: &mut Vec<RowView>, page: &Page, delta: RowDelta) {
    if let Some(kind) = page.resource_kind() {
        podscope_kube::watch::apply_delta(rows, &kind, delta);
    }
}

pub async fn watch_page(
    client: &Client,
    page: &Page,
    discovery: &podscope_kube::discovery::DiscoveryCache,
    on_delta: impl FnMut(RowDelta),
) -> Result<()> {
    match page.resource_kind() {
        Some(kind) => podscope_kube::watch::watch_page(client, &kind, discovery, on_delta).await,
        None => Ok(()),
    }
}
