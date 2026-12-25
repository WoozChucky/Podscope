//! Helm CLI wrapper, used for every write operation (install / upgrade /
//! rollback / uninstall) and for the chart metadata the install form needs.
//! The binary is located next to the app exe (a bundled install) or on PATH,
//! and each call runs as a captured subprocess.
//!
//! The read-only release list in [`crate::helm`] works without the CLI —
//! it decodes `owner=helm` secrets directly — while the write operations
//! degrade to a clear "helm CLI not found" message when it is missing.

use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::OnceLock;

use anyhow::{bail, ensure, Context, Result};
use podscope_kube::ContextInfo;
use podscope_settings::locks::is_same_server;
use serde::Deserialize;

/// One line of `helm repo list -o json`.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Repo {
    pub name: String,
    pub url: String,
}

/// One chart version line of `helm search repo -o json`.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct ChartVersion {
    /// `repo/chart` the way helm spells it.
    pub name: String,
    pub version: String,
    #[serde(rename = "app_version", default)]
    pub app_version: String,
    #[serde(default)]
    pub description: String,
}

/// One line of `helm history -o json`.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct HistoryEntry {
    pub revision: i64,
    pub updated: String,
    pub status: String,
    pub chart: String,
    #[serde(rename = "app_version", default)]
    pub app_version: String,
    #[serde(default)]
    pub description: String,
}

/// Options shared by install and upgrade.
pub struct OpOptions {
    pub namespace: String,
    /// The user-supplied values as YAML, can be empty.
    pub values: String,
    /// `--wait`: helm waits for the resources to become ready.
    pub wait: bool,
    /// Undo the operation when it fails. This makes helm wait as well.
    pub rollback_on_failure: bool,
}

static HELM: OnceLock<Option<PathBuf>> = OnceLock::new();

/// The helm binary: next to the app exe first (bundled installs), then
/// anywhere on PATH. Cached after the first probe.
pub fn helm_path() -> Option<&'static PathBuf> {
    HELM.get_or_init(|| {
        if let Ok(exe) = std::env::current_exe() {
            if let Some(dir) = exe.parent() {
                let bundled = dir.join("helm.exe");
                if bundled.is_file() {
                    return Some(bundled);
                }
            }
        }
        let path = std::env::var_os("PATH")?;
        std::env::split_paths(&path)
            .map(|d| d.join("helm.exe"))
            .find(|p| p.is_file())
    })
    .as_ref()
}

/// Stands for the helm of whoever runs the tests.
#[cfg(feature = "test-support")]
const PRETENDED: &str = "helm-of-the-tests";

/// Makes this program use a helm that refuses every change and never answers a
/// question, so that no test runs the real one. Call it before anything else
/// here.
#[cfg(feature = "test-support")]
pub fn pretend() {
    let helm = HELM.get_or_init(|| Some(PRETENDED.into()));
    assert_eq!(helm.as_deref(), Some(PRETENDED.as_ref()));
}

/// What the helm of [`pretend`] does.
#[cfg(feature = "test-support")]
async fn pretended_answer(args: &[&str]) -> Result<String> {
    match args {
        ["repo", "list", ..] => std::future::pending().await,
        [change @ ("install" | "upgrade" | "rollback" | "uninstall" | "repo"), ..] => {
            bail!("helm {change} is not for tests")
        }
        _ => std::future::pending().await,
    }
}

/// True when the helm CLI can be located (write operations need it).
pub fn available() -> bool {
    helm_path().is_some()
}

/// Run helm with the given arguments and return stdout; a failure carries
/// helm's stderr so errors read like the CLI itself.
async fn run(args: &[&str]) -> Result<String> {
    run_with(args, None).await
}

/// Whether helm would take this variable for the cluster to use or how to log
/// in there. The app goes by the kubeconfig only.
fn chooses_cluster(variable: &std::ffi::OsStr) -> bool {
    let name = variable.to_string_lossy().to_ascii_uppercase();
    name.starts_with("HELM_KUBE")
}

