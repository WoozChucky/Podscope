pub mod ai_chat;
pub mod board;
pub mod capacity;
pub mod close_guard;
pub mod cluster_manager;
pub mod context_menu;
pub mod cost_page;
pub mod dialog_keys;
pub mod dock;
pub mod eso_pages;
pub mod flux_pages;
pub mod grid_view;
pub mod helm_details;
pub mod helm_ops;
pub mod helm_releases;
pub mod icons;
pub mod integration_list;
pub mod links;
pub mod loading;
pub mod markdown;
pub mod metrics_page;
pub mod node_details;
pub mod node_metrics;
pub mod node_pods;
pub mod notice;
pub mod object_details;
pub mod object_menu;
pub mod overview;
pub mod palette;
pub mod placeholder;
pub mod pod_logs;
pub mod pod_metrics_history;
pub mod pod_terminal;
pub mod port_forwards;
pub mod resizable_panel;
pub mod resource_list;
pub mod shell;
pub mod table_view;
pub mod text_box;
pub mod update;
pub mod yaml;
pub mod yaml_editor;

use dioxus::prelude::*;

/// Gives a field the focus as soon as it is there. A page follows `autofocus`
/// only once, so a dialog that opens again would be without.
pub(crate) fn focus(field: Event<MountedData>) {
    spawn(async move {
        let _ = field.data().set_focus(true).await;
    });
}
