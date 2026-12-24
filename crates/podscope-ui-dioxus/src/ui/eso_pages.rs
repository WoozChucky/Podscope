//! The External Secrets dashboard: figures, what needs attention, stores,
//! operator events and managed Secrets.

use dioxus::prelude::*;
use podscope_core::eso_view::{
    self, open_url, EsoDashboard, EsoMessage, EsoStatus, GETTING_STARTED,
};
use podscope_core::integration_table::Source;

use crate::app::Page;
use crate::eso::EsoView;
use crate::k8s::ClusterConn;
use crate::part::use_part;
use crate::ui::board::{board, Links, SECTIONS};
use crate::ui::grid_view::use_grid_views;
use crate::ui::integration_list::not_installed;
use crate::ui::loading::LoadingIndicator;
use crate::ui::object_menu::Jump;

#[component]
pub fn EsoDashboardPage(
    conn: ClusterConn,
    on_navigate: EventHandler<Page>,
    on_jump: EventHandler<Jump>,
) -> Element {
    let page = use_part(|| EsoDashboard::new(conn), |_, ()| {});
    let grids = use_grid_views(SECTIONS, move |(section, message)| {
        page.send(EsoMessage::Grid(section, message));
    });
    let state = page.read();
    let content = match state.status() {
        EsoStatus::NotInstalled => {
            let source = Source::ExternalSecrets(EsoView::Dashboard);
            return not_installed(source.title(), source);
        }
        EsoStatus::NotAllowed => not_allowed(),
        EsoStatus::Unused => nothing_created(),
        EsoStatus::Known(known) => {
            let links = Links {
                on_navigate,
                on_jump,
            };
            board(known, &grids, links)
        }
        EsoStatus::Failed => rsx! {
            div { class: "page-placeholder", {eso_view::NOT_LOADED} }
        },
        EsoStatus::Loading => rsx! {
            LoadingIndicator { message: eso_view::LOADING }
        },
    };
    rsx! {
        div { class: "page",
            div { class: "page-toolbar",
                h2 { {EsoView::Dashboard.title()} }
                if let Some(text) = state.stale_text() {
                    span { class: "toolbar-meta", role: "status", {text} }
                }
            }
            if let Some(error) = &state.error {
                div { class: "page-error", "{error}" }
            }
            div { class: "page-body", {content} }
        }
    }
}

fn not_allowed() -> Element {
    rsx! {
        div { class: "page-placeholder",
            div { {eso_view::NOT_ALLOWED} }
            div { class: "dim", style: "margin: 8px auto 0; max-width: 520px;",
                {eso_view::NOT_ALLOWED_HINT}
            }
        }
    }
}

fn nothing_created() -> Element {
    rsx! {
        div { class: "page-placeholder",
            div { {eso_view::NOTHING_CREATED} }
            div { class: "dim", style: "margin: 8px auto 12px; max-width: 520px;",
                {eso_view::NOTHING_CREATED_HINT}
            }
            button { class: "btn-link", onclick: move |_| open_url(GETTING_STARTED),
                {eso_view::OPEN_GUIDE}
            }
        }
    }
}