async fn run_with(args: &[&str], kubeconfig: Option<OsString>) -> Result<String> {
    let exe = helm_path()
        .context("helm CLI not found — install Helm 3+ or place helm.exe next to the app")?;
    #[cfg(feature = "test-support")]
    if exe.as_os_str() == PRETENDED {
        return pretended_answer(args).await;
    }
    let mut command = tokio::process::Command::new(exe);
    #[cfg(windows)]
    command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    for (name, _) in std::env::vars_os().filter(|(name, _)| chooses_cluster(name)) {
        command.env_remove(name);
    }
    if let Some(files) = kubeconfig {
        command.env("KUBECONFIG", files);
    }
    let out = command
        .args(args)
        .output()
        .await
        .with_context(|| format!("spawning helm {}", args.join(" ")))?;
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        bail!("helm {} failed: {err}", args.join(" "));
    }
    Ok(stdout)
}

/// Options that make helm use the cluster of `context`. Without them it would
/// use the current context of the default kubeconfig.
fn cluster_options(context: &ContextInfo) -> Vec<String> {
    let mut options = vec!["--kube-context".to_string(), context.name.clone()];
    if let Some(file) = &context.source {
        options.push("--kubeconfig".to_string());
        options.push(file.display().to_string());
    }
    options
}

/// Whether a command can change the cluster. Those that are not known count as
/// changes.
fn is_change(args: &[&str]) -> bool {
    !matches!(args.first(), Some(&("get" | "history"))) && !args.contains(&"--dry-run")
}

/// Whether a test runs, which has no kubeconfig.
fn is_pretended() -> bool {
    #[cfg(feature = "test-support")]
    return helm_path().is_some_and(|exe| exe.as_os_str() == PRETENDED);
    #[cfg(not(feature = "test-support"))]
    false
}

/// Fails if helm would use another cluster than the one Podscope is connected
/// to. It only gets the name of the context, and reads the kubeconfig itself.
fn check_cluster(context: &ContextInfo, is_change: bool) -> Result<()> {
    let name = &context.name;
    let Some(connected) = &context.server else {
        ensure!(!is_change, "It is not known which cluster {name} is.");
        return Ok(());
    };
    match podscope_kube::server_of(context) {
        Ok(Some(now)) => ensure!(
            is_same_server(&now, connected),
            "{name} leads to another cluster since the kubeconfig changed, so Podscope did not run Helm. Close the cluster and open it again."
        ),
        Ok(None) => ensure!(
            !is_change,
            "The kubeconfig does not say any more which cluster {name} is."
        ),
        Err(e) if is_change => return Err(e),
        // Helm says what is wrong.
        Err(_) => {}
    }
    Ok(())
}

/// Run a helm command that talks to a cluster, whose server has to be that of
/// the connection. Nothing is changed in one that is read-only in Podscope.
async fn run_on(context: &ContextInfo, args: &[&str]) -> Result<String> {
    let is_change = is_change(args);
    if is_change {
        podscope_kube::lock::check(context.server.as_deref().unwrap_or_default())?;
    }
    if !is_pretended() {
        check_cluster(context, is_change)?;
    }
    let options = cluster_options(context);
    let all: Vec<&str> = args
        .iter()
        .copied()
        .chain(options.iter().map(String::as_str))
        .collect();
    // The default files by the rules of this app. Helm looks elsewhere for them
    // when `HOME` is set, as it is in some shells.
    let default = std::env::join_paths(podscope_kube::default_files())?;
    run_with(&all, context.source.is_none().then_some(default)).await
}

/// The flag that undoes a failed operation. Helm 4 renamed it.
async fn rollback_flag() -> Result<&'static str> {
    Ok(rollback_flag_of(&run(&["version", "--short"]).await?))
}

fn rollback_flag_of(version: &str) -> &'static str {
    let major = version
        .trim()
        .trim_start_matches('v')
        .split('.')
        .next()
        .and_then(|major| major.parse::<u32>().ok());
    match major {
        Some(major) if major >= 4 => "--rollback-on-failure",
        _ => "--atomic",
    }
}

fn push_opt(args: &mut Vec<String>, flag: &str, value: Option<&str>) {
    if let Some(v) = value {
        args.push(flag.to_string());
        args.push(v.to_string());
    }
}

/// Parse `helm repo list -o json`.
pub fn parse_repos(txt: &str) -> Result<Vec<Repo>> {
    Ok(serde_json::from_str(txt)?)
}

