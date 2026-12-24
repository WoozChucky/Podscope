//! The dashboards of Flux and External Secrets, drawn from
//! [`podscope_core::dashboard`]: cards with numbers that lead to the pages, and
//! tables whose rows lead to the objects.

use dioxus::prelude::*;
use podscope_core::dashboard::{Board, Card, Section};
use podscope_core::grid::{Cell, Grid, Shown};
use podscope_core::rows::CellView;

use crate::app::Page;
use crate::ui::grid_view::{cell_order, fill_cell, grid_cell, GridView, Look};
use crate::ui::object_menu::Jump;

/// More tables than any of the dashboards has.
pub const SECTIONS: usize = 6;

/// Where the cards and the rows lead.
#[derive(Clone, Copy, PartialEq)]
pub struct Links {
    pub on_navigate: EventHandler<Page>,
    pub on_jump: EventHandler<Jump>,
}

/// `grids` has one for each table, from
/// [`use_grid_views`](crate::ui::grid_view::use_grid_views).
pub fn board(board: &Board, grids: &[GridView], links: Links) -> Element {
    debug_assert!(board.sections.len() <= grids.len());
    let sections = board.sections.iter().zip(grids);
    rsx! {
        if let Some(warning) = &board.warning {
            div { class: "page-status warn board-warning", role: "status", "{warning}" }
        }
        div { class: "board-cards",
            for card in &board.cards {
                {card_button(card, links)}
            }
        }
        for (section, grid) in sections {
            {section_view(section, *grid, links)}
        }
    }
}

fn card_button(card: &Card, links: Links) -> Element {
    let page = card.page.clone();
    rsx! {
        button {
            key: "{card.label}",
            r#type: "button",
            class: "ov-card board-card",
            title: "Open {card.label}",
            onclick: move |_| links.on_navigate.call(page.clone()),
            span { class: "ov-count board-count",
                if let Some(state) = card.state {
                    span { class: "status-dot {state}" }
                }
                "{card.count}"
            }
            span { class: "ov-label", {card.label} }
            span { class: "board-detail", "{card.detail}" }
        }
    }
}

fn section_view(section: &Section, view: GridView, links: Links) -> Element {
    let sheet = &section.sheet;
    let columns = cell_order(&sheet.grid);
    rsx! {
        section { key: "{section.title}", class: "board-section",
            div { class: "section-head",
                h3 { class: "ov-section-title",
                    {section.title}
                    if section.badge > 0 {
                        span { class: "ov-warn-badge", "{section.badge}" }
                    }
                }
                if !sheet.is_empty() {
                    {view.chooser(&sheet.grid)}
                }
            }
            if let Some(note) = &section.note {
                div { class: "page-note", "{note}" }
            }
            if !sheet.is_empty() {
                {view.boxed(&sheet.grid, Look::default(), rsx! {
                    tbody {
                        for (place, (jump, cells)) in sheet.shown().enumerate() {
                            {board_row(place, jump, cells, &sheet.grid, &columns, links)}
                        }
                    }
                })}
            }
            if let Some(more) = &section.more {
                div { class: "page-note", "{more}" }
            }
        }
    }
}

fn board_row(
    place: usize,
    jump: &Jump,
    cells: &[Cell],
    grid: &Grid,
    columns: &[Shown],
    links: Links,
) -> Element {
    let jump = jump.clone();
    let cell = |column: &Shown| {
        let view = &cells[column.index].view;
        // Messages say what to do, so they get a few lines.
        match grid.columns()[column.index].takes_rest {
            true => long_cell(view),
            false => grid_cell(view, column),
        }
    };
    rsx! {
        tr {
            key: "{place}",
            onclick: move |_| links.on_jump.call(jump.clone()),
            {columns.iter().map(cell)}
            {fill_cell()}
        }
    }
}

fn long_cell(cell: &CellView) -> Element {
    rsx! {
        td { title: (!cell.text.is_empty()).then(|| cell.text.clone()),
            div { class: "cell-lines {cell.class}", "{cell.text}" }
        }
    }
}
