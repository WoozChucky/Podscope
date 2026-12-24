//! Metrics page: current CPU/memory usage per node and pod (metrics.k8s.io),
//! with sparkline history sampled client-side while the page is open.

use dioxus::prelude::*;
use podscope_core::charts::{sparkline_heights, UsageRow};
use podscope_core::metrics_page::{
    MetricsMessage, MetricsPage as Page, UsageTable, HINT, SOURCE_TEXT,
};

use crate::k8s::ClusterConn;
use crate::metrics;
use crate::part::use_part;
use crate::ui::loading::LoadingIndicator;

#[component]
pub fn MetricsPage(conn: ClusterConn, ns_filter: Vec<String>) -> Element {
    let page = use_part(
        || Page::new(conn.client.clone(), ns_filter.clone()),
        |_, ()| {},
    );
    use_effect(use_reactive((&ns_filter,), move |(namespaces,)| {
        page.send(MetricsMessage::Namespaces(namespaces));
    }));
    let state = page.read();
    if let Some((text, hint)) = state.nothing_text() {
        return rsx! {
            div { class: "page",
                div { class: "page-toolbar", h2 { "Metrics" } }
                div { class: "page-placeholder",
                    div { class: "placeholder-icon", "∿" }
                    div { "{text}" }
                    div { class: "dim", "{hint}" }
                }
            }
        };
    }
    rsx! {
        div { class: "page",
            div { class: "page-toolbar",
                h2 { "Metrics" }
                div { class: "toolbar-spacer" }
                span { class: "toolbar-meta dim", "{SOURCE_TEXT}" }
            }
            div { class: "page-body",
                div { class: "dim node-resource-hint", "{HINT}" }
                {usage_table(&state, state.nodes())}
                {usage_table(&state, state.pods())}
            }
        }
    }
}

fn usage_table(page: &Page, table: UsageTable) -> Element {
    rsx! {
        div { class: "ov-section-title", "{table.title}" }
        if let Some(note) = &table.note {
            div { class: error_class(note.is_error), "{note.text}" }
        } else if let Some(text) = table.loading {
            LoadingIndicator { message: text.to_string() }
        }
        table { class: "res-table",
            thead {
                tr {
                    for column in table.columns {
                        th { "{column}" }
                    }
                }
            }
            tbody {
                {table.rows.iter().map(|row| metric_row(page, row))}
            }
        }
        if let Some(text) = table.empty {
            div { class: "page-placeholder",
                div { class: "placeholder-icon", "∿" }
                div { "{text}" }
            }
        }
    }
}

/// Red is for errors only.
fn error_class(is_error: bool) -> &'static str {
    if is_error {
        "page-error"
    } else {
        "dim node-resource-hint"
    }
}

/// One node/pod row: identity, current usage and the two sparklines.
fn metric_row(page: &Page, r: &UsageRow) -> Element {
    let key = r.key.clone();
    let ns = r.namespace.clone();
    let name = r.name.clone();
    let cpu = metrics::fmt_cpu(r.usage.cpu_cores);
    let mem = metrics::fmt_mem(r.usage.mem_bytes);
    let (cpu_series, mem_series) = page.trends(r);
    rsx! {
        tr {
            key: "{key}",
            if !ns.is_empty() {
                td { span { class: "dim", "{ns}" } }
            }
            td { "{name}" }
            td { "{cpu}" }
            td { "{mem}" }
            td { {sparkline(&cpu_series, "var(--accent)")} }
            td { {sparkline(&mem_series, "var(--ok)")} }
        }
    }
}

/// Tiny inline SVG line chart, normalized to its own series maximum.
pub(crate) fn sparkline(samples: &[f64], color: &str) -> Element {
    const W: f64 = 120.0;
    const H: f64 = 26.0;
    let Some(heights) = sparkline_heights(samples) else {
        return rsx! { span { class: "dim", title: "Waiting for another sample", "—" } };
    };
    let step = W / (heights.len() as f64 - 1.0);
    let points = heights
        .iter()
        .enumerate()
        .map(|(i, height)| {
            let y = H - 1.0 - height * (H - 2.0);
            format!("{:.1},{:.1}", i as f64 * step, y)
        })
        .collect::<Vec<_>>()
        .join(" ");
    rsx! {
        svg { class: "spark", view_box: "0 0 120 26",
            // Stretched charts (drawer Metrics tab) need non-uniform scaling.
            preserve_aspect_ratio: "none",
            polyline {
                points: "{points}",
                stroke: "{color}",
                fill: "none",
                stroke_width: 1.5
            }
        }
    }
}
