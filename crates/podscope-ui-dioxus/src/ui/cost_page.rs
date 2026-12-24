//! Cost monitoring page: what the cluster costs per namespace and over time,
//! drawn from [`podscope_core::cost_page`].

use std::rc::Rc;

use dioxus::prelude::*;
use podscope_core::cost_page::{
    chart_label, chart_title, retry_text, CostMessage as M, CostPage, Rate, SettingsClosed, Shown,
    CHANGE_SETTINGS, CHECK_FAILED, COST_SETTINGS, EFFICIENCY_HINT, ESTIMATE_SOURCE, INCLUDE_IDLE,
    INSTALL, LEGEND, LOOKING, LOOKS_AGAIN, MEASURED_SOURCE, NODE_PRICES_HINT, NO_COSTS, NO_DATA,
    NO_NAMESPACES, NO_SOURCE, NO_SOURCE_HINT, NO_TREND, OFF, OFF_HINT, OPEN_SETTINGS, PERIOD,
    PRICES_HINT, PRICES_LABEL, READ_FAILED, SETTINGS_SCOPE, SOURCE_LABEL, TABLE_TITLE, UTC_NOTE,
};
use podscope_core::cost_view::{
    bucket_tick, efficiency_detail, efficiency_note, efficiency_text, fmt_if_measured, fmt_percent,
    fmt_tick, fmt_usd, is_over, moved, namespace_label, no_cost_text, reading_text, refresh_text,
    stack, totals_note, window_label, Chart, Column, Entry, Figures, Readout, Series, Sort, Stats,
    View, INSTALL_URL, NAMED, OVER_MARK, OVER_REQUESTS, PROVIDERS,
};

use crate::cost::{self, estimate, Trend};
use crate::k8s::ClusterConn;
use crate::part::{use_part, Part};
use crate::ui::loading::LoadingIndicator;

#[component]
pub fn CostMonitoringPage(conn: ClusterConn) -> Element {
    let mut settings_button = use_signal(|| None::<Rc<MountedData>>);
    let page = use_part(
        || CostPage::new(conn.client.clone()),
        move |_, SettingsClosed| {
            if let Some(button) = settings_button.peek().clone() {
                spawn(async move {
                    let _ = button.set_focus(true).await;
                });
            }
        },
    );
    let state = page.read();
    let window = state.window();
    rsx! {
        div { class: "page",
            div { class: "page-toolbar cost-toolbar",
                h2 { "Cost Monitoring" }
                div { class: "cost-windows", role: "group", aria_label: PERIOD,
                    for name in cost::WINDOWS {
                        button {
                            key: "{name}",
                            r#type: "button",
                            class: "btn cost-window",
                            aria_pressed: "{name == window}",
                            onclick: move |_| page.send(M::Window(name)),
                            "{window_label(name)}"
                        }
                    }
                }
                label { class: "cost-idle-toggle",
                    input {
                        r#type: "checkbox",
                        checked: state.include_idle(),
                        onchange: move |ev| page.send(M::IncludeIdle(ev.checked())),
                    }
                    {INCLUDE_IDLE}
                }
                div { class: "toolbar-spacer" }
                span { class: "toolbar-meta", "{refresh_text(window)}" }
                button {
                    r#type: "button",
                    class: "btn",
                    onmounted: move |ev| settings_button.set(Some(ev.data())),
                    onclick: move |_| page.send(M::OpenSettings),
                    {COST_SETTINGS}
                }
            }
            div { class: "page-body", {content(&state, page)} }
            if state.settings.is_some() {
                CostSettingsDialog { page }
            }
        }
    }
}

