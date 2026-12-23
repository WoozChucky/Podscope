//! Tool dispatch and MCP transport. Cluster tool dispatch is read-only;
//! Internet search is only invoked by the desktop after explicit confirmation.

use podscope_integrations::flux;
use podscope_kube::discovery;
use podscope_observability::{cost, metrics};
use podscope_settings as settings;

pub mod ai_tools;
mod cost_briefing;
pub mod mcp_server;
