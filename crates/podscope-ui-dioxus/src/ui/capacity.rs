//! The part of the Overview about CPU, memory and pods: how much was in use
//! over time, and how much of what the nodes offer is used and reserved.

use std::collections::HashMap;

use dioxus::prelude::*;
use podscope_core::capacity_view::{
    is_in, known_scope, latest_usage, load_history, missing_text, no_line_text, no_source_text,
    node_groups, percent, pods_bar, points_of, resource_bars, sample_usage, usage_now, Bar, Mark,
    Source, Tone, Unit, UsagePlot, ALL, HISTORY_EVERY, LIMITS_HINT, RANGES, REQUESTED_HINT,
    SAMPLE_EVERY,
};
use podscope_core::charts::{Frame, HOUR};
use podscope_observability::capacity::{self, NodeCapacity};
use podscope_observability::cluster_history::{History, Points};

use crate::k8s::ClusterConn;
use crate::metrics::Usage;
use crate::ui::loading::LoadingIndicator;

#[component]
pub fn CapacitySection(conn: ClusterConn, nodes: Vec<NodeCapacity>) -> Element {
    let mut scope = use_signal(|| ALL.to_string());
    let mut range = use_signal(|| HOUR);
    let mut usage = use_signal(|| None::<HashMap<String, Usage>>);
    let mut usage_error = use_signal(|| None::<String>);
    let mut history = use_signal(|| None::<(Source, History)>);
    let mut history_error = use_signal(|| None::<String>);
    let mut loading = use_signal(|| true);
    let hovered = use_signal(|| None::<i64>);
    let mut utc_offset = use_signal(|| 0i64);
    use_future(move || async move {
        let minutes = document::eval("return new Date().getTimezoneOffset()").join::<i64>();
        if let Ok(minutes) = minutes.await {
            utc_offset.set(-minutes * 60);
        }
    });

    let targets: Vec<_> = nodes
        .iter()
        .map(|node| (node.name.clone(), node.addresses.clone()))
        .collect();
    let mut current_targets = use_signal(|| targets.clone());
    use_effect(use_reactive!(|targets| current_targets.set(targets)));

    let client = conn.client.clone();
    let cache = conn.cache.clone();
    use_future(move || {
        let (client, cache) = (client.clone(), cache.clone());
        async move {
            loop {
                match sample_usage(&client, &cache).await {
                    Ok((current, samples)) => {
                        let shows_samples = matches!(&*history.peek(), Some((Source::Samples, _)));
                        if shows_samples {
                            history.set(Some((Source::Samples, samples)));
                        }
                        usage.set(Some(current));
                        usage_error.set(None);
                    }
                    Err(e) => usage_error.set(Some(e)),
                }
                tokio::time::sleep(SAMPLE_EVERY).await;
            }
        }
    });

    let client = conn.client.clone();
    let cache = conn.cache.clone();
    // Starts over when another time range is chosen.
    use_resource(move || {
        let (client, cache) = (client.clone(), cache.clone());
        let seconds = range();
        async move {
            loading.set(true);
            loop {
                let targets = current_targets.peek().clone();
                match load_history(&client, &cache, &targets, seconds).await {
                    Ok(found) => {
                        history.set(Some(found));
                        history_error.set(None);
                    }
                    Err(e) => history_error.set(Some(e)),
                }
                loading.set(false);
                tokio::time::sleep(HISTORY_EVERY).await;
            }
        }
    });

    let chosen = known_scope(&nodes, scope());
    let shown: Vec<&NodeCapacity> = nodes.iter().filter(|n| is_in(n, &chosen)).collect();
    let sum = capacity::total(shown.iter().copied());
    let groups = node_groups(&nodes);

    let history = history.read();
    let source = history.as_ref().map(|(source, _)| *source);
    let found = history.as_ref().map(|(_, history)| history);
    let cpu = points_of(found, &shown, |n| &n.cpu);
    let memory = points_of(found, &shown, |n| &n.memory);
    let no_source = source
        .filter(|_| cpu.is_empty() && memory.is_empty())
        .and_then(|source| no_source_text(source, usage_error.read().as_deref()));
    let frame = found.map(|history| Frame::new(history, utc_offset()));

    let usage = usage.read();
    let now = usage.as_ref().and_then(|usage| usage_now(usage, &shown));
    let missing = usage.as_ref().and_then(|usage| missing_text(usage, &shown));
    let (cpu_now, memory_now) = latest_usage(now, &cpu, &memory);
    let no_usage = (cpu_now.is_none() && memory_now.is_none())
        .then(|| usage_error.read().clone())
        .flatten();

    rsx! {
        div { class: "ov-section-title", "Usage and capacity" }
        div { class: "cap-filters",
            if source != Some(Source::Samples) {
                select {
                    class: "ctx-select",
                    aria_label: "Time range",
                    onchange: move |ev| {
                        if let Ok(seconds) = ev.value().parse() {
                            range.set(seconds);
                        }
                    },
                    for (seconds, label) in RANGES {
                        option { key: "{seconds}", value: "{seconds}", selected: seconds == range(), "{label}" }
                    }
                }
            }
            if nodes.len() > 1 {
                select {
                    class: "ctx-select",
                    aria_label: "Nodes",
                    onchange: move |ev| scope.set(ev.value()),
                    for (value, label) in groups {
                        option { key: "{value}", value, selected: chosen == value, "{label}" }
                    }
                    optgroup { label: "One node",
                        for node in &nodes {
                            option { key: "{node.name}", value: "{node.name}", selected: chosen == node.name, "{node.name}" }
                        }
                    }
                }
            }
            span { class: "cap-source",
                if no_source.is_none() {
                    {source.map_or("", Source::text)}
                }
            }
        }
        div { class: "cap-cards",
            div { class: if loading() && frame.is_some() { "overview-card cap-loading" } else { "overview-card" },
                h3 { "Usage over time" }
                if let Some(error) = history_error() {
                    div { class: "cap-note", role: "status", "The history could not be loaded: {error}" }
                }
                if let Some(text) = no_source {
                    div { class: "cap-note", "{text}" }
                } else if let (Some(source), Some(frame)) = (source, frame) {
                    UsageChart { label: "CPU", unit: Unit::Cores, points: cpu, frame, hovered, source }
                    UsageChart { label: "Memory", unit: Unit::Bytes, points: memory, frame, hovered, source }
                } else if loading() {
                    LoadingIndicator { message: "Loading history…".to_string() }
                }
            }
            div { class: "overview-card",
                h3 { "Share of what the nodes offer" }
                Resource {
                    label: "CPU",
                    unit: Unit::Cores,
                    used: cpu_now,
                    requested: sum.requests.cpu,
                    limits: sum.limits.cpu,
                    allocatable: sum.allocatable.cpu,
                    capacity: sum.capacity.cpu,
                }
                Resource {
                    label: "Memory",
                    unit: Unit::Bytes,
                    used: memory_now,
                    requested: sum.requests.memory,
                    limits: sum.limits.memory,
                    allocatable: sum.allocatable.memory,
                    capacity: sum.capacity.memory,
                }
                div { class: "cap-resource",
                    div { class: "cap-head",
                        span { class: "cap-name", "Pods" }
                        span { class: "cap-total", "of {sum.allocatable.pods}" }
                    }
                    Meter {
                        label: "Scheduled",
                        hint: "Pods on these nodes that have not finished",
                        bar: pods_bar(sum.requests.pods, sum.allocatable.pods),
                    }
                }
                if let Some(missing) = missing {
                    div { class: "cap-note", "{missing}" }
                }
                if let Some(error) = no_usage {
                    div { class: "cap-note", "Current usage is not available: {error}" }
                }
            }
        }
    }
}

