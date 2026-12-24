//! Cost monitoring page: what the cluster costs per namespace and over time.

use std::cmp::Ordering;
use std::rc::Rc;
use std::time::{Duration, Instant};

use dioxus::prelude::*;
use k8s_openapi::jiff::Timestamp;

use crate::cost::{self, estimate, pricing};
use crate::cost::{Allocation, Detection, NamespaceCost, Trend, TrendBucket, IDLE};
use crate::k8s::ClusterConn;
use crate::settings::{self, CostSettings, RateOverrides, PROVIDER_AUTO, PROVIDER_OFF};
use crate::ui::loading::LoadingIndicator;

/// How long to wait after a round without new figures.
const RETRY: Duration = Duration::from_secs(60);
/// A month of data can take a while to add up, but a request that hangs must
/// not stop the refreshes.
const FETCH_TIMEOUT: Duration = Duration::from_secs(90);
/// Failed refreshes in a row after which the source is looked for again. It
/// may have been moved or replaced.
const FAILURES_BEFORE_SEARCH: u32 = 3;

/// Namespaces the chart shows by name. Each has a color of its own; many more
/// could not be told apart with color blindness.
const NAMED: usize = 5;

const INSTALL_URL: &str = "https://www.opencost.io/docs/installation/install";

/// The selector keeps the sign from turning into a color emoji.
const OVER_MARK: &str = "⚠\u{fe0e}";
const OVER_REQUESTS: &str = "Over 100% means more was used than requested. The requests are too \
     low, so the scheduler does not reserve what the pods need and they can run short on a busy \
     node. That is a risk, not a saving.";

/// How long figures stay on screen before they are read again. A longer window
/// changes less from one minute to the next and costs Prometheus more to read.
fn refresh_after(window: &str) -> Duration {
    Duration::from_secs(match window {
        "24h" => 5 * 60,
        "7d" => 15 * 60,
        _ => 30 * 60,
    })
}

/// What the page is asking for. A new round starts over with the same window.
#[derive(Clone, Copy, PartialEq)]
struct Request {
    window: &'static str,
    round: u32,
}

#[component]
pub fn CostMonitoringPage(conn: ClusterConn) -> Element {
    let client = use_signal(|| conn.client.clone());
    let mut request = use_signal(|| Request {
        window: cost::DEFAULT_WINDOW,
        round: 0,
    });
    let mut detection = use_signal(|| None::<Detection>);
    let mut figures = use_signal(|| None::<Figures>);
    let mut problem = use_signal(|| None::<String>);
    // Apart from the figures, so that colors outlast a change of window.
    let mut slots = use_signal(Slots::default);
    let mut include_idle = use_signal(|| false);
    let mut settings_open = use_signal(|| false);
    let mut settings_button = use_signal(|| None::<Rc<MountedData>>);
    let sort = use_signal(|| Sort {
        column: Column::Total,
        descending: true,
    });

    // Restarts when `request` changes. Everything else is peeked at, because
    // reads inside the future would restart it too.
    use_resource(move || {
        let current = request();
        async move {
            // The restart comes a moment after the change, so a result can
            // still arrive for the previous request.
            let outdated = move || *request.peek() != current;
            let client = client.peek().clone();
            let mut failures = 0;
            let mut search = !matches!(*detection.peek(), Some(Detection::Detected { .. }));
            loop {
                let mut pause = RETRY;
                if search {
                    let provider = settings::load_cost().provider;
                    let found = cost::detect_source(&client, &provider).await;
                    if outdated() {
                        return;
                    }
                    match &found {
                        Detection::Off => {
                            figures.set(None);
                            problem.set(None);
                        }
                        Detection::Failed(e) => problem.set(Some(e.clone())),
                        Detection::NotDetected => {
                            problem.set(Some("The cost source is no longer there.".to_string()))
                        }
                        Detection::Detected { .. } => {
                            // Next to figures the problem explains their age,
                            // so it stays until newer ones arrive.
                            let was_found =
                                matches!(*detection.peek(), Some(Detection::Detected { .. }));
                            if figures.peek().is_none() && !was_found {
                                problem.set(None);
                            }
                        }
                    }
                    search = !matches!(found, Detection::Detected { .. });
                    detection.set(Some(found));
                }
                let source = detection.peek().clone();
                match source {
                    Some(Detection::Off) => return,
                    Some(source @ Detection::Detected { .. }) => {
                        let previous = slots.peek().clone();
                        let fetched = fetch(&client, source, current.window, &previous).await;
                        if outdated() {
                            return;
                        }
                        match fetched {
                            Ok(fetched) => {
                                slots.set(fetched.slots.clone());
                                figures.set(Some(fetched));
                                problem.set(None);
                                failures = 0;
                                pause = refresh_after(current.window);
                            }
                            Err(e) => {
                                problem.set(Some(format!("{e:#}")));
                                failures += 1;
                                search = failures % FAILURES_BEFORE_SEARCH == 0;
                            }
                        }
                    }
                    _ => {}
                }
                tokio::time::sleep(pause).await;
            }
        }
    });

    let mut start_over = move || {
        detection.set(None);
        request.with_mut(|r| r.round += 1);
    };
    let mut choose_window = move |name: &'static str| {
        if request.peek().window != name {
            figures.set(None);
            problem.set(None);
            request.with_mut(|r| r.window = name);
        }
    };
    let refresh_minutes = refresh_after(request().window).as_secs() / 60;
    let on_retry = move |()| {
        // With figures on screen the problem still explains their age.
        if figures.peek().is_none() {
            problem.set(None);
        }
        start_over();
    };
    let mut close_settings = move || {
        settings_open.set(false);
        if let Some(button) = settings_button.peek().clone() {
            spawn(async move {
                let _ = button.set_focus(true).await;
            });
        }
    };
    let on_saved = move |()| {
        // Other settings can mean another source or other prices.
        figures.set(None);
        problem.set(None);
        start_over();
        close_settings();
    };
    let mut open_settings = move |()| settings_open.set(true);

    let window = request().window;
    let found = detection.read();
    let latest = figures.read();
    let trouble = problem.read();
    let shown = view(window, found.as_ref(), latest.as_ref(), trouble.as_deref());
    let searching = found.is_none();

    rsx! {
        div { class: "page",
            div { class: "page-toolbar cost-toolbar",
                h2 { "Cost Monitoring" }
                div { class: "cost-windows", role: "group", aria_label: "Period",
                    for name in cost::WINDOWS {
                        button {
                            key: "{name}",
                            r#type: "button",
                            class: "btn cost-window",
                            aria_pressed: "{name == window}",
                            onclick: move |_| choose_window(name),
                            "{window_label(name)}"
                        }
                    }
                }
                label { class: "cost-idle-toggle",
                    input {
                        r#type: "checkbox",
                        checked: include_idle(),
                        onchange: move |ev| include_idle.set(ev.checked()),
                    }
                    "Include idle capacity"
                }
                div { class: "toolbar-spacer" }
                span { class: "toolbar-meta", "Refreshed every {refresh_minutes} minutes" }
                button {
                    r#type: "button",
                    class: "btn",
                    onmounted: move |ev| settings_button.set(Some(ev.data())),
                    onclick: move |_| open_settings(()),
                    "Cost settings"
                }
            }
            div { class: "page-body",
                match shown {
                    View::Looking => rsx! {
                        LoadingIndicator { message: "Looking for a cost source in the cluster…" }
                    },
                    View::Off => rsx! {
                        Notice { title: "Cost monitoring is off",
                            p { "Choose where cost figures come from to turn it on." }
                            button {
                                r#type: "button",
                                class: "btn primary",
                                onclick: move |_| open_settings(()),
                                "Open cost settings"
                            }
                        }
                    },
                    View::CheckFailed(error) => rsx! {
                        Notice { title: "Could not check for a cost source",
                            p { class: "cost-notice-error", "{error}" }
                            RetryButton { searching, on_retry }
                        }
                    },
                    View::NoSource => rsx! {
                        NoSource { on_settings: open_settings, searching, on_retry }
                    },
                    View::Loading => rsx! {
                        LoadingIndicator {
                            message: "Reading the costs of the {window_label(window).to_lowercase()}…"
                        }
                    },
                    View::ReadFailed(error) => rsx! {
                        Notice { title: "Could not read the costs",
                            p { class: "cost-notice-error", "{error}" }
                            RetryButton { searching, on_retry }
                        }
                    },
                    View::NoCost(figures) => rsx! {
                        if let Some(error) = trouble.as_deref() {
                            Stale { error, age: fmt_age(figures.fetched_at.elapsed()), searching, on_retry }
                        }
                        Notice { title: "No costs yet",
                            p {
                                if figures.measured {
                                    "{figures.source} is working but has no costs for the "
                                } else {
                                    "Prometheus has no usage data to estimate costs from for the "
                                }
                                "{window_label(window).to_lowercase()}. A new installation needs "
                                "time to collect data: about an hour for the first hourly figures "
                                "and up to a day for daily ones."
                            }
                        }
                    },
                    View::Figures(figures) => rsx! {
                        if let Some(error) = trouble.as_deref() {
                            Stale { error, age: fmt_age(figures.fetched_at.elapsed()), searching, on_retry }
                        }
                        if !figures.measured {
                            div { class: "cost-estimate", role: "note",
                                strong { "{estimate::QUALIFIER}. " }
                                "{estimate::EXPLANATION}"
                            }
                        }
                        {stats(figures, include_idle())}
                        CostChart { figures: figures.clone(), include_idle: include_idle() }
                        CostTable { figures: figures.clone(), include_idle: include_idle(), sort }
                    },
                }
            }
            if settings_open() {
                CostSettingsDialog { on_close: move |()| close_settings(), on_saved }
            }
        }
    }
}

