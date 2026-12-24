//! Podscope on the web, opened in the browser.

pub use podscope_core::links::{ABOUT, REPORT_PROBLEM, SUGGEST_FEATURE};

use super::notice;

/// Opens `url`, or shows it if there is no browser to open it.
pub fn open(url: &str) {
    if let Err(e) = webbrowser::open(url) {
        notice::problem(format!("Could not open {url}: {e}"));
    }
}
