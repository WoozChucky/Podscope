//! The Flux dashboard: how many objects of each kind there are, what needs
//! attention, and what happened lately. Without Flux in the cluster it says so.

use dioxus::prelude::*;
use podscope_core::flux_view::{FluxDashboard, FluxMessage, FluxStatus, LOADING, SUBTITLE, TITLE};
use podscope_core::integration_table::Source;

use crate::app::Page;
use crate::flux::FluxView;
use crate::k8s::ClusterConn;
use crate::part::use_part;
use crate::ui::board::{board, Links, SECTIONS};
use crate::ui::grid_view::use_grid_views;
use crate::ui::integration_list::not_installed;
use crate::ui::object_menu::Jump;

#[component]
pub fn FluxDashboardPage(
    conn: ClusterConn,
    on_navigate: EventHandler<Page>,
    on_jump: EventHandler<Jump>,
) -> Element {
    let page = use_part(|| FluxDashboard::new(conn), |_, ()| {});
    let grids = use_grid_views(SECTIONS, move |(section, message)| {
        page.send(FluxMessage::Grid(section, message));
    });
    let state = page.read();
    let content = match state.status() {
        FluxStatus::Known(known) => {
            let links = Links {
                on_navigate,
                on_jump,
            };
            board(known, &grids, links)
        }
        FluxStatus::NotInstalled => {
            return not_installed(TITLE, Source::Flux(FluxView::Dashboard));
        }
        FluxStatus::Failed(error) => rsx! {
            div { class: "page-error", "{error}" }
        },
        FluxStatus::Loading => rsx! {
            div { class: "page-placeholder",
                div { class: "spinner" }
                div { {LOADING} }
            }
        },
    };
    rsx! {
        div { class: "page",
            div { class: "page-toolbar",
                h2 { {TITLE} }
                span { class: "toolbar-meta", {SUBTITLE} }
            }
            div { class: "page-body", {content} }
        }
    }
}