/// Read the figures for a window from a detected source.
async fn fetch(
    client: &kube::Client,
    source: Detection,
    window: &str,
    slots: &Slots,
) -> anyhow::Result<Figures> {
    let Detection::Detected {
        provider_id,
        display_name,
        handle: Some(handle),
        measured,
    } = source
    else {
        anyhow::bail!("there is no service to read costs from");
    };
    let read = async {
        match cost::measured_provider(&provider_id) {
            Some(provider) => futures::try_join!(
                cost::fetch_allocation(client, &handle, provider, window),
                cost::fetch_trend(client, &handle, provider, window),
            ),
            None => estimate::estimate(client, &handle, window, &settings::load_cost()).await,
        }
    };
    let (allocation, trend) = tokio::time::timeout(FETCH_TIMEOUT, read)
        .await
        .map_err(|_| {
            anyhow::anyhow!(
                "{display_name} did not answer within {} seconds",
                FETCH_TIMEOUT.as_secs()
            )
        })??;
    Ok(Figures {
        slots: assign_slots(slots, &allocation),
        allocation,
        trend,
        source: display_name,
        measured,
        fetched_at: Instant::now(),
    })
}

fn window_label(window: &str) -> &str {
    match window {
        "24h" => "Last 24 hours",
        "7d" => "Last 7 days",
        "30d" => "Last 30 days",
        other => other,
    }
}

// ------------------------------------------------------------- notices ---

#[component]
fn Notice(title: String, children: Element) -> Element {
    rsx! {
        div { class: "cost-notice",
            h3 { "{title}" }
            {children}
        }
    }
}

#[component]
fn RetryButton(searching: bool, on_retry: EventHandler<()>) -> Element {
    rsx! {
        button {
            r#type: "button",
            class: "btn",
            disabled: searching,
            onclick: move |_| on_retry.call(()),
            if searching { "Trying again…" } else { "Try again" }
        }
    }
}

/// Shown above figures that could not be refreshed.
#[component]
fn Stale(error: String, age: String, searching: bool, on_retry: EventHandler<()>) -> Element {
    rsx! {
        div { class: "page-status warn cost-stale", role: "status",
            div {
                strong { "Refresh failed. These figures are {age} old." }
                div { "{error}" }
            }
            RetryButton { searching, on_retry }
        }
    }
}

#[component]
fn NoSource(on_settings: EventHandler<()>, searching: bool, on_retry: EventHandler<()>) -> Element {
    let provider = settings::load_cost().provider;
    rsx! {
        Notice { title: "No cost source found",
            if provider != PROVIDER_AUTO {
                p {
                    "The settings limit the search to {provider_label(&provider)}. "
                    button {
                        r#type: "button",
                        class: "btn-link",
                        onclick: move |_| on_settings.call(()),
                        "Change the cost settings"
                    }
                }
            }
            p { "Podscope reads costs from what is installed in the cluster. Install one of these:" }
            ul {
                li {
                    strong { "OpenCost or Kubecost" }
                    " for measured figures, including storage and network. "
                    a { href: INSTALL_URL, "Install OpenCost" }
                }
                li {
                    strong { "Prometheus with kube-state-metrics" }
                    " for an estimate from requests, usage and list prices."
                }
            }
            p { "Podscope looks again every minute." }
            RetryButton { searching, on_retry }
        }
    }
}

// ------------------------------------------------------------- figures ---

fn stats(figures: &Figures, include_idle: bool) -> Element {
    let allocation = &figures.allocation;
    let window = window_label(&allocation.window);
    let total = fmt_usd(shown_total(allocation, include_idle));
    let total_note = if include_idle {
        format!("{window}, with idle capacity")
    } else {
        format!("{window}, without idle capacity")
    };
    let idle = idle_cost(allocation);
    let idle_note = match idle.and_then(|idle| share(idle, allocation.total_cost)) {
        Some(share) => format!("{} of the whole cluster", fmt_percent(share)),
        None => "Not reported by the source".to_string(),
    };
    let idle = idle.map_or("—".to_string(), fmt_usd);
    let efficiency = allocation.efficiency;
    let (cpu, memory) = (
        efficiency.and_then(|e| e.cpu),
        efficiency.and_then(|e| e.ram),
    );
    let kind = if figures.measured {
        "Measured in the cluster"
    } else {
        estimate::QUALIFIER
    };
    rsx! {
        div { class: "cost-stats",
            Stat { label: "Total cost", value: total, note: total_note }
            Stat { label: "Idle cost", value: idle, note: idle_note }
            EfficiencyStat { label: "CPU efficiency", efficiency: cpu }
            EfficiencyStat { label: "Memory efficiency", efficiency: memory }
            Stat {
                label: "Namespaces",
                value: namespace_count(allocation).to_string(),
                note: "With recorded costs",
            }
            Stat { label: "Source", value: figures.source.clone(), note: kind }
        }
    }
}

#[component]
fn Stat(label: String, value: String, note: String) -> Element {
    rsx! {
        div { class: "cost-stat",
            span { class: "ov-label", "{label}" }
            span { class: "ov-count", "{value}" }
            span { class: "cost-stat-note", "{note}" }
        }
    }
}

#[component]
fn EfficiencyStat(label: String, efficiency: Option<f64>) -> Element {
    rsx! {
        div { class: "cost-stat",
            span { class: "ov-label", "{label}" }
            span { class: "ov-count", Efficiency { value: efficiency } }
            span { class: "cost-stat-note",
                match efficiency {
                    Some(value) if is_over(value) => "More used than requested: a risk",
                    Some(_) => "Used, of what was requested",
                    None => "Nothing requested, or usage unknown",
                }
            }
        }
    }
}

/// An efficiency, marked with more than color when it is over 100%.
#[component]
fn Efficiency(value: Option<f64>) -> Element {
    rsx! {
        match value {
            Some(value) if is_over(value) => rsx! {
                span { class: "cost-over", title: OVER_REQUESTS, "{OVER_MARK} {fmt_percent(value)}" }
            },
            Some(value) => rsx! { "{fmt_percent(value)}" },
            None => rsx! { span { class: "dim", "—" } },
        }
    }
}

