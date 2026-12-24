//! Historical pod CPU and memory from Prometheus, independent of metrics-server.

use dioxus::prelude::*;
use podscope_core::object_metrics::ObjectHistory;

use crate::k8s::ClusterConn;
use crate::part::use_part;
use crate::rows::RowView;
use crate::ui::node_metrics::HistoryView;

#[component]
pub fn PodMetricsHistory(conn: ClusterConn, row: RowView) -> Element {
    let history = use_part(
        || ObjectHistory::of_pod(conn.client.clone(), &row),
        |_, ()| {},
    );
    let title = history.read().title();
    rsx! {
        div { class: "drawer-metrics",
            div { class: "drawer-section-title", "{title}" }
            HistoryView { history }
        }
    }
}
