//! What Ask AI needs from outside of the window.

use std::sync::atomic::AtomicBool;
use std::sync::{Arc, OnceLock};

use anyhow::Result;
use futures::future::BoxFuture;
use podscope_ai::{self as ai, ai_cli, AiEvent, HttpClient, ToolSpec, WireMessage};
use podscope_settings::{self as settings, AiSettings};
use serde_json::Value;

use crate::chat::{self, Conversation, TurnCtx};

/// A change to the saved settings.
pub type Change = Box<dyn FnOnce(&mut AiSettings)>;

/// One request to the provider.
pub struct Request {
    pub resolved: Arc<ai::Resolved>,
    pub model: String,
    pub messages: Vec<WireMessage>,
    pub tools: Arc<[ToolSpec]>,
    pub cancel: Arc<AtomicBool>,
}

/// The provider, the tools of the cluster and what is saved. Tests bring one
/// that has none of it.
pub trait Outside: Send + Sync + 'static {
    fn load_settings(&self) -> AiSettings;
    fn change_settings(&self, change: Change);
    /// Saves what the settings dialog was closed with, also the keys.
    fn save_draft(&self, before: &AiSettings, draft: AiSettings) -> Result<AiSettings, String>;
    fn load_conversation(&self, context: &str) -> Conversation;
    fn save_conversation(&self, context: &str, wire: &[WireMessage]);
    /// Streams one reply of the model.
    fn reply<'a>(
        &'a self,
        request: &'a Request,
        on_event: &'a mut (dyn FnMut(AiEvent) + Send),
    ) -> BoxFuture<'a, Result<()>>;
    /// Runs a tool that only reads from the cluster.
    fn read<'a>(
        &'a self,
        turn: &'a TurnCtx,
        tool: &'a str,
        args: &'a Value,
    ) -> BoxFuture<'a, Result<Value>>;
    /// Searches the web. The user has said yes to it.
    fn search<'a>(&'a self, args: &'a Value) -> BoxFuture<'a, Result<Value>>;
    fn check_connection<'a>(&'a self, settings: &'a AiSettings) -> BoxFuture<'a, (bool, String)>;
    /// Starts the AI CLI. The user has said yes to it.
    fn launch_cli(&self, executable: &str) -> Result<()>;
}

/// The real one.
#[derive(Default)]
pub struct Real {
    http: OnceLock<HttpClient>,
}

impl Outside for Real {
    fn load_settings(&self) -> AiSettings {
        settings::load_ai()
    }

    fn change_settings(&self, change: Change) {
        chat::change_ai_settings(change);
    }

    fn save_draft(&self, before: &AiSettings, draft: AiSettings) -> Result<AiSettings, String> {
        chat::save_draft(before, draft)
    }

    fn load_conversation(&self, context: &str) -> Conversation {
        chat::load_conversation(context)
    }

    fn save_conversation(&self, context: &str, wire: &[WireMessage]) {
        chat::save_conversation(context, wire);
    }

    fn reply<'a>(
        &'a self,
        request: &'a Request,
        on_event: &'a mut (dyn FnMut(AiEvent) + Send),
    ) -> BoxFuture<'a, Result<()>> {
        Box::pin(ai::stream_chat(
            self.http.get_or_init(ai::http_client),
            &request.resolved,
            &request.model,
            &request.messages,
            &request.tools,
            &request.cancel,
            on_event,
        ))
    }

    fn read<'a>(
        &'a self,
        turn: &'a TurnCtx,
        tool: &'a str,
        args: &'a Value,
    ) -> BoxFuture<'a, Result<Value>> {
        Box::pin(podscope_tools::ai_tools::dispatch_read_only(
            &turn.client,
            &turn.discovery,
            &turn.integration_versions,
            tool,
            args,
        ))
    }

    fn search<'a>(&'a self, args: &'a Value) -> BoxFuture<'a, Result<Value>> {
        Box::pin(podscope_tools::ai_tools::confirmed_internet_search(args))
    }

    fn check_connection<'a>(&'a self, settings: &'a AiSettings) -> BoxFuture<'a, (bool, String)> {
        Box::pin(chat::check_connection(settings))
    }

    fn launch_cli(&self, executable: &str) -> Result<()> {
        ai_cli::launch_in_terminal(executable)
    }
}