#[component]
fn CostChart(figures: Figures, include_idle: bool) -> Element {
    let mut selected = use_signal(|| None::<usize>);
    let Figures {
        allocation,
        trend,
        slots,
        ..
    } = &figures;
    let entries = chart_entries(allocation, trend, slots, include_idle);
    let columns: Vec<Vec<f64>> = trend
        .buckets
        .iter()
        .map(|bucket| bucket_costs(bucket, slots, &entries))
        .collect();
    let peak = columns
        .iter()
        .map(|costs| costs.iter().filter(|cost| **cost > 0.0).sum())
        .fold(0.0, f64::max);
    let ticks = axis_ticks(peak);
    let top = ticks[ticks.len() - 1];
    let count = columns.len();
    // A refresh can bring fewer buckets than were there before.
    let active = selected().filter(|index| *index < count);
    let readout = active.map(|index| {
        let bucket = &trend.buckets[index];
        Readout {
            period: bucket_period(bucket.started_at, &trend.step),
            has_data: !bucket.cost_by_namespace.is_empty(),
            total: columns[index].iter().sum(),
            costs: entries
                .iter()
                .zip(&columns[index])
                .map(|(entry, cost)| (entry.series, entry.label.clone(), *cost))
                .collect(),
        }
    });
    // Leaves room for about seven labels, whatever the window.
    let label_every = count.div_ceil(7).max(1);
    let unit = if trend.step == "1h" { "hour" } else { "day" };

    rsx! {
        div { class: "ov-section-title", "Cost per {unit} by namespace" }
        div { class: "cost-panel",
            if count == 0 {
                p { class: "dim cost-chart-empty",
                    "The source has no costs over time for this period yet."
                }
            } else {
                div { class: "cost-chart",
                    div { class: "cost-axis", aria_hidden: "true",
                        for tick in ticks.iter() {
                            span { key: "{tick}", style: "bottom:{tick / top * 100.0:.2}%",
                                "{fmt_tick(*tick, ticks[1])}"
                            }
                        }
                    }
                    div {
                        class: "cost-plot",
                        tabindex: "0",
                        // A slider over time: screen readers then read out
                        // the bucket that the arrow keys move to.
                        role: "slider",
                        aria_label: "Cost per {unit} by namespace. Arrow keys move through time.",
                        aria_valuemin: "1",
                        aria_valuemax: "{count}",
                        aria_valuenow: "{active.unwrap_or(count - 1) + 1}",
                        aria_valuetext: readout.as_ref().map(Readout::text),
                        onfocus: move |_| {
                            if selected.peek().is_none() {
                                selected.set(Some(count - 1));
                            }
                        },
                        onblur: move |_| selected.set(None),
                        onmouseleave: move |_| selected.set(None),
                        onkeydown: move |ev| {
                            if let Some(next) = moved(active, &ev.key(), count) {
                                ev.prevent_default();
                                selected.set(next);
                            }
                        },
                        for tick in ticks.iter() {
                            div {
                                key: "{tick}",
                                class: "cost-gridline",
                                style: "bottom:{tick / top * 100.0:.2}%",
                            }
                        }
                        div { class: "cost-bars",
                            for (index, bucket) in trend.buckets.iter().enumerate() {
                                div {
                                    key: "{bucket.started_at}",
                                    class: if active == Some(index) { "cost-slot active" } else { "cost-slot" },
                                    onmouseenter: move |_| selected.set(Some(index)),
                                    for part in stack(&columns[index], top) {
                                        div {
                                            key: "{series_class(entries[part.entry].series)}",
                                            class: "cost-segment {series_class(entries[part.entry].series)}",
                                            style: "bottom:{part.bottom:.3}%;height:{part.height:.3}%",
                                        }
                                    }
                                    if index % label_every == 0 {
                                        span { class: "cost-tick",
                                            "{bucket_tick(bucket.started_at, &trend.step)}"
                                        }
                                    }
                                }
                            }
                        }
                        if let (Some(index), Some(readout)) = (active, &readout) {
                            {tooltip(readout, index, count)}
                        }
                    }
                    div { class: "cost-axis-note", "Times are in UTC" }
                }
            }
            {legend(&entries)}
        }
    }
}

/// The exact figures of one bucket.
struct Readout {
    period: String,
    has_data: bool,
    total: f64,
    costs: Vec<(Series, String, f64)>,
}

impl Readout {
    fn text(&self) -> String {
        if !self.has_data {
            return format!("{}: no data", self.period);
        }
        let mut text = format!("{}: total {}", self.period, fmt_usd(self.total));
        for (_, label, cost) in &self.costs {
            text.push_str(&format!(", {label} {}", fmt_usd(*cost)));
        }
        text
    }
}

fn tooltip(readout: &Readout, index: usize, count: usize) -> Element {
    // Beside the bar, on the side that has room.
    let position = if index * 2 < count {
        format!("left:{:.2}%", (index + 1) as f64 / count as f64 * 100.0)
    } else {
        format!(
            "right:{:.2}%",
            (count - index) as f64 / count as f64 * 100.0
        )
    };
    rsx! {
        // Its content is already the slider's value.
        div { class: "cost-tooltip", style: "{position}", aria_hidden: "true",
            div { class: "cost-tooltip-period", "{readout.period}" }
            if readout.has_data {
                for (series, label, cost) in readout.costs.iter() {
                    div { key: "{series_class(*series)}", class: "cost-tooltip-row",
                        span { class: "cost-swatch {series_class(*series)}" }
                        strong { "{fmt_usd(*cost)}" }
                        span { class: "cost-name", "{label}" }
                    }
                }
                div { class: "cost-tooltip-row cost-tooltip-total",
                    span {}
                    strong { "{fmt_usd(readout.total)}" }
                    span { "Total" }
                }
            } else {
                div { class: "dim", "No data" }
            }
        }
    }
}

fn legend(entries: &[Entry]) -> Element {
    rsx! {
        table { class: "cost-legend",
            thead {
                tr {
                    th { "Shown as" }
                    th { class: "num", "Cost" }
                    th { class: "num", "Share" }
                    th { class: "num", "Efficiency" }
                }
            }
            tbody {
                for entry in entries.iter() {
                    tr { key: "{series_class(entry.series)}",
                        td {
                            div { class: "cost-legend-name",
                                span { class: "cost-swatch {series_class(entry.series)}" }
                                span { class: "cost-name", title: "{entry.label}", "{entry.label}" }
                            }
                        }
                        td { class: "num", "{fmt_usd(entry.cost)}" }
                        td { class: "num", {entry.share.map_or("—".to_string(), fmt_percent)} }
                        td {
                            class: "num",
                            title: entry.namespace.as_ref().map(|n| {
                                efficiency_detail(n.cpu_efficiency, n.ram_efficiency)
                            }),
                            Efficiency { value: entry.namespace.as_ref().and_then(|n| n.efficiency) }
                        }
                    }
                }
            }
        }
    }
}

fn series_class(series: Series) -> &'static str {
    const NAMED_CLASSES: [&str; NAMED] = [
        "cost-series-1",
        "cost-series-2",
        "cost-series-3",
        "cost-series-4",
        "cost-series-5",
    ];
    match series {
        Series::Named(slot) => NAMED_CLASSES[slot],
        Series::Other => "cost-series-other",
        Series::Idle => "cost-series-idle",
    }
}

