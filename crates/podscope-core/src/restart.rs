//! Starting Podscope again with the other interface.

use std::process::Command;

use crate::notice;
use crate::page::Page;
use crate::palette::page_key;
use crate::settings::Interface;

/// Starts another Podscope with `interface` on this page of the cluster that is
/// open. The caller then ends this one.
pub fn restart_into(interface: Interface, page: &Page) -> Result<(), String> {
    if notice::is_running() {
        return Err(notice::BUSY.into());
    }
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let key = page_key(page);
    let args = ["--interface", interface.name(), "--page", key.as_str()];
    let started = Command::new(exe).args(args).spawn();
    started
        .map(drop)
        .map_err(|e| format!("Podscope could not start again: {e}"))
}
