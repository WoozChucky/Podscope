//! Metrics page: current CPU/memory usage per node and pod (metrics.k8s.io),
//! with sparkline history sampled client-side while the page is open.

use dioxus::prelude::*;
use podscope_core::charts::{sparkline_heights, UsageRow, WAITING};
use podscope_core::grid::{Cell, Shown};
use podscope_core::metrics_page::{
    MetricsMessage, MetricsPage as Page, UsageOf, CPU_TREND, HINT, MEMORY_TREND, SOURCE_TEXT,
};

use crate::k8s::ClusterConn;
use crate::part::use_part;
use crate::ui::grid_view::{cell_order, fill_cell, grid_cell, use_grid_view, GridView, Look};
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
    let nodes = use_grid_view(move |message| {
        page.send(MetricsMessage::Grid(UsageOf::Nodes, message));
    });
    let pods = use_grid_view(move |message| {
        page.send(MetricsMessage::Grid(UsageOf::Pods, message));
    });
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
                div { class: "page-note", "{HINT}" }
                {usage_table(&state, UsageOf::Nodes, nodes)}
                {usage_table(&state, UsageOf::Pods, pods)}
            }
        }
    }
}

fn usage_table(page: &Page, of: UsageOf, grid: GridView) -> Element {
    let table = page.table(of);
    let sheet = table.sheet;
    let columns = cell_order(&sheet.grid);
    let look = Look {
        unsorted: &[CPU_TREND, MEMORY_TREND],
        ..Look::default()
    };
    rsx! {
        div { class: "section-head",
            div { class: "ov-section-title", "{table.title}" }
            if !sheet.is_empty() {
                {grid.chooser(&sheet.grid)}
            }
        }
        if let Some(note) = &table.note {
            div { class: error_class(note.is_error), "{note.text}" }
        } else if let Some(text) = table.loading {
            LoadingIndicator { message: text.to_string() }
        }
        if !sheet.is_empty() {
            {grid.boxed(&sheet.grid, look, rsx! {
                tbody {
                    for (row, cells) in sheet.shown() {
                        {metric_row(page, row, cells, &columns)}
                    }
                }
            })}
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
        "page-note"
    }
}

/// One node or pod: its usage now, and how it was while the page was open.
fn metric_row(page: &Page, row: &UsageRow, cells: &[Cell], columns: &[Shown]) -> Element {
    let (cpu, memory) = page.trends(row);
    let cell = |column: &Shown| match column.name.as_str() {
        CPU_TREND => rsx! { td { {sparkline(&cpu, "var(--accent)")} } },
        MEMORY_TREND => rsx! { td { {sparkline(&memory, "var(--ok)")} } },
        _ => grid_cell(&cells[column.index].view, column),
    };
    rsx! {
        tr { key: "{row.key}",
            {columns.iter().map(cell)}
            {fill_cell()}
        }
    }
}

/// Tiny inline SVG line chart, normalized to its own series maximum.
pub(crate) fn sparkline(samples: &[f64], color: &str) -> Element {
    const W: f64 = 120.0;
    const H: f64 = 26.0;
    let Some(heights) = sparkline_heights(samples) else {
        return rsx! { span { class: "dim", title: "{WAITING}", "—" } };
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