fn content(state: &CostPage, page: Part<CostPage>) -> Element {
    let window = state.window();
    match state.view() {
        View::Looking => rsx! {
            LoadingIndicator { message: LOOKING }
        },
        View::Off => rsx! {
            Notice { title: OFF,
                p { {OFF_HINT} }
                button {
                    r#type: "button",
                    class: "btn primary",
                    onclick: move |_| page.send(M::OpenSettings),
                    {OPEN_SETTINGS}
                }
            }
        },
        View::CheckFailed(error) => rsx! {
            Notice { title: CHECK_FAILED,
                p { class: "cost-notice-error", "{error}" }
                {retry_button(state, page)}
            }
        },
        View::NoSource => no_source(state, page),
        View::Loading => rsx! {
            LoadingIndicator { message: reading_text(window) }
        },
        View::ReadFailed(error) => rsx! {
            Notice { title: READ_FAILED,
                p { class: "cost-notice-error", "{error}" }
                {retry_button(state, page)}
            }
        },
        View::NoCost(figures) => rsx! {
            {stale(state, page)}
            Notice { title: NO_COSTS,
                p { "{no_cost_text(figures, window)}" }
            }
        },
        View::Figures(figures) => rsx! {
            {stale(state, page)}
            if !figures.measured {
                div { class: "cost-estimate", role: "note",
                    strong { "{estimate::QUALIFIER}. " }
                    "{estimate::EXPLANATION}"
                }
            }
            if let Some(shown) = state.shown() {
                {stat_row(figures, &shown.stats)}
                CostChart { chart: shown.chart.clone(), trend: figures.trend.clone() }
                {cost_table(shown, figures.measured, state.sort(), page)}
            }
        },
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

fn retry_button(state: &CostPage, page: Part<CostPage>) -> Element {
    let searching = state.searching();
    rsx! {
        button {
            r#type: "button",
            class: "btn",
            disabled: searching,
            onclick: move |_| page.send(M::Retry),
            {retry_text(searching)}
        }
    }
}

/// Shown above figures that could not be refreshed.
fn stale(state: &CostPage, page: Part<CostPage>) -> Element {
    let Some((title, error)) = state.stale() else {
        return rsx! {};
    };
    rsx! {
        div { class: "page-status warn cost-stale", role: "status",
            div {
                strong { "{title}" }
                div { "{error}" }
            }
            {retry_button(state, page)}
        }
    }
}

fn no_source(state: &CostPage, page: Part<CostPage>) -> Element {
    rsx! {
        Notice { title: NO_SOURCE,
            if let Some(text) = state.limited_text() {
                p {
                    "{text}"
                    button {
                        r#type: "button",
                        class: "btn-link",
                        onclick: move |_| page.send(M::OpenSettings),
                        {CHANGE_SETTINGS}
                    }
                }
            }
            p { {NO_SOURCE_HINT} }
            ul {
                li {
                    strong { {MEASURED_SOURCE.0} }
                    {MEASURED_SOURCE.1}
                    a { href: INSTALL_URL, {INSTALL} }
                }
                li {
                    strong { {ESTIMATE_SOURCE.0} }
                    {ESTIMATE_SOURCE.1}
                }
            }
            p { {LOOKS_AGAIN} }
            {retry_button(state, page)}
        }
    }
}

// ------------------------------------------------------------- figures ---

fn stat_row(figures: &Figures, stats: &Stats) -> Element {
    rsx! {
        div { class: "cost-stats",
            Stat { label: "Total cost", value: stats.total.clone(), note: stats.total_note.clone() }
            Stat { label: "Idle cost", value: stats.idle.clone(), note: stats.idle_note.clone() }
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
                span { class: "cost-over", title: OVER_REQUESTS, "{efficiency_text(Some(value))}" }
            },
            Some(_) => rsx! { "{efficiency_text(value)}" },
            None => rsx! { span { class: "dim", "{efficiency_text(value)}" } },
        }
    }
}

#[component]
fn CostChart(chart: Chart, trend: Trend) -> Element {
    let mut selected = use_signal(|| None::<usize>);
    let count = chart.columns.len();
    // A refresh can bring fewer buckets than were there before.
    let active = selected().filter(|index| *index < count);
    let readout = active.map(|index| chart.readout(&trend, index));
    let (title, label) = (chart_title(&chart), chart_label(&chart));
    let Chart {
        entries,
        columns,
        ticks,
        top,
        label_every,
        ..
    } = chart;

    rsx! {
        div { class: "ov-section-title", "{title}" }
        div { class: "cost-panel",
            if count == 0 {
                p { class: "dim cost-chart-empty",
                    {NO_TREND}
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
                        aria_label: "{label}",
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
                    div { class: "cost-axis-note", {UTC_NOTE} }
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
                div { class: "dim", {NO_DATA} }
            }
        }
    }
}

fn legend(entries: &[Entry]) -> Element {
    rsx! {
        table { class: "cost-legend",
            thead {
                tr {
                    for (index, name) in LEGEND.into_iter().enumerate() {
                        th { class: if index > 0 { "num" }, {name} }
                    }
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

fn cost_table(shown: &Shown, measured: bool, sort: Sort, page: Part<CostPage>) -> Element {
    let rows = &shown.rows;
    rsx! {
        div { class: "ov-section-title", {TABLE_TITLE} }
        table { class: "res-table cost-table",
            thead {
                tr {
                    for column in Column::ALL {
                        th {
                            key: "{column.label()}",
                            class: if column != Column::Namespace { "num" },
                            aria_sort: aria_sort(sort, column),
                            button {
                                r#type: "button",
                                class: "cost-sort",
                                onclick: move |_| page.send(M::Sort(column)),
                                if column == Column::Namespace { "{column.label()}" }
                                span { class: "cost-sort-arrow", aria_hidden: "true", {sort.arrow(column)} }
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
                p { {NO_NAMESPACES} }
            }
            if shown.any_over() {
                p { span { class: "cost-over", "{OVER_MARK} " } "{OVER_REQUESTS}" }
            }
            p {
                {EFFICIENCY_HINT}
                {totals_note(measured)}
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
fn CostSettingsDialog(page: Part<CostPage>) -> Element {
    let mut dialog = use_signal(|| None::<Rc<MountedData>>);
    let focus_dialog = move || {
        if let Some(dialog) = dialog.peek().clone() {
            spawn(async move {
                let _ = dialog.set_focus(true).await;
            });
        }
    };
    let state = page.read();
    // The page takes the dialog away when it closes.
    let Some(form) = &state.settings else {
        return rsx! {};
    };

    rsx! {
        div { class: "modal-backdrop", onclick: move |_| page.send(M::CloseSettings) }
        // Focus that leaves the dialog comes back, so Escape always works.
        div { tabindex: "0", onfocus: move |_| focus_dialog() }
        div {
            class: "modal cost-settings",
            role: "dialog",
            aria_modal: "true",
            aria_label: COST_SETTINGS,
            tabindex: "-1",
            onmounted: move |ev| {
                dialog.set(Some(ev.data()));
                focus_dialog();
            },
            onkeydown: move |ev| {
                if ev.key() == Key::Escape {
                    ev.prevent_default();
                    ev.stop_propagation();
                    page.send(M::CloseSettings);
                }
            },
            div { class: "modal-title", {COST_SETTINGS} }
            p { class: "modal-text", {SETTINGS_SCOPE} }
            form {
                onsubmit: move |ev: FormEvent| {
                    ev.prevent_default();
                    page.send(M::SaveSettings);
                },
                label { class: "settings-section cost-field",
                    span { class: "settings-label", {SOURCE_LABEL} }
                    select {
                        class: "ctx-select",
                        onchange: move |ev| page.send(M::Provider(ev.value())),
                        for (id, label, _) in PROVIDERS {
                            option { key: "{id}", value: id, selected: id == form.provider, "{label}" }
                        }
                    }
                }
                div { class: "settings-hint", {form.hint()} }
                fieldset { class: "settings-section cost-rates",
                    legend { class: "settings-label", {PRICES_LABEL} }
                    div { class: "helm-form",
                        for rate in Rate::ALL {
                            RateField {
                                key: "{rate.label()}",
                                rate,
                                text: form.text(rate),
                                error: form.error(rate),
                                page,
                            }
                        }
                    }
                    div { class: "settings-hint", {PRICES_HINT} }
                }
                div { class: "settings-hint",
                    for (text, is_code) in NODE_PRICES_HINT {
                        if is_code {
                            span { class: "mono", {text} }
                        } else {
                            {text}
                        }
                    }
                    if let Some(note) = form.node_prices() {
                        "{note}"
                    }
                }
                div { class: "modal-buttons",
                    button {
                        r#type: "button",
                        class: "btn",
                        onclick: move |_| page.send(M::CloseSettings),
                        "Cancel"
                    }
                    button {
                        r#type: "submit",
                        class: "btn primary",
                        disabled: !form.can_save(),
                        "Save"
                    }
                }
            }
        }
        div { tabindex: "0", onfocus: move |_| focus_dialog() }
    }
}

#[component]
fn RateField(rate: Rate, text: String, error: Option<String>, page: Part<CostPage>) -> Element {
    rsx! {
        div { class: "helm-field",
            label {
                span { class: "settings-label", {rate.label()} }
                input {
                    class: "text-input",
                    r#type: "text",
                    inputmode: "decimal",
                    placeholder: rate.default_text(),
                    aria_invalid: "{error.is_some()}",
                    value: "{text}",
                    oninput: move |ev| page.send(M::Rate(rate, ev.value())),
                }
            }
            if let Some(error) = &error {
                div { class: "cost-field-error", role: "alert", "{error}" }
            }
        }
    }
}
