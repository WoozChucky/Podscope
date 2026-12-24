//! Podscope on the web, opened in the browser.

use super::notice;

pub const WEBSITE: &str = "https://woozchucky.github.io/Podscope/";
pub const SOURCE: &str = "https://github.com/WoozChucky/Podscope";
/// The form for a problem, with the version filled in.
pub const REPORT_PROBLEM: &str = concat!(
    "https://github.com/WoozChucky/Podscope/issues/new?template=bug_report.yml&version=",
    env!("CARGO_PKG_VERSION")
);
pub const SUGGEST_FEATURE: &str =
    "https://github.com/WoozChucky/Podscope/issues/new?template=feature_request.yml";

/// Opens `url`, or shows it if there is no browser to open it.
pub fn open(url: &str) {
    if let Err(e) = webbrowser::open(url) {
        notice::problem(format!("Could not open {url}: {e}"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// GitHub ignores a form or a field it does not know, without a word.
    #[test]
    fn the_forms_exist() {
        let forms = concat!(env!("CARGO_MANIFEST_DIR"), "/../../.github/ISSUE_TEMPLATE/");
        for url in [REPORT_PROBLEM, SUGGEST_FEATURE] {
            let mut query = url.split_once('?').unwrap().1.split('&');
            let form = query.next().unwrap().strip_prefix("template=").unwrap();
            let form = std::fs::read_to_string(format!("{forms}{form}")).unwrap();
            for field in query {
                let id = field.split_once('=').unwrap().0;
                assert!(form.lines().any(|line| line.trim() == format!("id: {id}")));
            }
        }
    }
}