// --------------------------------------------------------------- bars ---

#[component]
fn Resource(
    label: &'static str,
    unit: Unit,
    used: Option<f64>,
    requested: f64,
    limits: f64,
    allocatable: f64,
    capacity: f64,
) -> Element {
    let bars = resource_bars(unit, used, requested, limits, allocatable, capacity);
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
                        "⚠ Overcommitted"
                    }
                }
            }
            Meter { label: "In use", hint: "What the nodes use now", bar: bars.used }
            Meter { label: "Requested", hint: REQUESTED_HINT, bar: bars.requested }
            Meter { label: "Limits", hint: LIMITS_HINT, bar: bars.limits }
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
fn Meter(label: &'static str, hint: &'static str, bar: Bar) -> Element {
    let width = bar.share.unwrap_or_default().clamp(0.0, 1.0) * 100.0;
    let percent = bar.share.map(percent).unwrap_or_default();
    let tone = tone_class(bar.tone);
    rsx! {
        div { class: "cap-meter", title: "{hint}",
            span { class: "cap-label", "{label}" }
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
    label: &'static str,
    unit: Unit,
    points: Points,
    frame: Frame,
    /// The moment under the pointer, the same in all charts.
    hovered: Signal<Option<i64>>,
    source: Source,
) -> Element {
    let plot = UsagePlot::new(label, unit, &points, &frame);
    if plot.runs.is_empty() {
        let note = no_line_text(source);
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
    let marked = hovered().and_then(|at| plot.mark(unit, &points, &frame, at));
    let marked = marked.map(|Mark { x, y, value, time }| {
        let side = if x > 50.0 { "left" } else { "right" };
        (x, y, side, value, time)
    });
    let width = 100.0 * frame.step as f64 / (frame.end - frame.start).max(1) as f64;
    let spots: Vec<(i64, f64)> = points.iter().map(|p| (p.0, frame.x(p.0))).collect();
    let keyed = points.clone();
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
                    if let Some(to) = frame.moved(&keyed, hovered(), &ev.key()) {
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
                for (at, x) in spots {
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
                for (x, text) in frame.ticks() {
                    span { key: "{text}", style: "left: {x:.2}%;", "{text}" }
                }
            }
        }
    }
}
