//! What Podscope does, without a UI toolkit: pages, sessions, commands and the
//! state of each view. The front ends draw it.

use podscope_integrations::{eso, flux};
use podscope_kube::{cluster_issues, discovery};
use podscope_settings as settings;

pub mod actions;
pub mod ansi;
pub mod ask_ai;
pub mod background_prompts;
pub mod blocked;
pub mod capacity_view;
pub mod charts;
pub mod chat;
pub mod clipboard;
pub mod clusters;
pub mod copy_files;
pub mod cost_page;
pub mod cost_view;
pub mod dashboard;
pub mod debug_container;
pub mod dock;
pub mod eso_view;
pub mod example;
pub mod extensions;
pub mod flux_view;
pub mod grid;
pub mod helm_forms;
pub mod helm_releases;
pub mod helm_view;
pub mod integration_table;
pub mod interface;
pub mod k8s;
pub mod links;
pub mod log_view;
pub mod logs;
pub mod main_window;
pub mod markdown;
pub mod metrics_page;
pub mod model;
pub mod navigation;
pub mod node_view;
pub mod notice;
pub mod object_details;
pub mod object_menu;
pub mod object_metrics;
pub mod object_panel;
pub mod overview;
pub mod page;
pub mod palette;
pub mod port_forward_view;
pub mod processes;
pub mod read_only;
pub mod rescue;
pub mod resource_table;
pub mod restart;
pub mod review;
pub mod review_dialog;
pub mod rows;
pub mod selection;
pub mod symbols;
pub mod terminal;
pub mod terminal_session;
pub mod terminal_view;
pub mod theme;
pub mod update_view;
pub mod updates;
pub mod view_cache;
pub mod watch;
pub mod workspace;
pub mod yaml;

/// Names of keys, for the front ends to say what was pressed.
pub use keyboard_types;

#[cfg(any(test, feature = "test-support"))]
pub mod test_support;