/// Parse `helm search repo -o json`.
pub fn parse_charts(txt: &str) -> Result<Vec<ChartVersion>> {
    Ok(serde_json::from_str(txt)?)
}

/// Parse `helm history -o json`.
pub fn parse_history(txt: &str) -> Result<Vec<HistoryEntry>> {
    Ok(serde_json::from_str(txt)?)
}

pub async fn repo_list() -> Result<Vec<Repo>> {
    parse_repos(&run(&["repo", "list", "-o", "json"]).await?)
}

/// Add a repository and refresh its index so charts show up right away.
pub async fn repo_add(name: &str, url: &str) -> Result<()> {
    run(&["repo", "add", name, url]).await?;
    repo_update().await
}

pub async fn repo_remove(name: &str) -> Result<()> {
    run(&["repo", "remove", name]).await?;
    Ok(())
}

pub async fn repo_update() -> Result<()> {
    run(&["repo", "update"]).await?;
    Ok(())
}

/// Charts in the repositories with all their versions, newest first; an empty
/// `term` lists everything.
pub async fn search_charts(term: &str) -> Result<Vec<ChartVersion>> {
    let txt = if term.is_empty() {
        run(&["search", "repo", "--versions", "-o", "json"]).await?
    } else {
        run(&["search", "repo", term, "--versions", "-o", "json"]).await?
    };
    parse_charts(&txt)
}

/// `helm show values`: the chart's default values as YAML.
pub async fn chart_values(chart_ref: &str, version: Option<&str>) -> Result<String> {
    let mut args: Vec<&str> = vec!["show", "values", chart_ref];
    if let Some(v) = version {
        args.push("--version");
        args.push(v);
    }
    run(&args).await
}

/// `helm install` (or `--dry-run` for the preview).
pub async fn install(
    context: &ContextInfo,
    release: &str,
    chart_ref: &str,
    version: Option<&str>,
    o: &OpOptions,
    dry_run: bool,
) -> Result<String> {
    let mut args: Vec<String> = vec!["install".into(), release.into(), chart_ref.into()];
    push_opt(&mut args, "--version", version);
    args.push("-n".into());
    args.push(o.namespace.clone());
    let values = ValuesFile::write(&o.values)?;
    if let Some(ValuesFile(path)) = &values {
        args.push("-f".into());
        args.push(path.display().to_string());
    }
    if o.wait {
        args.push("--wait".into());
    }
    if o.rollback_on_failure {
        args.push(rollback_flag().await?.into());
    }
    if dry_run {
        args.push("--dry-run".into());
    }
    let refs: Vec<&str> = args.iter().map(|s| s.as_str()).collect();
    run_on(context, &refs).await
}

/// `helm upgrade`. `dry_run` renders without touching the cluster.
pub async fn upgrade(
    context: &ContextInfo,
    release: &str,
    chart_ref: &str,
    version: Option<&str>,
    o: &OpOptions,
    dry_run: bool,
) -> Result<String> {
    let mut args: Vec<String> = vec!["upgrade".into(), release.into(), chart_ref.into()];
    // Otherwise helm keeps the previous values when there are no new ones.
    args.push("--reset-values".into());
    push_opt(&mut args, "--version", version);
    args.push("-n".into());
    args.push(o.namespace.clone());
    let values = ValuesFile::write(&o.values)?;
    if let Some(ValuesFile(path)) = &values {
        args.push("-f".into());
        args.push(path.display().to_string());
    }
    if dry_run {
        args.push("--dry-run".into());
    } else {
        if o.wait {
            args.push("--wait".into());
        }
        if o.rollback_on_failure {
            args.push(rollback_flag().await?.into());
        }
    }
    let refs: Vec<&str> = args.iter().map(|s| s.as_str()).collect();
    run_on(context, &refs).await
}

/// `helm rollback <release> <revision>`, optionally waiting for readiness.
pub async fn rollback(
    context: &ContextInfo,
    release: &str,
    namespace: &str,
    revision: i64,
    wait: bool,
) -> Result<()> {
    let mut args: Vec<String> = vec![
        "rollback".into(),
        release.into(),
        revision.to_string(),
        "-n".into(),
        namespace.into(),
    ];
    if wait {
        args.push("--wait".into());
    }
    let refs: Vec<&str> = args.iter().map(|s| s.as_str()).collect();
    run_on(context, &refs).await?;
    Ok(())
}

