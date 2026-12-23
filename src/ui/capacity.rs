//! The part of the Overview about CPU, memory and pods: how much was in use
//! over time, and how much of what the nodes offer is used and reserved.

use std::collections::HashMap;
use std::time::Duration;

use dioxus::prelude::*;
use k8s_openapi::jiff::Timestamp;
use podscope_observability::capacity::{self, NodeCapacity};
use podscope_observability::cluster_history::{self, History, NodeUsage, Points};
use podscope_observability::prometheus::unix_now;

use crate::k8s::ClusterConn;
use crate::metrics::{self, Usage};
use crate::ui::cost_page::axis_ticks;
use crate::ui::loading::LoadingIndicator;

const HOUR: i64 = 3600;
const RANGES: [(i64, &str); 4] = [
    (HOUR, "Last hour"),
    (6 * HOUR, "Last 6 hours"),
    (24 * HOUR, "Last 24 hours"),
    (7 * 24 * HOUR, "Last 7 days"),
];

const REQUESTED_HINT: &str =
    "What the pods reserve. A new pod only fits on a node if its requests are still free there.";
const LIMITS_HINT: &str =
    "What the pods may use at most, all together. Containers without a limit are not included.";

/// The nodes to show. Anything but these three is the name of a node.
const ALL: &str = "";
const CONTROL_PLANE: &str = "/control-plane";
const WORKERS: &str = "/workers";

