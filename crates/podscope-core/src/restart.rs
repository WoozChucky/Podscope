//! Starting Podscope again with the other interface.

use std::process::Command;

use crate::notice;
use crate::page::Page;
use crate::palette::page_key;

/// Starts another Podscope with `interface`, `web` or `native`, on this page
/// of the cluster that is open. The caller then ends this one.
pub fn restart_into(interface: &str, page: &Page) -> Result<(), String> {
    if notice::is_running() {
        return Err("A change to a cluster is still running. Try again when it is done.".into());
    }
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let key = page_key(page);
    let args = ["--interface", interface, "--page", key.as_str()];
    let started = Command::new(exe).args(args).spawn();
    started
        .map(drop)
        .map_err(|e| format!("Podscope could not start again: {e}"))
}