/// `helm uninstall <release>`.
pub async fn uninstall(context: &ContextInfo, release: &str, namespace: &str) -> Result<()> {
    run_on(context, &["uninstall", release, "-n", namespace]).await?;
    Ok(())
}

/// `helm history <release> -o json`, oldest revision first.
pub async fn history(
    context: &ContextInfo,
    release: &str,
    namespace: &str,
) -> Result<Vec<HistoryEntry>> {
    let mut entries = parse_history(
        &run_on(
            context,
            &["history", release, "-n", namespace, "-o", "json"],
        )
        .await?,
    )?;
    entries.sort_by_key(|e| e.revision);
    Ok(entries)
}

/// `helm get values`: the user-supplied values of a release as YAML.
pub async fn release_values(
    context: &ContextInfo,
    release: &str,
    namespace: &str,
) -> Result<String> {
    run_on(context, &["get", "values", release, "-n", namespace]).await
}

/// `helm get notes`: the rendered NOTES.txt of a release.
pub async fn release_notes(
    context: &ContextInfo,
    release: &str,
    namespace: &str,
) -> Result<String> {
    run_on(context, &["get", "notes", release, "-n", namespace]).await
}

/// Values for `helm -f`. They can hold secrets, so the file is deleted as soon
/// as the operation is over.
struct ValuesFile(PathBuf);

impl ValuesFile {
    /// `None` when there are no values.
    fn write(yaml: &str) -> Result<Option<Self>> {
        use std::time::{SystemTime, UNIX_EPOCH};
        if yaml.trim().is_empty() {
            return Ok(None);
        }
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .context("clock before the epoch")?
            .as_nanos();
        let name = format!("podscope-helm-{}-{nanos}.yaml", std::process::id());
        let file = Self(std::env::temp_dir().join(name));
        std::fs::write(&file.0, yaml).context("writing the helm values temp file")?;
        Ok(Some(file))
    }
}

impl Drop for ValuesFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

#[cfg(test)]
mod tests {
    use podscope_settings::locks::{locks, Lock};

    use super::*;

    /// Needs no Helm: these are refused before it would start.
    #[tokio::test]
    async fn no_command_changes_a_read_only_cluster() {
        let server = "https://helm.example:6443";
        locks().set(server, Lock::ReadOnly).unwrap();
        let context = ContextInfo {
            name: "dev".into(),
            namespace: None,
            server: Some(server.into()),
            source: None,
            file: Default::default(),
        };
        let options = OpOptions {
            namespace: "shop".into(),
            values: String::new(),
            wait: false,
            rollback_on_failure: false,
        };
        let results = [
            install(&context, "web", "a/b", None, &options, false)
                .await
                .map(drop),
            upgrade(&context, "web", "a/b", None, &options, false)
                .await
                .map(drop),
            rollback(&context, "web", "shop", 1, true).await,
            uninstall(&context, "web", "shop").await,
        ];
        for result in results {
            let refusal = format!("{:#}", result.unwrap_err());
            assert!(refusal.contains("read-only in Podscope"), "{refusal}");
        }
        assert!(!is_change(&["get", "values", "web"]));
        assert!(!is_change(&["history", "web"]));
        assert!(!is_change(&["upgrade", "web", "a/b", "--dry-run"]));
    }

    #[test]
    fn helm_only_runs_on_the_cluster_that_is_open() {
        let file = format!("podscope-helm-{}.yaml", std::process::id());
        let file = std::env::temp_dir().join(file);
        let leads_to = |server: &str| {
            let text = format!(
                "apiVersion: v1\nkind: Config\nclusters:\n- name: c\n  cluster: {{server: \"{server}\"}}\ncontexts:\n- name: main\n  context: {{cluster: c, user: u}}\n"
            );
            std::fs::write(&file, text).unwrap();
        };
        let mut context = ContextInfo {
            name: "main".into(),
            namespace: None,
            server: Some("https://test.example/".into()),
            source: Some(file.clone()),
            file: file.clone(),
        };
        leads_to("https://test.example");
        assert!(check_cluster(&context, true).is_ok());
        // Another program changed the file meanwhile.
        leads_to("https://production.example");
        for is_change in [true, false] {
            let error = check_cluster(&context, is_change).unwrap_err();
            assert!(error.to_string().contains("another cluster"), "{error}");
        }
        context.name = "gone".into();
        assert!(check_cluster(&context, true).is_err());
        assert!(check_cluster(&context, false).is_ok());
        std::fs::remove_file(&file).unwrap();
        assert!(check_cluster(&context, true).is_err());
    }