fn is_in(node: &NodeCapacity, scope: &str) -> bool {
    match scope {
        ALL => true,
        CONTROL_PLANE => node.is_control_plane,
        WORKERS => !node.is_control_plane,
        name => node.name == name,
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Source {
    Prometheus,
    /// What the metrics API reported while the page was open.
    Samples,
}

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
                match metrics::fetch_nodes(&client).await {
                    Ok(sample) => {
                        let mut samples = cache.usage_samples();
                        cluster_history::add_sample(&mut samples, unix_now(), HOUR, &sample);
                        cache.set_usage_samples(samples.clone());
                        let shows_samples = matches!(&*history.peek(), Some((Source::Samples, _)));
                        if shows_samples {
                            history.set(Some((Source::Samples, samples)));
                        }
                        usage.set(Some(sample.into_iter().collect()));
                        usage_error.set(None);
                    }
                    Err(e) => usage_error.set(Some(format!("{e:#}"))),
                }
                tokio::time::sleep(Duration::from_secs(cluster_history::SAMPLE_STEP as u64)).await;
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
                let fetch = cluster_history::fetch(&client, &targets, seconds);
                let result = tokio::time::timeout(Duration::from_secs(20), fetch).await;
                match result {
                    Ok(Ok(Some(found))) => {
                        history.set(Some((Source::Prometheus, found)));
                        history_error.set(None);
                    }
                    Ok(Ok(None)) => {
                        history.set(Some((Source::Samples, cache.usage_samples())));
                        history_error.set(None);
                    }
                    Ok(Err(e)) => history_error.set(Some(format!("{e:#}"))),
                    Err(_) => history_error.set(Some("Prometheus did not answer in time".into())),
                }
                loading.set(false);
                tokio::time::sleep(Duration::from_secs(60)).await;
            }
        }
    });

    let chosen = scope();
    // The chosen node can be gone.
    let chosen = if nodes.iter().any(|node| is_in(node, &chosen)) {
        chosen
    } else {
        ALL.to_string()
    };
    let shown: Vec<&NodeCapacity> = nodes.iter().filter(|n| is_in(n, &chosen)).collect();
    let sum = capacity::total(shown.iter().copied());
    let control_plane = nodes.iter().filter(|n| n.is_control_plane).count();
    let workers = nodes.len() - control_plane;

    let history = history.read();
    let source = history.as_ref().map(|(source, _)| *source);
    let points = |pick: fn(&NodeUsage) -> &Points| -> Points {
        let nodes = history.iter().flat_map(|(_, history)| &history.nodes);
        let nodes = nodes.filter(|usage| shown.iter().any(|node| node.name == usage.node));
        cluster_history::sum(nodes.map(pick))
    };
    let (cpu, memory) = (points(|n| &n.cpu), points(|n| &n.memory));
    let frame = history.as_ref().map(|(_, history)| Frame {
        start: history.start,
        end: history.end,
        step: history.step,
        utc_offset: utc_offset(),
    });

    let now = usage.read().as_ref().and_then(|usage| {
        let used: Vec<&Usage> = shown.iter().filter_map(|n| usage.get(&n.name)).collect();
        (!used.is_empty()).then(|| {
            (
                used.iter().map(|u| u.cpu_cores).sum::<f64>(),
                used.iter().map(|u| u.mem_bytes).sum::<f64>(),
            )
        })
    });
    let missing = usage.read().as_ref().map_or(0, |usage| {
        let missing = shown.iter().filter(|n| !usage.contains_key(&n.name));
        missing.count()
    });
    // Without the metrics API, the end of the history is the best there is.
    let cpu_now = now.map(|(cpu, _)| cpu).or(cpu.last().map(|p| p.1));
    let memory_now = now.map(|(_, memory)| memory).or(memory.last().map(|p| p.1));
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
                    option { value: ALL, selected: chosen == ALL, "All {nodes.len()} nodes" }
                    if control_plane > 0 && workers > 0 {
                        option { value: CONTROL_PLANE, selected: chosen == CONTROL_PLANE, "Control plane ({control_plane})" }
                        option { value: WORKERS, selected: chosen == WORKERS, "Workers ({workers})" }
                    }
                    optgroup { label: "One node",
                        for node in &nodes {
                            option { key: "{node.name}", value: "{node.name}", selected: chosen == node.name, "{node.name}" }
                        }
                    }
                }
            }
            span { class: "cap-source",
                match source {
                    Some(Source::Prometheus) => "History from Prometheus",
                    Some(Source::Samples) => "No Prometheus found, so this only shows the time this page was open",
                    None => "",
                }
            }
        }
        div { class: "cap-cards",
            div { class: if loading() && frame.is_some() { "overview-card cap-loading" } else { "overview-card" },
                h3 { "Usage over time" }
                if let Some(error) = history_error() {
                    div { class: "cap-note", role: "status", "The history could not be loaded: {error}" }
                }
                if let Some(frame) = frame {
                    UsageChart { label: "CPU", unit: Unit::Cores, points: cpu, frame, hovered, is_live: source == Some(Source::Samples) }
                    UsageChart { label: "Memory", unit: Unit::Bytes, points: memory, frame, hovered, is_live: source == Some(Source::Samples) }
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
                        text: "{sum.requests.pods}",
                        share: share(sum.requests.pods, sum.allocatable.pods),
                        tone: tone(share(sum.requests.pods, sum.allocatable.pods)),
                    }
                }
                if missing > 0 {
                    div { class: "cap-note", "⚠ In use leaves out nodes that report no metrics: {missing} of {shown.len()}" }
                }
                if let Some(error) = no_usage {
                    div { class: "cap-note", "Current usage is not available: {error}" }
                }
            }
        }
    }
}

// ------------------------------------------------------------- numbers ---

#[derive(Clone, Copy, Debug, PartialEq)]
enum Unit {
    Cores,
    Bytes,
}

const MIB: f64 = 1024.0 * 1024.0;
const GIB: f64 = 1024.0 * MIB;

impl Unit {
    fn text(self, value: f64) -> String {
        match self {
            Self::Cores if value < 10.0 => format!("{value:.2} cores"),
            Self::Cores => format!("{value:.1} cores"),
            Self::Bytes if value < GIB => format!("{:.0} MiB", value / MIB),
            Self::Bytes => format!("{:.1} GiB", value / GIB),
        }
    }

    /// What one step on the axis counts, and its name.
    fn axis(self, max: f64) -> (f64, &'static str) {
        match self {
            Self::Cores => (1.0, ""),
            Self::Bytes if max < GIB => (MIB, " MiB"),
            Self::Bytes => (GIB, " GiB"),
        }
    }
}

