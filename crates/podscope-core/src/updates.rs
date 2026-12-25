//! Updates of Podscope itself.
//!
//! A release has a `latest.json` with its version, its notes and a signature
//! of the installer. The installer runs only if the signature was made with the
//! key that belongs to [`PUBLIC_KEY`].

use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{anyhow, Context, Result};
use cargo_packager_updater::{Config, Update, UpdaterBuilder};
use podscope_settings::UpdateSettings;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Set both of these when building to try updates without a public release.
const TEST_URL: Option<&str> = option_env!("PODSCOPE_UPDATE_URL");
const TEST_KEY: Option<&str> = option_env!("PODSCOPE_UPDATE_KEY");

const URL: &str = "https://github.com/WoozChucky/Podscope/releases/latest/download/latest.json";
/// Not secret. The private key is not in this repository.
const PUBLIC_KEY: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IG1pbmlzaWduIHB1YmxpYyBrZXk6IDMwODk0MTc4MjkyQUEwNDEKUldSQm9Db3BlRUdKTUg1d1ErS1MvUzdNbXpaTVNVaURHSENTZkEwc1YvdGtxbGlGaWhyd1I4b3IK";

const CHECK_TIMEOUT: Duration = Duration::from_secs(15);
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(15 * 60);

/// A newer version than this one.
#[derive(Clone)]
pub struct Available {
    pub version: String,
    pub notes: Option<String>,
    update: Arc<Update>,
}

/// How much of the installer is here.
#[derive(Default)]
pub struct Progress {
    done: AtomicU64,
    total: AtomicU64,
}

impl Progress {
    /// `None` until the size is known.
    pub fn percent(&self) -> Option<u64> {
        let total = self.total.load(Ordering::Relaxed);
        let done = self.done.load(Ordering::Relaxed);
        (done * 100)
            .checked_div(total)
            .map(|percent| percent.min(100))
    }
}

/// Why this copy cannot update itself, if it cannot.
pub fn unsupported() -> Option<&'static str> {
    if TEST_URL.is_some() && TEST_KEY.is_some() {
        return None;
    }
    if PUBLIC_KEY.is_empty() {
        return Some("This build has no key to check updates with.");
    }
    let local = std::env::var_os("LOCALAPPDATA");
    let exe = std::env::current_exe().ok();
    match (local, exe) {
        (Some(local), Some(exe)) if is_installed(Path::new(&local), &exe) => None,
        // The installer would put the new version somewhere else.
        _ => Some("This copy was not installed with the installer, so it does not update itself."),
    }
}

/// Whether the installer (see `installer/wix`) put the program there.
fn is_installed(local_app_data: &Path, exe: &Path) -> bool {
    let folder = local_app_data.join("Podscope");
    exe.parent().is_some_and(|parent| {
        parent
            .to_string_lossy()
            .eq_ignore_ascii_case(&folder.to_string_lossy())
    })
}

/// Whether to tell the user about `version` without being asked.
pub fn is_wanted(version: &str, settings: &UpdateSettings, today: &str) -> bool {
    settings.skipped_version.as_deref() != Some(version)
        && settings.snoozed_on.as_deref() != Some(today)
}

/// The day where the user is.
pub fn today() -> String {
    jiff::ZonedDateTime::now().date().to_string()
}

/// Looks for a newer version.
pub async fn check() -> Result<Option<Available>> {
    let found = tokio::task::spawn_blocking(|| {
        let config = Config {
            endpoints: vec![TEST_URL.unwrap_or(URL).parse()?],
            pubkey: TEST_KEY.unwrap_or(PUBLIC_KEY).to_string(),
            windows: None,
        };
        UpdaterBuilder::new(VERSION.parse()?, config)
            .header("User-Agent", "Podscope")?
            .timeout(CHECK_TIMEOUT)
            .build()?
            .check()
            .context("Could not look for updates")
    })
    .await??;
    Ok(found.map(|mut update| {
        update.timeout = Some(DOWNLOAD_TIMEOUT);
        Available {
            version: update.version.clone(),
            notes: update.body.clone().filter(|notes| !notes.trim().is_empty()),
            update: Arc::new(update),
        }
    }))
}

