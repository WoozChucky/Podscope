//! Starting Podscope again with the other interface.

use std::process::Command;

use crate::notice;
use crate::page::Page;
use crate::palette::page_key;
use crate::rescue;
use crate::settings::Interface;

/// Starts Podscope again with the interface that works, after this one did not
/// come up. The caller then ends this one.
pub fn restart_rescued(page: Option<&str>) -> Result<(), String> {
    if !rescue::hand_over() {
        return Err("What went wrong could not be saved.".into());
    }
    match page {
        Some(page) => start(&["--page", page]),
        None => start(&[]),
    }
}

/// Starts another Podscope with `interface` on this page of the cluster that is
/// open. The caller then ends this one.
pub fn restart_into(interface: Interface, page: &Page) -> Result<(), String> {
    if notice::is_running() {
        return Err(notice::BUSY.into());
    }
    let key = page_key(page);
    start(&["--interface", interface.name(), "--page", key.as_str()])
}

fn start(args: &[&str]) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let started = Command::new(exe).args(args).spawn();
    started
        .map(drop)
        .map_err(|e| format!("Podscope could not start again: {e}"))
}