/// A part of a whole, unless there is no whole.
fn share(part: f64, whole: f64) -> Option<f64> {
    (whole > 0.0).then(|| part / whole)
}

fn percent(share: f64) -> String {
    match share * 100.0 {
        p if p > 0.0 && p < 1.0 => "<1%".to_string(),
        p => format!("{p:.0}%"),
    }
}

/// How a bar looks that gets close to its end.
fn tone(share: Option<f64>) -> &'static str {
    match share {
        Some(share) if share >= 0.95 => "error",
        Some(share) if share >= 0.8 => "warning",
        _ => "",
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
    let used_share = used.and_then(|used| share(used, allocatable));
    let requested_share = share(requested, allocatable);
    let limits_share = share(limits, allocatable);
    let is_overcommitted = limits_share.is_some_and(|share| share > 1.0);
    let limits_tone = if is_overcommitted { "over" } else { "" };
    let effect = match unit {
        Unit::Cores => "slowed down",
        Unit::Bytes => "stopped",
    };
    let used_text = used.map_or("–".to_string(), |used| unit.text(used));
    rsx! {
        div { class: "cap-resource",
            div { class: "cap-head",
                span { class: "cap-name", "{label}" }
                span {
                    class: "cap-total",
                    title: "The nodes have {unit.text(capacity)}, of which pods can use {unit.text(allocatable)}",
                    "of {unit.text(allocatable)}"
                }
                if is_overcommitted {
                    span {
                        class: "cap-flag",
                        title: "The limits add up to more than the nodes have. If the pods need all of it at once, some are {effect}.",
                        "⚠ Overcommitted"
                    }
                }
            }
            Meter { label: "In use", hint: "What the nodes use now", text: used_text, share: used_share, tone: tone(used_share) }
            Meter { label: "Requested", hint: REQUESTED_HINT, text: unit.text(requested), share: requested_share, tone: tone(requested_share) }
            Meter { label: "Limits", hint: LIMITS_HINT, text: unit.text(limits), share: limits_share, tone: limits_tone }
        }
    }
}

/// One bar. What goes beyond the whole is said by the number and a broken end.
#[component]
fn Meter(
    label: &'static str,
    hint: &'static str,
    text: String,
    share: Option<f64>,
    tone: &'static str,
) -> Element {
    let width = share.unwrap_or_default().clamp(0.0, 1.0) * 100.0;
    let percent = share.map(percent).unwrap_or_default();
    rsx! {
        div { class: "cap-meter", title: "{hint}",
            span { class: "cap-label", "{label}" }
            span { class: "cap-track", "aria-hidden": "true",
                if width > 0.0 {
                    span { class: "cap-fill {tone}", style: "width: {width:.2}%;" }
                }
            }
            span { class: "cap-value", "{text}" }
            span { class: "cap-percent", "{percent}" }
        }
    }
}

// -------------------------------------------------------------- chart ---

/// The time a chart covers, in Unix seconds.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Frame {
    start: i64,
    end: i64,
    step: i64,
    /// Seconds to add for the time zone of the user.
    utc_offset: i64,
}

impl Frame {
    /// Where a moment is, from 0 to 100.
    fn x(&self, at: i64) -> f64 {
        (at - self.start) as f64 / (self.end - self.start).max(1) as f64 * 100.0
    }

    fn local(&self, at: i64, format: &str) -> String {
        let time = Timestamp::from_second(at + self.utc_offset);
        time.map_or(String::new(), |time| time.strftime(format).to_string())
    }

    /// Round local times, away from the edges, where a label has no room.
    fn ticks(&self) -> Vec<(f64, String)> {
        let seconds = self.end - self.start;
        let (every, format) = if seconds <= HOUR {
            (HOUR / 6, "%H:%M")
        } else if seconds <= 6 * HOUR {
            (HOUR, "%H:%M")
        } else if seconds <= 24 * HOUR {
            (4 * HOUR, "%H:%M")
        } else {
            (24 * HOUR, "%-d %b")
        };
        let first = (self.start + self.utc_offset).div_euclid(every) * every - self.utc_offset;
        (1..=seconds / every + 1)
            .map(|index| first + index * every)
            .map(|at| (self.x(at), self.local(at, format)))
            .filter(|(x, _)| (3.0..=97.0).contains(x))
            .collect()
    }