impl Available {
    /// Downloads the installer and checks its signature.
    pub async fn download(&self, progress: Arc<Progress>) -> Result<Vec<u8>> {
        let update = self.update.clone();
        tokio::task::spawn_blocking(move || {
            update.download_extended(
                |chunk, total| {
                    progress.total.store(total.unwrap_or(0), Ordering::Relaxed);
                    progress.done.fetch_add(chunk as u64, Ordering::Relaxed);
                },
                || {},
            )
        })
        .await?
        .map_err(|e| match e {
            cargo_packager_updater::Error::Minisign(_) => {
                anyhow!("The signature of the installer is not valid, so it was not installed.")
            }
            e => anyhow!(e).context("Could not download the update"),
        })
    }

    /// Ends this process, installs, and starts Podscope again.
    pub fn install(&self, installer: Vec<u8>) -> Result<()> {
        self.update
            .install(installer)
            .context("Could not start the installer")
    }
}

/// An update that is not there: nothing can be downloaded from its address.
#[cfg(any(test, feature = "test-support"))]
pub fn made_up(version: &str, notes: Option<&str>) -> Available {
    let update = Update {
        config: Config {
            endpoints: Vec::new(),
            pubkey: String::new(),
            windows: None,
        },
        body: None,
        current_version: VERSION.into(),
        version: version.into(),
        date: None,
        target: String::new(),
        extract_path: std::path::PathBuf::new(),
        download_url: "http://127.0.0.1:9/".parse().unwrap(),
        signature: String::new(),
        timeout: Some(CHECK_TIMEOUT),
        headers: Default::default(),
        format: cargo_packager_updater::UpdateFormat::Wix,
    };
    Available {
        version: version.into(),
        notes: notes.map(String::from),
        update: Arc::new(update),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn today_follows_the_clock_of_the_user() {
        // Without the time zones of the system this is silently UTC.
        assert!(!jiff::tz::TimeZone::system().is_unknown());
    }

    #[test]
    fn the_public_key_is_complete() {
        use base64::{engine::general_purpose::STANDARD, Engine};
        let file = String::from_utf8(STANDARD.decode(PUBLIC_KEY).unwrap()).unwrap();
        let key = STANDARD.decode(file.lines().nth(1).unwrap()).unwrap();
        assert!(key.starts_with(b"Ed"));
        assert_eq!(key.len(), 2 + 8 + 32);
    }

    #[test]
    fn the_release_script_finds_the_public_key() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let script = std::fs::read_to_string(root.join("scripts/sign-release.ps1")).unwrap();
        let (_, rest) = script
            .split_once(r#"Get-Content "$PSScriptRoot\..\"#)
            .unwrap();
        let (path, _) = rest.split_once('"').unwrap();
        let source = std::fs::read_to_string(root.join(path.replace('\\', "/"))).unwrap();
        assert!(source.contains(&format!("const PUBLIC_KEY: &str = \"{PUBLIC_KEY}\"")));
    }

    #[test]
    fn only_the_installed_copy_updates_itself() {
        let local = Path::new(r"C:\Users\me\AppData\Local");
        let installed = |exe: &str| is_installed(local, Path::new(exe));
        assert!(installed(
            r"C:\Users\me\AppData\Local\Podscope\podscope.exe"
        ));
        assert!(installed(
            r"c:\users\me\appdata\local\podscope\podscope.exe"
        ));
        assert!(!installed(r"C:\dev\Podscope\target\release\podscope.exe"));
        assert!(!installed(
            r"C:\Users\me\AppData\Local\Podscope\old\podscope.exe"
        ));
    }

    #[test]
    fn a_skipped_version_stays_quiet_until_the_next_one() {
        let settings = UpdateSettings {
            skipped_version: Some("0.2.0".into()),
            ..Default::default()
        };
        assert!(!is_wanted("0.2.0", &settings, "2026-12-23"));
        assert!(is_wanted("0.2.1", &settings, "2026-12-23"));
    }

    #[test]
    fn not_today_ends_with_the_day() {
        let settings = UpdateSettings {
            snoozed_on: Some("2026-12-23".into()),
            ..Default::default()
        };
        assert!(!is_wanted("0.2.0", &settings, "2026-12-23"));
        assert!(is_wanted("0.2.0", &settings, "2026-12-24"));
    }

    #[test]
    fn progress_needs_a_size() {
        let progress = Progress::default();
        assert_eq!(progress.percent(), None);
        progress.total.store(200, Ordering::Relaxed);
        progress.done.store(50, Ordering::Relaxed);
        assert_eq!(progress.percent(), Some(25));
    }
}