#[component]
fn CostTable(figures: Figures, include_idle: bool, sort: Signal<Sort>) -> Element {
    let mut sort = sort;
    let mut rows: Vec<NamespaceCost> = figures
        .allocation
        .namespaces
        .iter()
        .filter(|row| include_idle || !row.is_idle)
        .cloned()
        .collect();
    sort_rows(&mut rows, sort());
    let any_over = rows.iter().any(|row| row.efficiency.is_some_and(is_over));
    let measured = figures.measured;
    // The estimate leaves these out, which is not the same as free.
    let if_measured = |cost: f64| {
        if measured {
            fmt_usd(cost)
        } else {
            "—".to_string()
        }
    };
    rsx! {
        div { class: "ov-section-title", "Cost by namespace" }
        table { class: "res-table cost-table",
            thead {
                tr {
                    for column in Column::ALL {
                        th {
                            key: "{column.label()}",
                            class: if column != Column::Namespace { "num" },
                            aria_sort: sort().aria(column),
                            button {
                                r#type: "button",
                                class: "cost-sort",
                                onclick: move |_| {
                                    let next = sort.peek().clicked(column);
                                    sort.set(next);
                                },
                                if column == Column::Namespace { "{column.label()}" }
                                span { class: "cost-sort-arrow", aria_hidden: "true", {sort().arrow(column)} }
                                // Numbers end at the right edge, so their
                                // label does too.
                                if column != Column::Namespace { "{column.label()}" }
                            }
                        }
                    }
                }
            }
            tbody {
                for row in rows.iter() {
                    tr { key: "{row.namespace}",
                        td {
                            class: if row.is_idle { "dim" },
                            title: "{row.namespace}",
                            "{namespace_label(&row.namespace)}"
                        }
                        td { class: "num", "{fmt_usd(row.cpu_cost)}" }
                        td { class: "num", "{fmt_usd(row.ram_cost)}" }
                        td { class: "num", "{if_measured(row.pv_cost)}" }
                        td { class: "num", "{if_measured(row.network_cost)}" }
                        td { class: "num cost-total", "{fmt_usd(row.total_cost)}" }
                        td {
                            class: "num",
                            title: if !row.is_idle { efficiency_detail(row.cpu_efficiency, row.ram_efficiency) },
                            Efficiency { value: row.efficiency }
                        }
                    }
                }
            }
        }
        div { class: "cost-footnotes",
            if rows.is_empty() {
                p { "No namespace had a cost in this period." }
            }
            if any_over {
                p { span { class: "cost-over", "{OVER_MARK} " } "{OVER_REQUESTS}" }
            }
            p {
                "Efficiency is usage as a share of requests, weighted by what CPU and memory cost. "
                if measured {
                    "Totals can include costs without a column, such as GPUs and load balancers."
                } else {
                    "Storage and network are not part of the estimate."
                }
            }
        }
    }
}

// ----------------------------------------------------- settings dialog ---

const PROVIDERS: [(&str, &str, &str); 5] = [
    (
        PROVIDER_AUTO,
        "Automatic",
        "Uses Kubecost, OpenCost or an estimate, whichever is found first.",
    ),
    (
        PROVIDER_OFF,
        "Off",
        "Podscope does not look for costs in any cluster.",
    ),
    (
        cost::KUBECOST.id,
        cost::KUBECOST.display_name,
        cost::KUBECOST.description,
    ),
    (
        cost::OPEN_COST.id,
        cost::OPEN_COST.display_name,
        cost::OPEN_COST.description,
    ),
    (
        "estimated",
        "Estimate",
        "Worked out from the cluster's Prometheus and list prices.",
    ),
];

fn provider_label(id: &str) -> &str {
    PROVIDERS
        .iter()
        .find(|(known, ..)| *known == id)
        .map_or(id, |(_, label, _)| label)
}

#[component]
fn CostSettingsDialog(on_close: EventHandler<()>, on_saved: EventHandler<()>) -> Element {
    let saved = use_hook(|| Rc::new(settings::load_cost()));
    let mut provider = use_signal(|| {
        // An id this version does not know finds nothing, so offer the default.
        PROVIDERS
            .iter()
            .map(|(id, ..)| *id)
            .find(|id| *id == saved.provider)
            .unwrap_or(PROVIDER_AUTO)
            .to_string()
    });
    let text = |rate: Option<f64>| rate.map(|rate| rate.to_string()).unwrap_or_default();
    let cpu = use_signal(|| text(saved.rates.cpu_per_core_hour));
    let memory = use_signal(|| text(saved.rates.ram_per_gib_hour));
    let gpu = use_signal(|| text(saved.rates.gpu_per_hour));
    let discount = use_signal(|| text(saved.rates.spot_discount));
    let mut dialog = use_signal(|| None::<Rc<MountedData>>);

    let rates = move || -> Result<RateOverrides, String> {
        Ok(RateOverrides {
            cpu_per_core_hour: parse_rate(&cpu.read(), None)?,
            ram_per_gib_hour: parse_rate(&memory.read(), None)?,
            gpu_per_hour: parse_rate(&gpu.read(), None)?,
            spot_discount: parse_rate(&discount.read(), Some(1.0))?,
        })
    };
    let on_submit = move |ev: FormEvent| {
        ev.prevent_default();
        let Ok(rates) = rates() else {
            return;
        };
        // Read again, so that prices added to the file meanwhile are kept.
        let node_prices = settings::load_cost().node_prices;
        settings::save_cost(&CostSettings {
            provider: provider(),
            rates,
            node_prices,
        });
        on_saved.call(());
    };
    let focus_dialog = move || {
        if let Some(dialog) = dialog.peek().clone() {
            spawn(async move {
                let _ = dialog.set_focus(true).await;
            });
        }
    };
    let chosen = provider();
    let hint = PROVIDERS
        .iter()
        .find(|(id, ..)| *id == chosen)
        .map_or("", |(.., hint)| hint);
    let node_prices = saved.node_prices.len();

    rsx! {
        div { class: "modal-backdrop", onclick: move |_| on_close.call(()) }
        // Focus that leaves the dialog comes back, so Escape always works.
        div { tabindex: "0", onfocus: move |_| focus_dialog() }
        div {
            class: "modal cost-settings",
            role: "dialog",
            aria_modal: "true",
            aria_label: "Cost settings",
            tabindex: "-1",
            onmounted: move |ev| {
                dialog.set(Some(ev.data()));
                focus_dialog();
            },
            onkeydown: move |ev| {
                if ev.key() == Key::Escape {
                    ev.prevent_default();
                    ev.stop_propagation();
                    on_close.call(());
                }
            },
            div { class: "modal-title", "Cost settings" }
            p { class: "modal-text", "These settings apply to every cluster." }
            form { onsubmit: on_submit,
                label { class: "settings-section cost-field",
                    span { class: "settings-label", "Source of cost figures" }
                    select {
                        class: "ctx-select",
                        onchange: move |ev| provider.set(ev.value()),
                        for (id, label, _) in PROVIDERS {
                            option { key: "{id}", value: id, selected: id == chosen, "{label}" }
                        }
                    }
                }
                div { class: "settings-hint", "{hint}" }
                fieldset { class: "settings-section cost-rates",
                    legend { class: "settings-label", "Prices for the estimate, in US dollars" }
                    div { class: "helm-form",
                        RateField {
                            label: "CPU, per core and hour",
                            text: cpu,
                            default: pricing::DEFAULT_CPU_PER_CORE_HOUR.to_string(),
                        }
                        RateField {
                            label: "Memory, per GiB and hour",
                            text: memory,
                            default: pricing::DEFAULT_RAM_PER_GIB_HOUR.to_string(),
                        }
                        RateField {
                            label: "GPU, per hour",
                            text: gpu,
                            default: pricing::DEFAULT_GPU_PER_HOUR.to_string(),
                        }
                        RateField {
                            label: "Spot discount, from 0 to 1",
                            text: discount,
                            default: format!("{:.3}", pricing::DEFAULT_SPOT_DISCOUNT),
                            max: 1.0,
                        }
                    }
                    div { class: "settings-hint",
                        "An empty field uses the default shown in it. Kubecost and OpenCost have their own prices."
                    }
                }
                div { class: "settings-hint",
                    "Prices of whole nodes are set in the settings file, "
                    span { class: "mono", "%APPDATA%\\podscope\\settings.json" }
                    ", under "
                    span { class: "mono", "cost.node_prices" }
                    ". Each key is "
                    span { class: "mono", "<cloud>/<region>/<instance type>/<spot|on-demand>" }
                    " and each value is dollars per hour, for example "
                    span { class: "mono", "\"aws/eu-west-1/m5.large/on-demand\": 0.107" }
                    ". Write - for a cloud or region the node does not report, and the size, such as 4cpu-16gib, for a missing instance type. "
                    if node_prices == 1 {
                        "1 price is set and is kept."
                    } else if node_prices > 1 {
                        "{node_prices} prices are set and are kept."
                    }
                }
                div { class: "modal-buttons",
                    button {
                        r#type: "button",
                        class: "btn",
                        onclick: move |_| on_close.call(()),
                        "Cancel"
                    }
                    button {
                        r#type: "submit",
                        class: "btn primary",
                        disabled: rates().is_err(),
                        "Save"
                    }
                }
            }
        }
        div { tabindex: "0", onfocus: move |_| focus_dialog() }
    }
}