    /// The time of the point after or before the selected one.
    fn moved(&self, points: &Points, selected: Option<i64>, key: &Key) -> Option<Option<i64>> {
        let (first, last) = (points.first()?.0, points.last()?.0);
        let to = match key {
            Key::ArrowLeft => match selected {
                Some(at) => points
                    .iter()
                    .rev()
                    .find(|p| p.0 < at)
                    .map_or(first, |p| p.0),
                None => last,
            },
            Key::ArrowRight => match selected {
                Some(at) => points.iter().find(|p| p.0 > at).map_or(last, |p| p.0),
                None => first,
            },
            Key::Home => first,
            Key::End => last,
            Key::Escape => return Some(None),
            _ => return None,
        };
        Some(Some(to))
    }
}

/// The points in runs without a gap, scaled to a square of 100.
fn runs(points: &Points, frame: &Frame, top: f64) -> Vec<Vec<(f64, f64)>> {
    let mut runs: Vec<Vec<(f64, f64)>> = Vec::new();
    let mut last = None::<i64>;
    for &(at, value) in points {
        if at < frame.start || at > frame.end {
            continue;
        }
        // A sample can be late.
        if last.is_none_or(|last| at - last > frame.step * 5 / 2) {
            runs.push(Vec::new());
        }
        last = Some(at);
        if let Some(run) = runs.last_mut() {
            run.push((frame.x(at), 100.0 - value / top * 100.0));
        }
    }
    runs.retain(|run| run.len() > 1);
    runs
}

