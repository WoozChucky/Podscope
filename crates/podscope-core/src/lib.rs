//! What Podscope does, without a UI toolkit: pages, sessions, commands and the
//! state of each view. The front ends draw it.

use podscope_integrations::{eso, flux};
use podscope_kube::{cluster_issues, discovery};
use podscope_settings as settings;

pub mod actions;
pub mod ansi;
pub mod extensions;
pub mod k8s;
pub mod overview;
pub mod page;
pub mod rows;
pub mod terminal;
pub mod updates;
pub mod view_cache;
pub mod watch;
pub mod workspace;