#[component]
fn RateField(label: String, text: Signal<String>, default: String, max: Option<f64>) -> Element {
    let mut text = text;
    let error = parse_rate(&text.read(), max).err();
    rsx! {
        div { class: "helm-field",
            label {
                span { class: "settings-label", "{label}" }
                input {
                    class: "text-input",
                    r#type: "text",
                    inputmode: "decimal",
                    placeholder: "{default}",
                    aria_invalid: "{error.is_some()}",
                    value: "{text}",
                    oninput: move |ev| text.set(ev.value()),
                }
            }
            if let Some(error) = &error {
                div { class: "cost-field-error", role: "alert", "{error}" }
            }
        }
    }
}

// ---------------------------------------------------------- formatting ---

/// The digits of a number without its sign, in groups of three.
fn grouped(value: f64, decimals: usize) -> String {
    let digits = format!("{:.decimals$}", value.abs());
    let (whole, fraction) = match digits.split_once('.') {
        Some((whole, fraction)) => (whole, Some(fraction)),
        None => (digits.as_str(), None),
    };
    let mut text = String::new();
    for (index, digit) in whole.chars().enumerate() {
        if index > 0 && (whole.len() - index) % 3 == 0 {
            text.push(',');
        }
        text.push(digit);
    }
    if let Some(fraction) = fraction {
        text.push('.');
        text.push_str(fraction);
    }
    text
}

/// US dollars. Small amounts get more decimals so that they do not read as
/// zero.
fn fmt_usd(value: f64) -> String {
    const SMALLEST: f64 = 0.0001;
    if !value.is_finite() {
        return "—".to_string();
    }
    let sign = if value < 0.0 { "-" } else { "" };
    match value.abs() {
        0.0 => "$0.00".to_string(),
        size if size < SMALLEST / 2.0 && value > 0.0 => "<$0.0001".to_string(),
        size if size < SMALLEST / 2.0 => ">-$0.0001".to_string(),
        size if size < 0.1 => format!("{sign}${}", grouped(value, 4)),
        _ => format!("{sign}${}", grouped(value, 2)),
    }
}

/// A ratio as a percentage.
fn fmt_percent(ratio: f64) -> String {
    let percent = ratio * 100.0;
    if !percent.is_finite() {
        return "—".to_string();
    }
    let sign = if percent < 0.0 { "-" } else { "" };
    match percent.abs() {
        0.0 => "0%".to_string(),
        size if size < 0.05 && percent > 0.0 => "<0.1%".to_string(),
        size if size < 9.95 => format!("{sign}{}%", grouped(percent, 1)),
        _ => format!("{sign}{}%", grouped(percent, 0)),
    }
}

/// Usage above requests, as far as the displayed percentage shows it.
fn is_over(efficiency: f64) -> bool {
    (efficiency * 100.0).round() > 100.0
}

fn efficiency_detail(cpu: Option<f64>, memory: Option<f64>) -> String {
    let text = |value: Option<f64>| value.map_or("unknown".to_string(), fmt_percent);
    let detail = format!(
        "CPU {}, memory {} (usage as a share of requests)",
        text(cpu),
        text(memory)
    );
    if cpu.is_some_and(is_over) || memory.is_some_and(is_over) {
        format!("{detail}. {OVER_REQUESTS}")
    } else {
        detail
    }
}

/// Cost sources use names in double underscores for costs that belong to no
/// namespace. Kubernetes does not allow underscores in real ones.
fn is_placeholder(namespace: &str) -> bool {
    namespace.starts_with("__")
}

fn namespace_label(name: &str) -> &str {
    match name {
        IDLE => "Idle capacity",
        "__unmounted__" => "Unmounted volumes",
        "__unallocated__" => "Not in a namespace",
        other => other,
    }
}

const HOUR_MS: i64 = 3_600_000;

fn utc(milliseconds: i64, format: &str) -> String {
    match Timestamp::from_millisecond(milliseconds) {
        Ok(time) => time.strftime(format).to_string(),
        Err(_) => "—".to_string(),
    }
}

/// The period a bucket covers, in full.
fn bucket_period(started_at: i64, step: &str) -> String {
    if step == "1h" {
        let start = utc(started_at, "%a %-d %b, %H:%M");
        return format!("{start} to {} UTC", utc(started_at + HOUR_MS, "%H:%M"));
    }
    let day = 24 * HOUR_MS;
    if started_at.rem_euclid(day) == 0 {
        return utc(started_at, "%a %-d %b, UTC day");
    }
    // Some sources count days back from now instead of from midnight.
    let format = "%-d %b %H:%M";
    format!(
        "{} to {} UTC",
        utc(started_at, format),
        utc(started_at + day, format)
    )
}

/// A bucket's start, short enough for the axis.
fn bucket_tick(started_at: i64, step: &str) -> String {
    utc(started_at, if step == "1h" { "%H:%M" } else { "%-d %b" })
}

fn fmt_age(age: Duration) -> String {
    let minutes = age.as_secs() / 60;
    let (count, unit) = match minutes {
        0 => return "less than a minute".to_string(),
        1..=59 => (minutes, "minute"),
        _ => (minutes / 60, "hour"),
    };
    let plural = if count == 1 { "" } else { "s" };
    format!("{count} {unit}{plural}")
}

// -------------------------------------------------------------- totals ---

/// The cost of what is on screen: everything, or everything but idle.
fn shown_total(allocation: &Allocation, include_idle: bool) -> f64 {
    allocation
        .namespaces
        .iter()
        .filter(|n| include_idle || !n.is_idle)
        .map(|n| n.total_cost)
        .sum()
}

/// `None` when the source says nothing about idle capacity.
fn idle_cost(allocation: &Allocation) -> Option<f64> {
    let idle = allocation.namespaces.iter().filter(|n| n.is_idle);
    idle.map(|n| n.total_cost).reduce(|a, b| a + b)
}

fn share(part: f64, whole: f64) -> Option<f64> {
    (whole > 0.0).then(|| part / whole)
}

fn namespace_count(allocation: &Allocation) -> usize {
    let names = allocation.namespaces.iter().map(|n| n.namespace.as_str());
    names.filter(|name| !is_placeholder(name)).count()
}

// --------------------------------------------------------------- chart ---

/// The namespace shown in each series color.
type Slots = [Option<String>; NAMED];

fn has_slot(slots: &Slots, name: &str) -> bool {
    slots.iter().flatten().any(|taken| taken == name)
}

/// Give the most expensive namespaces a color. Those that had one keep it, so
/// that a refresh or another window does not repaint them.
fn assign_slots(previous: &Slots, allocation: &Allocation) -> Slots {
    // The allocation lists the most expensive first.
    let top: Vec<&str> = allocation
        .namespaces
        .iter()
        .filter(|n| !n.is_idle && n.total_cost > 0.0)
        .map(|n| n.namespace.as_str())
        .take(NAMED)
        .collect();
    let mut slots = previous
        .clone()
        .map(|taken| taken.filter(|name| top.contains(&name.as_str())));
    for name in top {
        if !has_slot(&slots, name) {
            if let Some(free) = slots.iter_mut().find(|slot| slot.is_none()) {
                *free = Some(name.to_string());
            }
        }
    }
    slots
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Series {
    Named(usize),
    Other,
    Idle,
}

/// One series of the chart and its line in the legend.
#[derive(Clone, Debug, PartialEq)]
struct Entry {
    series: Series,
    label: String,
    cost: f64,
    share: Option<f64>,
    /// The namespace, if the entry stands for just one.
    namespace: Option<NamespaceCost>,
}

/// The chart's series, bottom to top.
fn chart_entries(
    allocation: &Allocation,
    trend: &Trend,
    slots: &Slots,
    include_idle: bool,
) -> Vec<Entry> {
    let total = shown_total(allocation, include_idle);
    let entry = |series, label: &str, cost, namespace| Entry {
        series,
        label: label.to_string(),
        cost,
        share: share(cost, total),
        namespace,
    };
    let mut entries: Vec<Entry> = Vec::new();
    for (slot, name) in slots.iter().enumerate() {
        let Some(name) = name else { continue };
        let namespace = allocation.namespaces.iter().find(|n| n.namespace == *name);
        entries.push(entry(
            Series::Named(slot),
            namespace_label(name),
            namespace.map_or(0.0, |n| n.total_cost),
            namespace.cloned(),
        ));
    }

    let is_rest = |name: &str| name != IDLE && !has_slot(slots, name);
    let rest: Vec<f64> = allocation
        .namespaces
        .iter()
        .filter(|n| is_rest(&n.namespace))
        .map(|n| n.total_cost)
        .collect();
    let in_trend = |wanted: &dyn Fn(&str) -> bool| {
        let mut buckets = trend.buckets.iter();
        buckets.any(|b| b.cost_by_namespace.keys().any(|name| wanted(name)))
    };
    if !rest.is_empty() || in_trend(&is_rest) {
        let label = match rest.len() {
            0 => "Other namespaces".to_string(),
            1 => "1 other namespace".to_string(),
            count => format!("{count} other namespaces"),
        };
        entries.push(entry(Series::Other, &label, rest.iter().sum(), None));
    }

    let idle = idle_cost(allocation);
    if include_idle && (idle.is_some() || in_trend(&|name| name == IDLE)) {
        entries.push(entry(
            Series::Idle,
            namespace_label(IDLE),
            idle.unwrap_or(0.0),
            None,
        ));
    }
    entries
}

/// What each entry cost in one bucket.
fn bucket_costs(bucket: &TrendBucket, slots: &Slots, entries: &[Entry]) -> Vec<f64> {
    let costs = &bucket.cost_by_namespace;
    let cost = |name: &str| costs.get(name).copied().unwrap_or(0.0);
    entries
        .iter()
        .map(|entry| match entry.series {
            Series::Named(slot) => slots[slot].as_deref().map_or(0.0, cost),
            Series::Idle => cost(IDLE),
            Series::Other => costs
                .iter()
                .filter(|(name, _)| *name != IDLE && !has_slot(slots, name))
                .map(|(_, cost)| cost)
                .sum(),
        })
        .collect()
}

/// A part of a stacked bar, in percent of the chart's height.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Segment {
    entry: usize,
    bottom: f64,
    height: f64,
}

