//! The part of the Overview about CPU, memory and pods: how much was in use
//! over time, and how much of what the nodes offer is used and reserved.

use dioxus::prelude::*;
use podscope_core::capacity_view::{
    Bar, CapacityMessage as M, CapacityView, Mark, ResourceBars, TimeChart, Tone, UsageHistory,
    OVERCOMMITTED, RANGES,
};

use crate::ui::loading::LoadingIndicator;

#[component]
pub fn CapacitySection(view: CapacityView, send: Callback<M>) -> Element {
    let hovered = use_signal(|| None::<i64>);
    let chosen = &view.chosen;
    // Without a source there is nothing to draw, now or later.
    let no_source = match &view.history {
        UsageHistory::NoSource(text) => Some(text.clone()),
        _ => None,
    };
    let has_source = no_source.is_none();
    rsx! {
        div { class: "ov-section-title", "Usage and capacity" }
        if let Some(text) = no_source {
            div { class: "cap-note cap-no-source", "{text}" }
        } else {
            div { class: "cap-filters",
                if view.has_ranges {
                    select {
                        class: "ctx-select",
                        aria_label: "Time range",
                        onchange: move |ev| {
                            if let Ok(seconds) = ev.value().parse() {
                                send.call(M::Range(seconds));
                            }
                        },
                        for (seconds, label) in RANGES {
                            option { key: "{seconds}", value: "{seconds}", selected: seconds == view.range, "{label}" }
                        }
                    }
                }
                if view.nodes.len() > 1 {
                    select {
                        class: "ctx-select",
                        aria_label: "Nodes",
                        onchange: move |ev| send.call(M::Scope(ev.value())),
                        for (value, label) in &view.groups {
                            option { key: "{value}", value: *value, selected: chosen == value, "{label}" }
                        }
                        optgroup { label: "One node",
                            for node in &view.nodes {
                                option { key: "{node}", value: "{node}", selected: chosen == node, "{node}" }
                            }
                        }
                    }
                }
                span { class: "cap-source", "{view.source_text}" }
            }
        }
        div { class: "cap-cards",
            if has_source {
                div { class: if view.is_outdated { "overview-card cap-loading" } else { "overview-card" },
                    h3 { "Usage over time" }
                    if let Some(error) = &view.history_error {
                        div { class: "cap-note", role: "status", "{error}" }
                    }
                    match view.history {
                        UsageHistory::NoSource(_) | UsageHistory::Unknown => rsx! {},
                        UsageHistory::Charts(charts) => rsx! {
                            for chart in charts {
                                UsageChart { key: "{chart.label}", chart, hovered }
                            }
                        },
                        UsageHistory::Loading(text) => rsx! {
                            LoadingIndicator { message: text.to_string() }
                        },
                    }
                }
            }
            div { class: "overview-card",
                h3 { "Share of what the nodes offer" }
                for (label, bars) in view.resources {
                    Resource { key: "{label}", label, bars }
                }
                div { class: "cap-resource",
                    div { class: "cap-head",
                        span { class: "cap-name", "Pods" }
                        span { class: "cap-total", "of {view.pods_total}" }
                    }
                    Meter { bar: view.pods }
                }
                if let Some(missing) = &view.missing {
                    div { class: "cap-note", "{missing}" }
                }
                if let Some(error) = &view.no_usage {
                    div { class: "cap-note", "{error}" }
                }
            }
        }
    }
}

// --------------------------------------------------------------- bars ---

#[component]
fn Resource(label: &'static str, bars: ResourceBars) -> Element {
    rsx! {
        div { class: "cap-resource",
            div { class: "cap-head",
                span { class: "cap-name", "{label}" }
                span {
                    class: "cap-total",
                    title: "{bars.total_hint}",
                    "of {bars.total}"
                }
                if let Some(risk) = bars.overcommitted {
                    span {
                        class: "cap-flag",
                        title: "{risk}",
                        "{OVERCOMMITTED}"
                    }
                }
            }
            Meter { bar: bars.used }
            Meter { bar: bars.requested }
            Meter { bar: bars.limits }
        }
    }
}