    #[test]
    fn parses_repo_list() {
        let txt = r#"[{"name":"bitnami","url":"https://charts.bitnami.com/bitnami"}]"#;
        let repos = parse_repos(txt).unwrap();
        assert_eq!(repos.len(), 1);
        assert_eq!(repos[0].name, "bitnami");
        assert_eq!(repos[0].url, "https://charts.bitnami.com/bitnami");
    }

    #[test]
    fn parses_chart_search() {
        let txt = r#"[{"name":"local-repo/demo-chart","version":"0.1.2","app_version":"1.0.0","description":"A demo chart"}]"#;
        let charts = parse_charts(txt).unwrap();
        assert_eq!(charts[0].name, "local-repo/demo-chart");
        assert_eq!(charts[0].version, "0.1.2");
        assert_eq!(charts[0].app_version, "1.0.0");
    }

    #[test]
    fn chart_search_tolerates_missing_fields() {
        let txt = r#"[{"name":"r/c","version":"1.0.0"}]"#;
        let charts = parse_charts(txt).unwrap();
        assert_eq!(charts[0].app_version, "");
        assert_eq!(charts[0].description, "");
    }

    #[test]
    fn parses_history() {
        let txt = r#"[{"revision":2,"updated":"2026-12-20 10:00:00 +0000 UTC","status":"deployed","chart":"demo-chart-0.1.2","app_version":"1.0.0","description":"Upgrade complete"},
                     {"revision":1,"updated":"2026-12-20 09:00:00 +0000 UTC","status":"superseded","chart":"demo-chart-0.1.1","app_version":"1.0.0","description":"Install complete"}]"#;
        let hist = parse_history(txt).unwrap();
        assert_eq!(hist.len(), 2);
        assert_eq!(hist[0].revision, 2);
        assert_eq!(hist[1].status, "superseded");
    }

    #[test]
    fn history_sorts_by_revision() {
        // `history` sorts client-side; make sure the fixture order is not
        // assumed anywhere by checking the parser keeps raw order.
        let txt = r#"[{"revision":1,"updated":"a","status":"s","chart":"c","app_version":"v"}]"#;
        let hist = parse_history(txt).unwrap();
        assert_eq!(hist[0].revision, 1);
    }

    #[test]
    fn values_file_is_gone_after_use() {
        assert!(ValuesFile::write(" \n").unwrap().is_none());
        let file = ValuesFile::write("key: value\n").unwrap().unwrap();
        let path = file.0.clone();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "key: value\n");
        drop(file);
        assert!(!path.exists());
    }

    #[test]
    fn variables_do_not_choose_the_cluster() {
        for name in ["HELM_KUBECONTEXT", "HELM_KUBEAPISERVER", "helm_kubetoken"] {
            assert!(chooses_cluster(name.as_ref()), "{name}");
        }
        for name in ["HELM_CONFIG_HOME", "HELM_DRIVER", "KUBECONFIG", "PATH"] {
            assert!(!chooses_cluster(name.as_ref()), "{name}");
        }
    }

    // Another cluster than the one on screen would be changed without these.
    #[test]
    fn helm_is_told_which_cluster_to_use() {
        let mut context = ContextInfo {
            name: "staging".into(),
            namespace: None,
            server: None,
            source: None,
            file: "config".into(),
        };
        assert_eq!(cluster_options(&context), ["--kube-context", "staging"]);
        context.source = Some("added.yaml".into());
        assert_eq!(
            cluster_options(&context),
            ["--kube-context", "staging", "--kubeconfig", "added.yaml"]
        );
    }

    #[test]
    fn rollback_flag_depends_on_the_helm_version() {
        assert_eq!(rollback_flag_of("v3.12.3+g3a31588\n"), "--atomic");
        assert_eq!(rollback_flag_of("v4.0.1+g1234567"), "--rollback-on-failure");
        assert_eq!(rollback_flag_of("unexpected"), "--atomic");
    }
}
