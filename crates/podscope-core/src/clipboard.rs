//! The clipboard, with what is secret kept out of its history.

/// Put text on the clipboard. What is `private` is kept out of the clipboard
/// history of Windows and is not synchronized to other devices.
pub fn copy(text: String, private: bool) -> Result<(), String> {
    let mut clipboard = arboard::Clipboard::new().map_err(|e| format!("Could not copy: {e}"))?;
    let set = clipboard.set();
    #[cfg(windows)]
    let set = {
        use arboard::SetExtWindows;
        if private {
            set.exclude_from_history().exclude_from_cloud()
        } else {
            set
        }
    };
    #[cfg(not(windows))]
    let _ = private;
    set.text(text).map_err(|e| format!("Could not copy: {e}"))
}