/// Stack one bucket's costs. A negative cost, such as a credit, cannot be
/// drawn as part of a stack.
fn stack(costs: &[f64], top: f64) -> Vec<Segment> {
    let mut bottom = 0.0;
    let mut segments = Vec::new();
    if top <= 0.0 {
        return segments;
    }
    for (entry, cost) in costs.iter().enumerate().filter(|(_, cost)| **cost > 0.0) {
        let height = cost / top * 100.0;
        segments.push(Segment {
            entry,
            bottom,
            height,
        });
        bottom += height;
    }
    segments
}

/// Round axis values from zero to at least `max`.
pub(crate) fn axis_ticks(max: f64) -> Vec<f64> {
    if !max.is_finite() || max <= 0.0 {
        return vec![0.0, 1.0];
    }
    let rough = max / 4.0;
    let magnitude = 10f64.powf(rough.log10().floor());
    let step = [1.0, 2.0, 5.0, 10.0]
        .into_iter()
        .map(|factor| factor * magnitude)
        .find(|step| *step >= rough)
        .unwrap_or(10.0 * magnitude);
    let steps = (max / step).ceil() as usize;
    (0..=steps).map(|index| index as f64 * step).collect()
}

fn fmt_tick(value: f64, step: f64) -> String {
    let decimals = match step {
        _ if value == 0.0 || step >= 1.0 => 0,
        // Rounded first, because the logarithm of 0.001 is not exactly -3.
        _ => (-(step.log10() + 1e-9).floor()).max(2.0) as usize,
    };
    format!("${}", grouped(value, decimals))
}

/// Where a key press moves the chart's selected bucket, or `None` if the key
/// is not for the chart.
fn moved(selected: Option<usize>, key: &Key, count: usize) -> Option<Option<usize>> {
    let last = count.checked_sub(1)?;
    match key {
        Key::ArrowRight => Some(Some(selected.map_or(0, |index| (index + 1).min(last)))),
        Key::ArrowLeft => Some(Some(selected.map_or(last, |index| index.saturating_sub(1)))),
        Key::Home => Some(Some(0)),
        Key::End => Some(Some(last)),
        Key::Escape => Some(None),
        _ => None,
    }
}

// --------------------------------------------------------------- table ---

#[derive(Clone, Copy, Debug, PartialEq)]
enum Column {
    Namespace,
    Cpu,
    Memory,
    Storage,
    Network,
    Total,
    Efficiency,
}

impl Column {
    const ALL: [Self; 7] = [
        Self::Namespace,
        Self::Cpu,
        Self::Memory,
        Self::Storage,
        Self::Network,
        Self::Total,
        Self::Efficiency,
    ];

    fn label(self) -> &'static str {
        match self {
            Self::Namespace => "Namespace",
            Self::Cpu => "CPU",
            Self::Memory => "Memory",
            Self::Storage => "Storage",
            Self::Network => "Network",
            Self::Total => "Total",
            Self::Efficiency => "Efficiency",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Sort {
    column: Column,
    descending: bool,
}

impl Sort {
    /// The order after a click on a column's header.
    fn clicked(self, column: Column) -> Self {
        let descending = if column == self.column {
            !self.descending
        } else {
            // Names read from A, while the largest costs matter most.
            column != Column::Namespace
        };
        Self { column, descending }
    }

    fn aria(self, column: Column) -> &'static str {
        match (self.column == column, self.descending) {
            (false, _) => "none",
            (true, true) => "descending",
            (true, false) => "ascending",
        }
    }

    fn arrow(self, column: Column) -> &'static str {
        match (self.column == column, self.descending) {
            (false, _) => "",
            (true, true) => "▼",
            (true, false) => "▲",
        }
    }
}

/// Unknown efficiency goes last in both directions.
fn sort_rows(rows: &mut [NamespaceCost], sort: Sort) {
    let directed = |order: Ordering| {
        if sort.descending {
            order.reverse()
        } else {
            order
        }
    };
    let name = |row: &NamespaceCost| namespace_label(&row.namespace).to_lowercase();
    let by = |a: &NamespaceCost, b: &NamespaceCost, cost: fn(&NamespaceCost) -> f64| {
        directed(cost(a).total_cmp(&cost(b)))
    };
    rows.sort_by(|a, b| {
        let order = match sort.column {
            Column::Namespace => directed(name(a).cmp(&name(b))),
            Column::Cpu => by(a, b, |row| row.cpu_cost),
            Column::Memory => by(a, b, |row| row.ram_cost),
            Column::Storage => by(a, b, |row| row.pv_cost),
            Column::Network => by(a, b, |row| row.network_cost),
            Column::Total => by(a, b, |row| row.total_cost),
            Column::Efficiency => match (a.efficiency, b.efficiency) {
                (Some(a), Some(b)) => directed(a.total_cmp(&b)),
                (a, b) => b.is_some().cmp(&a.is_some()),
            },
        };
        order
            .then_with(|| b.total_cost.total_cmp(&a.total_cost))
            .then_with(|| a.namespace.cmp(&b.namespace))
    });
}

// ------------------------------------------------------------ settings ---

/// Read a price or share from a text field; empty means the default.
fn parse_rate(text: &str, max: Option<f64>) -> Result<Option<f64>, String> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(None);
    }
    let in_range =
        |value: &f64| value.is_finite() && *value >= 0.0 && max.is_none_or(|max| *value <= max);
    match text.parse::<f64>().ok().filter(in_range) {
        Some(value) => Ok(Some(value)),
        None => Err(match max {
            Some(max) => format!("Enter a number from 0 to {max}, such as 0.6"),
            None => "Enter a number of 0 or more, such as 0.05".to_string(),
        }),
    }
}

// --------------------------------------------------------------- states ---

/// Figures for one window, all from one fetch.
#[derive(Clone, Debug, PartialEq)]
struct Figures {
    allocation: Allocation,
    trend: Trend,
    slots: Slots,
    source: String,
    measured: bool,
    fetched_at: Instant,
}