fn tone_class(tone: Tone) -> &'static str {
    match tone {
        Tone::Normal => "",
        Tone::Warning => "warning",
        Tone::Error => "error",
        Tone::Over => "over",
    }
}

/// One bar. What goes beyond the whole is said by the number and a broken end.
#[component]
fn Meter(bar: Bar) -> Element {
    let width = bar.fill() * 100.0;
    let percent = bar.percent();
    let tone = tone_class(bar.tone);
    rsx! {
        div { class: "cap-meter", title: "{bar.hint}",
            span { class: "cap-label", "{bar.label}" }
            span { class: "cap-track", "aria-hidden": "true",
                if width > 0.0 {
                    span { class: "cap-fill {tone}", style: "width: {width:.2}%;" }
                }
            }
            span { class: "cap-value", "{bar.text}" }
            span { class: "cap-percent", "{percent}" }
        }
    }
}

// -------------------------------------------------------------- chart ---

#[component]
fn UsageChart(
    chart: TimeChart,
    /// The moment under the pointer, the same in all charts.
    hovered: Signal<Option<i64>>,
) -> Element {
    let (label, plot) = (chart.label, &chart.plot);
    if let Some(note) = chart.note() {
        return rsx! {
            div { class: "cap-chart",
                div { class: "cap-chart-head", span { class: "cap-name", "{label}" } }
                div { class: "cap-note", "{note}" }
            }
        };
    }
    let as_text = |run: &[(f64, f64)]| {
        let points = run.iter().map(|(x, y)| format!("{x:.2},{y:.2}"));
        points.collect::<Vec<_>>().join(" ")
    };
    let lines: Vec<(String, String)> = plot
        .runs
        .iter()
        .map(|run| {
            let line = as_text(run);
            let (from, to) = (run[0].0, run[run.len() - 1].0);
            (format!("{from:.2},100 {line} {to:.2},100"), line)
        })
        .collect();
    let marked = hovered().and_then(|at| chart.mark(at));
    let marked = marked.map(|Mark { x, y, value, time }| {
        let side = if x > 50.0 { "left" } else { "right" };
        (x, y, side, value, time)
    });
    let width = chart.spot_width();
    let keyed = chart.clone();
    rsx! {
        div { class: "cap-chart",
            div { class: "cap-chart-head",
                span { class: "cap-name", "{label}" }
                if let Some(last) = &plot.last {
                    span { class: "cap-total", "{last}" }
                }
            }
            div {
                class: "cap-plot",
                tabindex: "0",
                role: "img",
                aria_label: "{plot.summary}",
                onmouseleave: move |_| hovered.set(None),
                onblur: move |_| hovered.set(None),
                onkeydown: move |ev: KeyboardEvent| {
                    if let Some(to) = keyed.moved(hovered(), &ev.key()) {
                        ev.prevent_default();
                        hovered.set(to);
                    }
                },
                for tick in &plot.ticks {
                    div {
                        key: "{tick.value}",
                        class: "cap-grid",
                        style: "top: {tick.y:.2}%;",
                        span { "{tick.label}" }
                    }
                }
                svg { view_box: "0 0 100 100", preserve_aspect_ratio: "none",
                    for (area, line) in lines {
                        polygon { points: "{area}" }
                        polyline { points: "{line}", vector_effect: "non-scaling-stroke" }
                    }
                }
                for (at, x) in chart.spots() {
                    div {
                        key: "{at}",
                        class: "cap-spot",
                        style: "left: {x - width / 2.0:.3}%; width: {width:.3}%;",
                        onmouseenter: move |_| hovered.set(Some(at)),
                    }
                }
                if let Some((x, y, side, value, time)) = marked {
                    div { class: "cap-cursor", style: "left: {x:.2}%;" }
                    div { class: "cap-dot", style: "left: {x:.2}%; top: {y:.2}%;" }
                    div { class: "cap-tip {side}", style: "left: {x:.2}%;",
                        strong { "{value}" }
                        span { "{time}" }
                    }
                }
            }
            div { class: "cap-times", "aria-hidden": "true",
                for (x, text) in chart.frame.ticks() {
                    span { key: "{text}", style: "left: {x:.2}%;", "{text}" }
                }
            }
        }
    }
}
