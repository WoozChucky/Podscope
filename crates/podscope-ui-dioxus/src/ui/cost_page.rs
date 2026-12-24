//! Cost monitoring page: what the cluster costs per namespace and over time.

use std::rc::Rc;

use dioxus::prelude::*;
use podscope_core::cost_view::{
    bucket_tick, efficiency_detail, efficiency_note, fetch, fmt_age, fmt_if_measured, fmt_percent,
    fmt_tick, fmt_usd, is_over, known_provider, moved, namespace_label, no_cost_text,
    node_prices_note, parse_rate, provider_hint, provider_label, reading_text, refresh_after,
    save_settings, stack, stats, table_rows, totals_note, view, window_label, Chart, Column, Entry,
    Figures, RateTexts, Readout, Request, Series, Slots, Sort, View, FAILURES_BEFORE_SEARCH,
    INSTALL_URL, MAX_DISCOUNT, NAMED, OVER_MARK, OVER_REQUESTS, PROVIDERS, RETRY,
};

use crate::cost::{self, estimate, Detection};
use crate::k8s::ClusterConn;
use crate::settings::{self, RateOverrides, PROVIDER_AUTO};
use crate::ui::loading::LoadingIndicator;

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
    let sort = use_signal(Sort::default);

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
                            message: reading_text(window),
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
                                "{no_cost_text(figures, window)}"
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
                        {stat_row(figures, include_idle())}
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

fn stat_row(figures: &Figures, include_idle: bool) -> Element {
    let stats = stats(figures, include_idle);
    rsx! {
        div { class: "cost-stats",
            Stat { label: "Total cost", value: stats.total, note: stats.total_note }
            Stat { label: "Idle cost", value: stats.idle, note: stats.idle_note }
            EfficiencyStat { label: "CPU efficiency", efficiency: stats.cpu_efficiency }
            EfficiencyStat { label: "Memory efficiency", efficiency: stats.memory_efficiency }
            Stat {
                label: "Namespaces",
                value: stats.namespaces.to_string(),
                note: "With recorded costs",
            }
            Stat { label: "Source", value: figures.source.clone(), note: stats.kind }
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
            span { class: "cost-stat-note", "{efficiency_note(efficiency)}" }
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
    let trend = &figures.trend;
    let chart = Chart::new(&figures, include_idle);
    let count = chart.columns.len();
    // A refresh can bring fewer buckets than were there before.
    let active = selected().filter(|index| *index < count);
    let readout = active.map(|index| chart.readout(trend, index));
    let Chart {
        entries,
        columns,
        ticks,
        top,
        label_every,
        unit,
    } = chart;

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
    let rows = table_rows(&figures, include_idle, sort());
    let any_over = rows.iter().any(|row| row.efficiency.is_some_and(is_over));
    let measured = figures.measured;
    rsx! {
        div { class: "ov-section-title", "Cost by namespace" }
        table { class: "res-table cost-table",
            thead {
                tr {
                    for column in Column::ALL {
                        th {
                            key: "{column.label()}",
                            class: if column != Column::Namespace { "num" },
                            aria_sort: aria_sort(sort(), column),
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
                        td { class: "num", "{fmt_if_measured(row.pv_cost, measured)}" }
                        td { class: "num", "{fmt_if_measured(row.network_cost, measured)}" }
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
                "{totals_note(measured)}"
            }
        }
    }
}

fn aria_sort(sort: Sort, column: Column) -> &'static str {
    match (sort.column == column, sort.descending) {
        (false, _) => "none",
        (true, true) => "descending",
        (true, false) => "ascending",
    }
}

// ----------------------------------------------------- settings dialog ---

#[component]
fn CostSettingsDialog(on_close: EventHandler<()>, on_saved: EventHandler<()>) -> Element {
    let saved = use_hook(|| Rc::new(settings::load_cost()));
    let mut provider = use_signal(|| known_provider(&saved.provider).to_string());
    let texts = RateTexts::new(&saved.rates);
    let cpu = use_signal(|| texts.cpu.clone());
    let memory = use_signal(|| texts.memory.clone());
    let gpu = use_signal(|| texts.gpu.clone());
    let discount = use_signal(|| texts.discount.clone());
    let mut dialog = use_signal(|| None::<Rc<MountedData>>);

    let rates = move || -> Result<RateOverrides, String> {
        let texts = RateTexts {
            cpu: cpu.read().clone(),
            memory: memory.read().clone(),
            gpu: gpu.read().clone(),
            discount: discount.read().clone(),
        };
        texts.parse()
    };
    let on_submit = move |ev: FormEvent| {
        ev.prevent_default();
        let Ok(rates) = rates() else {
            return;
        };
        save_settings(provider(), rates);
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
    let hint = provider_hint(&chosen);
    let defaults = RateTexts::defaults();
    let node_prices = node_prices_note(saved.node_prices.len());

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
                            default: defaults.cpu,
                        }
                        RateField {
                            label: "Memory, per GiB and hour",
                            text: memory,
                            default: defaults.memory,
                        }
                        RateField {
                            label: "GPU, per hour",
                            text: gpu,
                            default: defaults.gpu,
                        }
                        RateField {
                            label: "Spot discount, from 0 to 1",
                            text: discount,
                            default: defaults.discount,
                            max: MAX_DISCOUNT,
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
                    if let Some(note) = node_prices {
                        "{note}"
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
