//! Node CPU and memory: current metrics-server samples and, when available,
//! historical node-exporter data queried read-only through Prometheus.

use dioxus::prelude::*;
use podscope_core::object_metrics::{
    HistoryChart, LineColor, NodeUsage, NodeUsageNow, NodeUsageView, ObjectHistory,
};
use serde_json::Value;

use crate::k8s::ClusterConn;
use crate::part::{use_part, Part};
use crate::ui::loading::{LoadingIndicator, NoNumbers};

fn css_color(color: LineColor) -> &'static str {
    match color {
        LineColor::Accent => "var(--accent)",
        LineColor::Green => "var(--ok)",
        LineColor::Purple => "#c93dce",
    }
}

#[component]
fn HistoryLine(chart: HistoryChart) -> Element {
    let label = chart.label;
    let color = css_color(chart.color);
    let segments: Vec<String> = chart
        .segments
        .iter()
        .map(|segment| {
            let points = segment
                .iter()
                .map(|(x, y)| format!("{:.1},{:.1}", x * 400.0, 100.0 - y * 95.0));
            points.collect::<Vec<_>>().join(" ")
        })
        .collect();
    rsx! {
        div { class: "node-history-chart",
            div { class: "metric-head", span { class: "metric-label", "{label}" } if let Some(last) = &chart.last { span { class: "metric-ref", "Last: {last}" } } }
            if segments.is_empty() {
                div { class: "dim", "{HistoryChart::EMPTY}" }
            } else {
                svg { view_box: "0 0 400 100", preserve_aspect_ratio: "none", role: "img", "aria-label": "{label} history, last hour",
                    line { x1: "0", y1: "99", x2: "400", y2: "99", stroke: "var(--border-faint)", stroke_width: "1" }
                    for segment in segments {
                        polyline { points: "{segment}", stroke: "{color}", fill: "none", stroke_width: "2", vector_effect: "non-scaling-stroke" }
                    }
                }
                div { class: "node-history-axis", span { "Range start" } span { "Range end" } }
                div { class: "node-history-axis", span { "Scale: 0" } if let Some(peak) = &chart.peak { span { "Peak: {peak}" } } }
            }
        }
    }
}

/// The last hour of a node or pod, below its title.
#[component]
pub(crate) fn HistoryView(history: Part<ObjectHistory>) -> Element {
    let history = history.read();
    rsx! {
        div { class: "dim node-resource-hint", {history.hint()} }
        if let Some(text) = history.loading_text() {
            LoadingIndicator { message: text.to_string() }
        }
        if let Some(note) = history.note() {
            NoNumbers { note }
        }
        if let Some(hour) = history.hour() {
            for note in hour.notes { div { class: "dim node-resource-hint", "{note}" } }
            for chart in hour.charts { HistoryLine { chart } }
            div { class: "dim node-resource-hint", "{hour.explanation}" }
        }
    }
}

#[component]
pub fn NodeMetrics(conn: ClusterConn, object: Value) -> Element {
    let usage = use_part(|| NodeUsage::new(conn.client.clone(), &object), |_, ()| {});
    let history = use_part(
        || ObjectHistory::of_node(conn.client.clone(), &object),
        |_, ()| {},
    );
    let NodeUsageView { note, usage } = usage.read().view(&object);
    let title = history.read().title();
    rsx! {
        div { class: "drawer-metrics",
            div { class: "drawer-section-title", "{NodeUsage::TITLE}" }
            div { class: "dim node-resource-hint", "{NodeUsage::HINT}" }
            if let Some(note) = note {
                NoNumbers { note }
            }
            match usage {
                NodeUsageNow::Loading(text) => rsx! {
                    LoadingIndicator { message: text.to_string() }
                },
                NodeUsageNow::Known { amounts, details } => rsx! {
                    div { class: "node-metric-current",
                        for amount in amounts {
                            div { span { class: "dim", "{amount.label}" } strong { "{amount.value}" } if let Some(reference) = &amount.reference { span { class: "dim", "{reference}" } } }
                        }
                    }
                    for detail in details { div { class: "dim node-resource-hint", "{detail}" } }
                },
                NodeUsageNow::Empty(text) => rsx! {
                    div { class: "dim", "{text}" }
                },
                NodeUsageNow::Nothing => rsx! {},
            }
            div { class: "drawer-section-title node-history-title", "{title}" }
            HistoryView { history }
        }
    }
}