#[derive(Debug, PartialEq)]
enum View<'a> {
    Looking,
    Off,
    CheckFailed(&'a str),
    NoSource,
    Loading,
    ReadFailed(&'a str),
    NoCost(&'a Figures),
    Figures(&'a Figures),
}

/// What to show for `window`. Figures stay up while the source has problems,
/// but figures of another window are never shown.
fn view<'a>(
    window: &str,
    detection: Option<&'a Detection>,
    figures: Option<&'a Figures>,
    problem: Option<&'a str>,
) -> View<'a> {
    if let Some(figures) = figures.filter(|f| f.allocation.window == window) {
        let mut costs = figures.allocation.namespaces.iter().map(|n| n.total_cost);
        return if costs.any(|cost| cost != 0.0) {
            View::Figures(figures)
        } else {
            View::NoCost(figures)
        };
    }
    match (detection, problem) {
        (None, _) => View::Looking,
        (Some(Detection::Off), _) => View::Off,
        (Some(Detection::Failed(error)), _) => View::CheckFailed(error),
        (Some(Detection::NotDetected), _) => View::NoSource,
        (Some(Detection::Detected { .. }), Some(problem)) => View::ReadFailed(problem),
        (Some(Detection::Detected { .. }), None) => View::Loading,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn namespace(name: &str, total: f64, efficiency: Option<f64>) -> NamespaceCost {
        NamespaceCost {
            namespace: name.to_string(),
            cpu_cost: total * 0.75,
            ram_cost: total * 0.25,
            pv_cost: 0.0,
            network_cost: 0.0,
            total_cost: total,
            efficiency,
            cpu_efficiency: efficiency,
            ram_efficiency: None,
            is_idle: name == IDLE,
        }
    }

    fn allocation(costs: &[(&str, f64)]) -> Allocation {
        Allocation {
            window: "24h".to_string(),
            currency: "USD".to_string(),
            total_cost: costs.iter().map(|(_, cost)| cost).sum(),
            namespaces: costs.iter().map(|(n, c)| namespace(n, *c, None)).collect(),
            efficiency: None,
        }
    }

    fn bucket(costs: &[(&str, f64)]) -> TrendBucket {
        TrendBucket {
            started_at: 0,
            cost_by_namespace: costs.iter().map(|(n, c)| (n.to_string(), *c)).collect(),
        }
    }

    fn trend(buckets: Vec<TrendBucket>) -> Trend {
        Trend {
            window: "24h".to_string(),
            step: "1h".to_string(),
            buckets,
        }
    }

    fn slots(names: &[&str]) -> Slots {
        std::array::from_fn(|i| {
            names
                .get(i)
                .filter(|n| !n.is_empty())
                .map(|n| n.to_string())
        })
    }

    fn figures(costs: &[(&str, f64)]) -> Figures {
        Figures {
            allocation: allocation(costs),
            trend: trend(Vec::new()),
            slots: Slots::default(),
            source: "OpenCost".to_string(),
            measured: true,
            fetched_at: Instant::now(),
        }
    }

    #[test]
    fn dollars_are_grouped_and_small_amounts_are_not_zero() {
        for (value, text) in [
            (0.0, "$0.00"),
            (1234567.891, "$1,234,567.89"),
            (999.999, "$1,000.00"),
            (123.4, "$123.40"),
            (0.5, "$0.50"),
            (0.0123, "$0.0123"),
            (0.00004, "<$0.0001"),
            (-1234.5, "-$1,234.50"),
            (-0.00004, ">-$0.0001"),
            (f64::NAN, "—"),
        ] {
            assert_eq!(fmt_usd(value), text, "{value}");
        }
    }

    #[test]
    fn percentages_keep_small_and_large_values_readable() {
        for (ratio, text) in [
            (0.0, "0%"),
            (0.0001, "<0.1%"),
            (0.034, "3.4%"),
            (0.0999, "10%"),
            (0.456, "46%"),
            (12.5, "1,250%"),
            (f64::NAN, "—"),
        ] {
            assert_eq!(fmt_percent(ratio), text, "{ratio}");
        }
    }

    #[test]
    fn efficiency_is_over_only_when_it_shows_as_over() {
        assert!(!is_over(1.0));
        assert!(!is_over(1.004), "shown as 100%");
        assert!(is_over(1.01));
    }

    #[test]
    fn efficiency_detail_names_unknown_parts_and_the_risk() {
        assert_eq!(
            efficiency_detail(Some(0.5), None),
            "CPU 50%, memory unknown (usage as a share of requests)"
        );
        let over = efficiency_detail(Some(0.5), Some(1.5));
        assert!(over.starts_with("CPU 50%, memory 150%"));
        assert!(over.contains("too low"), "{over}");
    }

    #[test]
    fn placeholder_namespaces_get_a_readable_name() {
        assert_eq!(namespace_label("kube-system"), "kube-system");
        assert_eq!(namespace_label(IDLE), "Idle capacity");
        assert_eq!(namespace_label("__unmounted__"), "Unmounted volumes");
        assert_eq!(namespace_label("__other__"), "__other__");
    }

    #[test]
    fn bucket_times_are_utc() {
        // 2024-02-29 23:00 UTC, and the midnights around it.
        let hour = 1_709_247_600_000;
        let midnight = 1_709_164_800_000;
        assert_eq!(
            bucket_period(hour, "1h"),
            "Thu 29 Feb, 23:00 to 00:00 UTC".to_string()
        );
        assert_eq!(bucket_tick(hour, "1h"), "23:00");
        assert_eq!(bucket_period(midnight, "1d"), "Thu 29 Feb, UTC day");
        assert_eq!(bucket_tick(midnight, "1d"), "29 Feb");
        // A backend may count days back from now instead of from midnight.
        assert_eq!(
            bucket_period(hour, "1d"),
            "29 Feb 23:00 to 1 Mar 23:00 UTC".to_string()
        );
    }

    #[test]
    fn age_is_rounded_down() {
        for (seconds, text) in [
            (20, "less than a minute"),
            (60, "1 minute"),
            (179, "2 minutes"),
            (3600, "1 hour"),
            (7300, "2 hours"),
        ] {
            assert_eq!(fmt_age(Duration::from_secs(seconds)), text);
        }
    }

    #[test]
    fn idle_counts_towards_the_total_only_when_included() {
        let costs = allocation(&[("a", 6.0), (IDLE, 4.0), ("__unmounted__", 0.0)]);
        assert_eq!(shown_total(&costs, false), 6.0);
        assert_eq!(shown_total(&costs, true), 10.0);
        assert_eq!(idle_cost(&costs), Some(4.0));
        assert_eq!(idle_cost(&allocation(&[("a", 6.0)])), None);
        assert_eq!(namespace_count(&costs), 1);
    }

    #[test]
    fn there_is_no_share_of_nothing() {
        assert_eq!(share(1.0, 4.0), Some(0.25));
        assert_eq!(share(0.0, 0.0), None);
    }

    #[test]
    fn the_most_expensive_namespaces_get_colors_in_order() {
        let costs = allocation(&[
            (IDLE, 50.0),
            ("a", 9.0),
            ("b", 8.0),
            ("c", 7.0),
            ("d", 6.0),
            ("e", 5.0),
            ("f", 4.0),
        ]);
        let assigned = assign_slots(&Slots::default(), &costs);
        assert_eq!(assigned, slots(&["a", "b", "c", "d", "e"]));
        let free = allocation(&[("a", 1.0), ("free", 0.0)]);
        assert_eq!(assign_slots(&Slots::default(), &free), slots(&["a"]));
    }

    #[test]
    fn a_namespace_keeps_its_color_while_it_is_shown() {
        let before = slots(&["a", "b", "c", "d", "e"]);
        let now = allocation(&[
            ("new", 9.0),
            ("e", 8.0),
            ("c", 7.0),
            ("b", 6.0),
            ("a", 5.0),
            ("d", 4.0),
        ]);
        assert_eq!(
            assign_slots(&before, &now),
            slots(&["a", "b", "c", "new", "e"])
        );
    }

    #[test]
    fn entries_combine_the_rest_and_put_idle_last() {
        let costs = allocation(&[(IDLE, 10.0), ("a", 6.0), ("x", 3.0), ("y", 1.0)]);
        let named = slots(&["", "a"]);
        let without = chart_entries(&costs, &trend(vec![]), &named, false);
        let series: Vec<_> = without.iter().map(|e| (e.series, e.cost)).collect();
        assert_eq!(series, [(Series::Named(1), 6.0), (Series::Other, 4.0)]);
        assert_eq!(without[0].share, Some(0.6));
        assert_eq!(without[1].label, "2 other namespaces");

        let with = chart_entries(&costs, &trend(vec![]), &named, true);
        assert_eq!(with[0].series, without[0].series);
        assert_eq!(with[0].share, Some(0.3));
        assert_eq!((with[2].series, with[2].cost), (Series::Idle, 10.0));
        assert!(with[0].namespace.is_some() && with[1].namespace.is_none());
    }

    #[test]
    fn a_namespace_only_the_trend_knows_is_not_lost() {
        let costs = allocation(&[("a", 6.0)]);
        let over_time = trend(vec![bucket(&[("a", 1.0), ("gone", 2.0)])]);
        let named = slots(&["a"]);
        let entries = chart_entries(&costs, &over_time, &named, false);
        assert_eq!(entries[1].series, Series::Other);
        assert_eq!(
            bucket_costs(&over_time.buckets[0], &named, &entries),
            [1.0, 2.0]
        );
    }

    #[test]
    fn a_bucket_is_split_over_the_entries() {
        let costs = allocation(&[(IDLE, 5.0), ("a", 3.0), ("b", 2.0), ("c", 1.0)]);
        let named = slots(&["a"]);
        let one = bucket(&[("a", 3.0), ("b", 2.0), ("c", 1.0), (IDLE, 5.0)]);
        let split = |idle| {
            let entries = chart_entries(&costs, &trend(vec![one.clone()]), &named, idle);
            bucket_costs(&one, &named, &entries)
        };
        assert_eq!(split(false), [3.0, 3.0]);
        assert_eq!(split(true), [3.0, 3.0, 5.0]);
        let entries = chart_entries(&costs, &trend(vec![]), &named, true);
        assert_eq!(bucket_costs(&bucket(&[]), &named, &entries), [0.0; 3]);
    }

    #[test]
    fn segments_stack_without_gaps_and_skip_what_cannot_be_drawn() {
        let segments = stack(&[2.0, 0.0, -1.0, 3.0], 10.0);
        let expected = [(0, 0.0, 20.0), (3, 20.0, 30.0)];
        assert_eq!(segments.len(), expected.len());
        for (segment, (entry, bottom, height)) in segments.iter().zip(expected) {
            assert_eq!(segment.entry, entry);
            assert!((segment.bottom - bottom).abs() < 1e-9);
            assert!((segment.height - height).abs() < 1e-9);
        }
        assert!(stack(&[1.0], 0.0).is_empty());
    }

    #[test]
    fn the_axis_uses_round_steps_and_covers_the_maximum() {
        assert_eq!(axis_ticks(7.0), [0.0, 2.0, 4.0, 6.0, 8.0]);
        assert_eq!(axis_ticks(4.0), [0.0, 1.0, 2.0, 3.0, 4.0]);
        assert_eq!(axis_ticks(0.0), [0.0, 1.0]);
        for max in [0.00031, 0.3, 11.0, 99.9, 123456.0] {
            let ticks = axis_ticks(max);
            assert!(*ticks.last().unwrap() >= max, "{max}: {ticks:?}");
            assert!((3..=6).contains(&ticks.len()), "{max}: {ticks:?}");
        }
    }

    #[test]
    fn axis_labels_have_the_decimals_their_step_needs() {
        assert_eq!(fmt_tick(4000.0, 2000.0), "$4,000");
        assert_eq!(fmt_tick(1.5, 0.5), "$1.50");
        assert_eq!(fmt_tick(0.004, 0.002), "$0.004");
        assert_eq!(fmt_tick(0.0, 0.002), "$0");
    }

    #[test]
    fn arrow_keys_walk_the_buckets() {
        use Key::{ArrowLeft, ArrowRight, End, Escape, Home, Tab};
        for (from, key, to) in [
            (None, ArrowRight, Some(Some(0))),
            (None, ArrowLeft, Some(Some(2))),
            (Some(0), ArrowLeft, Some(Some(0))),
            (Some(1), ArrowRight, Some(Some(2))),
            (Some(2), ArrowRight, Some(Some(2))),
            (Some(2), Home, Some(Some(0))),
            (Some(0), End, Some(Some(2))),
            (Some(1), Escape, Some(None)),
            (Some(1), Tab, None),
        ] {
            assert_eq!(moved(from, &key, 3), to, "{from:?} {key:?}");
        }
        assert_eq!(moved(None, &ArrowRight, 0), None);
    }

    fn sorted(column: Column, descending: bool) -> Vec<String> {
        let mut rows = vec![
            namespace("b", 2.0, None),
            namespace("C", 3.0, Some(0.2)),
            namespace("a", 1.0, Some(1.4)),
            namespace("d", 5.0, None),
        ];
        sort_rows(&mut rows, Sort { column, descending });
        rows.into_iter().map(|row| row.namespace).collect()
    }

    #[test]
    fn unknown_efficiency_is_last_in_both_directions() {
        assert_eq!(sorted(Column::Efficiency, true), ["a", "C", "d", "b"]);
        assert_eq!(sorted(Column::Efficiency, false), ["C", "a", "d", "b"]);
    }

    #[test]
    fn rows_sort_by_any_column() {
        assert_eq!(sorted(Column::Namespace, false), ["a", "b", "C", "d"]);
        assert_eq!(sorted(Column::Namespace, true), ["d", "C", "b", "a"]);
        for column in [Column::Cpu, Column::Memory, Column::Total] {
            assert_eq!(sorted(column, true), ["d", "C", "b", "a"]);
            assert_eq!(sorted(column, false), ["a", "b", "C", "d"]);
        }
        // All equal, so the most expensive comes first.
        assert_eq!(sorted(Column::Storage, false), ["d", "C", "b", "a"]);
    }

    #[test]
    fn a_header_click_reverses_or_starts_with_the_useful_end() {
        let start = Sort {
            column: Column::Total,
            descending: true,
        };
        assert!(!start.clicked(Column::Total).descending);
        assert!(start.clicked(Column::Cpu).descending);
        assert!(!start.clicked(Column::Namespace).descending);
    }

    #[test]
    fn rates_must_be_finite_and_in_range() {
        assert_eq!(parse_rate("  ", None), Ok(None));
        assert_eq!(parse_rate(" 0.05 ", None), Ok(Some(0.05)));
        assert_eq!(parse_rate("0", Some(1.0)), Ok(Some(0.0)));
        assert_eq!(parse_rate("1", Some(1.0)), Ok(Some(1.0)));
        for text in ["-1", "NaN", "inf", "1e999", "0,05", "$1"] {
            assert!(parse_rate(text, None).is_err(), "{text}");
        }
        assert!(parse_rate("1.01", Some(1.0)).is_err());
        assert_eq!(parse_rate("1.01", None), Ok(Some(1.01)));
    }

    #[test]
    fn each_state_has_its_view() {
        let detected = Detection::Detected {
            provider_id: "opencost".to_string(),
            display_name: "OpenCost".to_string(),
            handle: None,
            measured: true,
        };
        let failed = Detection::Failed("denied".to_string());
        assert_eq!(view("24h", None, None, None), View::Looking);
        assert_eq!(view("24h", Some(&Detection::Off), None, None), View::Off);
        assert_eq!(
            view("24h", Some(&failed), None, None),
            View::CheckFailed("denied")
        );
        assert_eq!(
            view("24h", Some(&Detection::NotDetected), None, None),
            View::NoSource
        );
        assert_eq!(view("24h", Some(&detected), None, None), View::Loading);
        assert_eq!(
            view("24h", Some(&detected), None, Some("down")),
            View::ReadFailed("down")
        );
        let empty = figures(&[("a", 0.0)]);
        assert_eq!(
            view("24h", Some(&detected), Some(&empty), None),
            View::NoCost(&empty)
        );
    }

    #[test]
    fn figures_outlast_problems_but_not_a_change_of_window() {
        let figures = figures(&[("a", 1.0)]);
        let failed = Detection::Failed("denied".to_string());
        for detection in [None, Some(&failed), Some(&Detection::NotDetected)] {
            assert_eq!(
                view("24h", detection, Some(&figures), Some("denied")),
                View::Figures(&figures)
            );
        }
        assert_eq!(view("7d", None, Some(&figures), None), View::Looking);
    }
}