#[component]
fn UsageChart(
    label: &'static str,
    unit: Unit,
    points: Points,
    frame: Frame,
    /// The moment under the pointer, the same in all charts.
    hovered: Signal<Option<i64>>,
    is_live: bool,
) -> Element {
    let values = || points.iter().map(|(_, value)| *value);
    let max = values().fold(0.0, f64::max);
    let min = values().fold(f64::INFINITY, f64::min);
    let (scale, suffix) = unit.axis(max);
    let ticks = axis_ticks(max / scale);
    let top = ticks.last().copied().unwrap_or(1.0) * scale;
    let runs = runs(&points, &frame, top);
    let last = points.last().map(|(_, value)| unit.text(*value));
    if runs.is_empty() {
        let note = if is_live {
            "The first points appear in half a minute"
        } else {
            "Prometheus has too little data about these nodes for this time range"
        };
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
    let lines: Vec<(String, String)> = runs
        .iter()
        .map(|run| {
            let line = as_text(run);
            let (from, to) = (run[0].0, run[run.len() - 1].0);
            (format!("{from:.2},100 {line} {to:.2},100"), line)
        })
        .collect();
    let moment = if frame.step < 60 {
        "%a %H:%M:%S"
    } else {
        "%a %H:%M"
    };
    let marked = hovered().and_then(|at| points.iter().find(|p| p.0 == at).copied());
    let marked = marked.map(|(at, value)| {
        let x = frame.x(at);
        let y = 100.0 - value / top * 100.0;
        let side = if x > 50.0 { "left" } else { "right" };
        (x, y, side, unit.text(value), frame.local(at, moment))
    });
    let summary = format!(
        "{label} from {} to {}: lowest {}, highest {}. Use the arrow keys to read single values.",
        frame.local(frame.start, "%-d %b %H:%M"),
        frame.local(frame.end, "%-d %b %H:%M"),
        unit.text(min),
        unit.text(max),
    );
    let width = 100.0 * frame.step as f64 / (frame.end - frame.start).max(1) as f64;
    let spots: Vec<(i64, f64)> = points.iter().map(|p| (p.0, frame.x(p.0))).collect();
    let keyed = points.clone();
    rsx! {
        div { class: "cap-chart",
            div { class: "cap-chart-head",
                span { class: "cap-name", "{label}" }
                if let Some(last) = last {
                    span { class: "cap-total", "{last}" }
                }
            }
            div {
                class: "cap-plot",
                tabindex: "0",
                role: "img",
                aria_label: "{summary}",
                onmouseleave: move |_| hovered.set(None),
                onblur: move |_| hovered.set(None),
                onkeydown: move |ev: KeyboardEvent| {
                    if let Some(to) = frame.moved(&keyed, hovered(), &ev.key()) {
                        ev.prevent_default();
                        hovered.set(to);
                    }
                },
                for tick in ticks.iter().copied() {
                    div {
                        key: "{tick}",
                        class: "cap-grid",
                        style: "top: {100.0 - tick * scale / top * 100.0:.2}%;",
                        span { "{(tick * 1000.0).round() / 1000.0}{suffix}" }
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

#[cfg(test)]
mod tests {
    use super::*;

    const FRAME: Frame = Frame {
        start: 0,
        end: HOUR,
        step: 60,
        utc_offset: 0,
    };

    #[test]
    fn bars_say_when_little_is_left() {
        assert_eq!(share(1.0, 0.0), None);
        assert_eq!(tone(None), "");
        assert_eq!(tone(share(79.0, 100.0)), "");
        assert_eq!(tone(share(80.0, 100.0)), "warning");
        assert_eq!(tone(share(120.0, 100.0)), "error");
        assert_eq!(percent(0.0), "0%");
        assert_eq!(percent(0.004), "<1%");
        assert_eq!(percent(5.883), "588%");
    }

    #[test]
    fn amounts_are_short() {
        assert_eq!(Unit::Cores.text(0.334), "0.33 cores");
        assert_eq!(Unit::Cores.text(141.2), "141.2 cores");
        assert_eq!(Unit::Bytes.text(300.0 * MIB), "300 MiB");
        assert_eq!(Unit::Bytes.text(15.31 * GIB), "15.3 GiB");
    }

    #[test]
    fn lines_break_at_gaps() {
        let points = vec![
            (0, 1.0),
            (60, 2.0),
            (120, 2.0),
            (600, 4.0),
            (660, 4.0),
            (1200, 1.0),
        ];
        let runs = runs(&points, &FRAME, 4.0);
        assert_eq!(runs.iter().map(Vec::len).collect::<Vec<_>>(), [3, 2]);
        assert_eq!(runs[0][0], (0.0, 75.0));
        assert_eq!(runs[1][0].1, 0.0);
    }

    #[test]
    fn times_are_round_in_the_zone_of_the_user() {
        let ticks = FRAME.ticks();
        assert_eq!(ticks[0].1, "00:10");
        assert_eq!(ticks.len(), 5);
        let day = Frame {
            end: 24 * HOUR,
            step: 1440,
            utc_offset: 5 * HOUR + 1800,
            ..FRAME
        };
        let ticks: Vec<String> = day.ticks().into_iter().map(|t| t.1).collect();
        assert_eq!(
            ticks,
            ["08:00", "12:00", "16:00", "20:00", "00:00", "04:00"]
        );
    }

    #[test]
    fn keys_move_between_points() {
        let points = vec![(0, 1.0), (60, 1.0), (300, 1.0)];
        let moved = |selected, key| FRAME.moved(&points, selected, &key);
        assert_eq!(moved(None, Key::ArrowLeft), Some(Some(300)));
        assert_eq!(moved(Some(300), Key::ArrowLeft), Some(Some(60)));
        assert_eq!(moved(Some(0), Key::ArrowLeft), Some(Some(0)));
        assert_eq!(moved(Some(60), Key::ArrowRight), Some(Some(300)));
        assert_eq!(moved(Some(60), Key::Escape), Some(None));
        assert_eq!(moved(Some(60), Key::Enter), None);
        assert_eq!(FRAME.moved(&Vec::new(), None, &Key::Home), None);
    }
}
