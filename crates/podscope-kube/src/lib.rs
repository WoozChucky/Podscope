//! Kubernetes connectivity: kubeconfig discovery, client construction and
//! resource listing helpers shared by the UI.

pub mod access;
pub mod actions;
pub mod cluster_issues;
pub mod copy;
pub mod debug;
pub mod deployment_status;
pub mod discovery;
pub mod exec;
pub mod lock;
pub mod manifest;
pub mod portforward;
pub mod related;
pub mod resource;
mod retry;
pub mod rows;
pub mod summary;
pub mod watch;

pub use resource::ResourceKind;

use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result};
use kube::client::ClientBuilder;
use kube::config::{KubeConfigOptions, Kubeconfig};
use kube::Client;
use tower::buffer::BufferLayer;
use tower::retry::RetryLayer;

/// A kubeconfig context surfaced in the navigator.
#[derive(Clone, Debug, PartialEq)]
pub struct ContextInfo {
    pub name: String,
    pub namespace: Option<String>,
    pub server: Option<String>,
    /// The file registered through "Add kubeconfig" the context came from;
    /// `None` = the default kubeconfig (`KUBECONFIG` or `~/.kube/config`).
    pub source: Option<PathBuf>,
    /// The file that holds the context entry. The default kubeconfig can be
    /// spread over several.
    pub file: PathBuf,
}

/// A Kubernetes client and its API server URL, independent of desktop state.
#[derive(Clone)]
pub struct Connection {
    pub client: Client,
    pub server: String,
}

/// A kubeconfig file, or a context in it, that cannot be used.
#[derive(Clone, Debug, PartialEq)]
pub struct Problem {
    /// In words for the user.
    pub message: String,
    /// The file, if it was added in Podscope and can be taken out again.
    pub added_file: Option<PathBuf>,
}

/// What [`load_contexts`] found.
#[derive(Default)]
pub struct Contexts {
    pub list: Vec<ContextInfo>,
    /// `current-context` of the default kubeconfig.
    pub current: Option<String>,
    pub problems: Vec<Problem>,
}

/// The files that make up the default kubeconfig, by the rules of kubectl:
/// those listed in `KUBECONFIG`, else `~/.kube/config`.
pub fn default_files() -> Vec<PathBuf> {
    match std::env::var_os("KUBECONFIG").filter(|value| !value.is_empty()) {
        Some(value) => std::env::split_paths(&value)
            .filter(|path| !path.as_os_str().is_empty())
            .collect(),
        None => std::env::home_dir()
            .map(|home| home.join(".kube").join("config"))
            .into_iter()
            .collect(),
    }
}

/// Contexts of one kubeconfig document. `resolve` is where the clusters they
/// refer to are looked up.
fn contexts_of(
    document: &Kubeconfig,
    resolve: &Kubeconfig,
    source: Option<&Path>,
    file: &Path,
) -> Vec<ContextInfo> {
    document
        .contexts
        .iter()
        .map(|named| {
            let context = named.context.as_ref();
            let server = context.and_then(|context| {
                resolve
                    .clusters
                    .iter()
                    .find(|cluster| cluster.name == context.cluster)
                    .and_then(|cluster| cluster.cluster.as_ref())
                    .and_then(|cluster| cluster.server.clone())
            });
            ContextInfo {
                name: named.name.clone(),
                namespace: context.and_then(|c| c.namespace.clone()),
                server,
                source: source.map(PathBuf::from),
                file: file.to_path_buf(),
            }
        })
        .collect()
}

/// List the contexts of the default kubeconfig and of the caller-provided
/// additional files. A name is listed once, the first file wins.
pub fn load_contexts(additional: &[String]) -> Contexts {
    load_contexts_from(&default_files(), additional)
}

fn load_contexts_from(default_files: &[PathBuf], additional: &[String]) -> Contexts {
    let mut found = Contexts::default();

    let (documents, problems) = read_default(default_files);
    found.problems = problems;
    let merged = merge(&documents);
    match merged {
        Ok(merged) => {
            for (file, document) in &documents {
                add_contexts(&mut found, contexts_of(document, &merged, None, file));
            }
            found.current = merged.current_context;
        }
        Err(e) => found.problems.push(Problem {
            message: e.to_string(),
            added_file: None,
        }),
    }

    for path in additional.iter().map(PathBuf::from) {
        match Kubeconfig::read_from(&path) {
            Ok(document) => {
                let contexts = contexts_of(&document, &document, Some(&path), &path);
                add_contexts(&mut found, contexts);
            }
            Err(e) => found.problems.push(Problem {
                message: format!("{}: {e}", path.display()),
                added_file: Some(path),
            }),
        }
    }
    if found.list.is_empty() && found.problems.is_empty() {
        found.problems.push(Problem {
            message: "No kubeconfig found".to_string(),
            added_file: None,
        });
    }
    found
}

/// The usable files of the default kubeconfig. A missing one is normal, a
/// broken one does not keep the others from being used.
fn read_default(files: &[PathBuf]) -> (Vec<(&PathBuf, Kubeconfig)>, Vec<Problem>) {
    let mut documents = Vec::new();
    let mut problems = Vec::new();
    for file in files.iter().filter(|file| file.exists()) {
        match Kubeconfig::read_from(file) {
            Ok(document) => documents.push((file, document)),
            Err(e) => problems.push(Problem {
                message: format!("{}: {e}", file.display()),
                added_file: None,
            }),
        }
    }
    (documents, problems)
}

fn merge(
    documents: &[(&PathBuf, Kubeconfig)],
) -> Result<Kubeconfig, kube::config::KubeconfigError> {
    documents
        .iter()
        .try_fold(Kubeconfig::default(), |all, (_, next)| {
            all.merge(next.clone())
        })
}

fn add_contexts(found: &mut Contexts, contexts: Vec<ContextInfo>) {
    for context in contexts {
        match found.list.iter().find(|known| known.name == context.name) {
            None => found.list.push(context),
            Some(known) if known.server != context.server => found.problems.push(Problem {
                message: format!(
                    "{}: context \"{}\" is not listed, because {} has another one with that name",
                    context.file.display(),
                    context.name,
                    known.file.display()
                ),
                added_file: context.source,
            }),
            Some(_) => {}
        }
    }
}

/// The kubeconfig a context came from, read the way it was for the list.
fn kubeconfig_of(
    context: &ContextInfo,
    default_files: &[PathBuf],
) -> Result<Kubeconfig, kube::config::KubeconfigError> {
    match &context.source {
        Some(file) => Kubeconfig::read_from(file),
        None => merge(&read_default(default_files).0),
    }
}

/// The API server that a context leads to right now, if any. The files can have
/// changed since they were listed.
pub fn server_of(context: &ContextInfo) -> Result<Option<String>> {
    let all = kubeconfig_of(context, &default_files())?;
    let contexts = contexts_of(&all, &all, None, &context.file).into_iter();
    let mut same = contexts.filter(|other| other.name == context.name);
    Ok(same.next().and_then(|context| context.server))
}

/// A client that repeats what is safe to repeat, and that does not change a
/// cluster that is read-only in Podscope.
pub fn client_for(mut config: kube::Config) -> Result<Client, kube::Error> {
    let server = config.cluster_url.to_string();
    config.default_retry = false;
    Ok(ClientBuilder::try_from(config)?
        // Inside of the retries, so that each try is checked.
        .with_layer(&lock::LockLayer::new(server))
        // A request can only be repeated by a service that can be cloned.
        .with_layer(&BufferLayer::new(1024))
        .with_layer(&RetryLayer::new(retry::RetryWhenSafe::default()))
        .build())
}

/// Build a client for one context; also returns the API server version.
///
/// Only the kubeconfig the context came from is used. Entries of the same
/// name in other files belong to other clusters.
pub async fn connect(context: &ContextInfo) -> Result<(Connection, Option<String>)> {
    let kubeconfig =
        kubeconfig_of(context, &default_files()).context("failed to load kubeconfig")?;
    let opts = KubeConfigOptions {
        context: Some(context.name.clone()),
        ..Default::default()
    };
    let config = kube::config::Config::from_custom_kubeconfig(kubeconfig, &opts).await?;
    let server = config.cluster_url.to_string();
    let client = client_for(config)?;
    let version = match client.apiserver_version().await {
        Ok(v) => Some(format!("v{}.{}", v.major, v.minor)),
        // The server is there, but does not tell its version to this user.
        // Other errors can come from a proxy in front of a dead server.
        Err(kube::Error::Api(status)) if matches!(status.code, 403 | 404) => None,
        Err(kube::Error::SerdeError(_)) => None,
        Err(e) => return Err(e).with_context(|| format!("No connection to {server}")),
    };
    Ok((Connection { client, server }, version))
}

// ------------------------------------------------------------ kubeconfig edits

/// The `current-context` of one kubeconfig file (for the remove-cluster
/// dialog's "this is the active context" warning).
pub fn file_current_context(path: &Path) -> Option<String> {
    let text = std::fs::read_to_string(path).ok()?;
    let doc: serde_yaml_ng::Value = serde_yaml_ng::from_str(&text).ok()?;
    doc.get("current-context")
        .and_then(serde_yaml_ng::Value::as_str)
        .map(str::to_string)
}

/// Remove one context from a kubeconfig file:
/// - drops the `contexts` entry,
/// - drops the `clusters`/`users` entries no remaining context references
///   any more (orphans of the removed context),
/// - rewrites `current-context` to `new_current` when the removed context
///   was the current one (and drops the key when no replacement exists).
///
/// The file is edited as a generic YAML document, so keys Podscope does not
/// know are kept. Comments are lost.
pub fn remove_context_from_kubeconfig(
    path: &Path,
    context: &str,
    new_current: Option<&str>,
) -> Result<()> {
    let mut others = default_files();
    if others.iter().any(|file| file == path) {
        others.retain(|file| file != path && file.exists());
    } else {
        others.clear();
    }
    remove_context(path, &others, context, new_current)
}

/// `others` are the files that are used together with this one. Their contexts
/// can refer to clusters and users in it.
fn remove_context(
    path: &Path,
    others: &[PathBuf],
    context: &str,
    new_current: Option<&str>,
) -> Result<()> {
    let text = std::fs::read_to_string(path).context("failed to read kubeconfig file")?;
    let mut doc: serde_yaml_ng::Value =
        serde_yaml_ng::from_str(&text).context("failed to parse kubeconfig file")?;

    // Locate and remove the context entry.
    let removed = {
        let contexts = doc
            .get_mut("contexts")
            .and_then(serde_yaml_ng::Value::as_sequence_mut)
            .context("kubeconfig file has no contexts")?;
        let idx = contexts
            .iter()
            .position(|e| e.get("name").and_then(serde_yaml_ng::Value::as_str) == Some(context))
            .with_context(|| format!("context \"{context}\" not found in kubeconfig file"))?;
        contexts.remove(idx)
    };

    // Names referenced by the remaining contexts (for orphan cleanup).
    let remaining: Vec<String> = doc
        .get("contexts")
        .and_then(serde_yaml_ng::Value::as_sequence)
        .map(|list| {
            list.iter()
                .filter_map(|e| e.get("name").and_then(serde_yaml_ng::Value::as_str))
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    let mut kept_clusters: Vec<String> = Vec::new();
    let mut kept_users: Vec<String> = Vec::new();
    // `None` when a file cannot be read and may need any of the entries.
    let others: Option<Vec<serde_yaml_ng::Value>> = others
        .iter()
        .map(|file| serde_yaml_ng::from_str(&std::fs::read_to_string(file).ok()?).ok())
        .collect();
    let clean_up = others.is_some();
    for list in std::iter::once(&doc)
        .chain(others.iter().flatten())
        .filter_map(|doc| doc.get("contexts")?.as_sequence())
    {
        for e in list {
            if let Some(c) = e.get("context") {
                if let Some(n) = c.get("cluster").and_then(serde_yaml_ng::Value::as_str) {
                    kept_clusters.push(n.to_string());
                }
                if let Some(n) = c.get("user").and_then(serde_yaml_ng::Value::as_str) {
                    kept_users.push(n.to_string());
                }
            }
        }
    }

    // Drop the removed context's cluster/user when nothing references them
    // any more.
    let removed_context = removed.get("context");
    let orphan_cluster = removed_context
        .and_then(|c| c.get("cluster"))
        .and_then(serde_yaml_ng::Value::as_str)
        .map(str::to_string)
        .filter(|n| clean_up && !kept_clusters.iter().any(|k| k == n));
    if let Some(cluster_name) = orphan_cluster {
        remove_named_entry(&mut doc, "clusters", &cluster_name);
    }
    let orphan_user = removed_context
        .and_then(|c| c.get("user"))
        .and_then(serde_yaml_ng::Value::as_str)
        .map(str::to_string)
        .filter(|n| clean_up && !kept_users.iter().any(|k| k == n));
    if let Some(user_name) = orphan_user {
        remove_named_entry(&mut doc, "users", &user_name);
    }

    // current-context handling.
    let was_current = doc
        .get("current-context")
        .and_then(serde_yaml_ng::Value::as_str)
        == Some(context);
    if was_current {
        let replacement = new_current.filter(|n| remaining.iter().any(|r| r == n));
        let mut fresh = serde_yaml_ng::Mapping::new();
        if let Some(map) = doc.as_mapping() {
            for (k, v) in map {
                if k.as_str() == Some("current-context") {
                    continue;
                }
                fresh.insert(k.clone(), v.clone());
            }
        }
        if let Some(n) = replacement {
            fresh.insert(
                serde_yaml_ng::Value::String("current-context".into()),
                serde_yaml_ng::Value::String(n.to_string()),
            );
        }
        doc = serde_yaml_ng::Value::Mapping(fresh);
    }

    let out = serde_yaml_ng::to_string(&doc).context("failed to serialize kubeconfig file")?;
    replace_file(path, &out).context("failed to write kubeconfig file")
}

/// Write a file in one step, so that a crash cannot leave half of it.
fn replace_file(path: &Path, text: &str) -> std::io::Result<()> {
    // The file itself when `path` is a link to it.
    let path = path.canonicalize()?;
    let mut partial = path.clone().into_os_string();
    partial.push(".podscope-partial");
    let partial = PathBuf::from(partial);
    std::fs::write(&partial, text)?;
    std::fs::set_permissions(&partial, std::fs::metadata(&path)?.permissions())?;
    std::fs::rename(&partial, &path).inspect_err(|_| {
        let _ = std::fs::remove_file(&partial);
    })
}

/// Remove the `{list}` entry whose `name` is `name` (orphan cleanup).
fn remove_named_entry(doc: &mut serde_yaml_ng::Value, list: &str, name: &str) {
    if let Some(entries) = doc
        .get_mut(list)
        .and_then(serde_yaml_ng::Value::as_sequence_mut)
    {
        entries.retain(|e| e.get("name").and_then(serde_yaml_ng::Value::as_str) != Some(name));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const KC: &str = r#"apiVersion: v1
kind: Config
current-context: dev
clusters:
- name: c-dev
  cluster:
    server: https://dev.example:6443
- name: c-prod
  cluster:
    server: https://prod.example:6443
users:
- name: u-dev
  user:
    token: dev-token
- name: u-prod
  user:
    token: prod-token
contexts:
- name: dev
  context:
    cluster: c-dev
    user: u-dev
    namespace: default
- name: prod
  context:
    cluster: c-prod
    user: u-prod
preferences: {}
"#;

    fn temp_kc(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("podscope-k8s-test-{name}"));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.yaml");
        std::fs::write(&path, KC).unwrap();
        path
    }

    fn names(list: &serde_yaml_ng::Value, key: &str) -> Vec<String> {
        list.get(key)
            .and_then(serde_yaml_ng::Value::as_sequence)
            .map(|l| {
                l.iter()
                    .filter_map(|e| e.get("name").and_then(serde_yaml_ng::Value::as_str))
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default()
    }

    #[test]
    fn removes_context_and_keeps_referenced_entries() {
        let path = temp_kc("keep");
        remove_context_from_kubeconfig(&path, "dev", Some("prod")).unwrap();
        let doc: serde_yaml_ng::Value =
            serde_yaml_ng::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        // dev is gone, so c-dev/u-dev became orphans and must be removed;
        // c-prod/u-prod are still referenced and stay.
        assert_eq!(names(&doc, "contexts"), vec!["prod".to_string()]);
        assert_eq!(names(&doc, "clusters"), vec!["c-prod".to_string()]);
        assert_eq!(names(&doc, "users"), vec!["u-prod".to_string()]);
        // current-context moved to the replacement.
        assert_eq!(
            doc.get("current-context")
                .and_then(serde_yaml_ng::Value::as_str),
            Some("prod")
        );
        std::fs::remove_dir_all(path.parent().unwrap()).ok();
    }

    #[test]
    fn shared_cluster_is_not_orphaned() {
        // Make prod's context reference c-dev too (shared with dev).
        let path = temp_kc("shared");
        let text = std::fs::read_to_string(&path)
            .unwrap()
            .replace("cluster: c-prod", "cluster: c-dev");
        std::fs::write(&path, text).unwrap();
        remove_context_from_kubeconfig(&path, "dev", None).unwrap();
        let doc: serde_yaml_ng::Value =
            serde_yaml_ng::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(names(&doc, "contexts"), vec!["prod".to_string()]);
        // c-dev stays (prod still references it); c-prod is untouched —
        // only the removed context's orphans are cleaned, not unrelated
        // entries. u-dev is gone (nothing references it any more).
        assert_eq!(
            names(&doc, "clusters"),
            vec!["c-dev".to_string(), "c-prod".to_string()]
        );
        assert_eq!(names(&doc, "users"), vec!["u-prod".to_string()]);
        // No replacement given and dev was current → key dropped.
        assert!(doc.get("current-context").is_none());
        std::fs::remove_dir_all(path.parent().unwrap()).ok();
    }

    #[test]
    fn removing_non_current_keeps_current() {
        let path = temp_kc("noncurrent");
        remove_context_from_kubeconfig(&path, "prod", None).unwrap();
        let doc: serde_yaml_ng::Value =
            serde_yaml_ng::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(names(&doc, "contexts"), vec!["dev".to_string()]);
        assert_eq!(
            doc.get("current-context")
                .and_then(serde_yaml_ng::Value::as_str),
            Some("dev")
        );
        std::fs::remove_dir_all(path.parent().unwrap()).ok();
    }

    #[test]
    fn entries_used_from_another_file_are_kept() {
        let path = temp_kc("siblings");
        let other = path.with_file_name("other.yaml");
        let context = "contexts:\n- name: more\n  context: {cluster: c-dev, user: elsewhere}\n";
        std::fs::write(&other, context).unwrap();
        remove_context(&path, std::slice::from_ref(&other), "dev", None).unwrap();
        let doc: serde_yaml_ng::Value =
            serde_yaml_ng::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(names(&doc, "clusters"), ["c-dev", "c-prod"]);
        assert_eq!(names(&doc, "users"), ["u-prod"]);
        std::fs::remove_dir_all(path.parent().unwrap()).ok();
    }

    // Everything that is listed must be possible to connect to.
    #[test]
    fn missing_and_broken_files_do_not_affect_the_others() {
        let path = temp_kc("broken-sibling");
        let broken = path.with_file_name("broken.yaml");
        std::fs::write(&broken, "contexts: 1").unwrap();
        let files = [path.with_file_name("missing.yaml"), broken, path.clone()];
        let found = load_contexts_from(&files, &[]);
        assert_eq!(found.problems.len(), 1);
        assert_eq!(found.list.len(), 2);
        let kubeconfig = kubeconfig_of(&found.list[0], &files).unwrap();
        assert_eq!(kubeconfig.contexts.len(), 2);
        assert_eq!(kubeconfig.auth_infos.len(), 2);
        std::fs::remove_dir_all(path.parent().unwrap()).ok();
    }

    #[test]
    fn unknown_context_is_an_error() {
        let path = temp_kc("missing");
        let err = remove_context_from_kubeconfig(&path, "nope", None).unwrap_err();
        assert!(format!("{err:#}").contains("not found"));
        std::fs::remove_dir_all(path.parent().unwrap()).ok();
    }

    #[test]
    fn pasted_yaml_parses() {
        let kc = Kubeconfig::from_yaml(KC).unwrap();
        assert_eq!(kc.contexts.len(), 2);
        assert_eq!(kc.current_context.as_deref(), Some("dev"));
    }

    /// Two files whose clusters and users have the same names, as kubeadm
    /// writes them.
    fn kubeadm_file(dir: &Path, context: &str) -> PathBuf {
        let path = dir.join(format!("{context}.yaml"));
        let text = KC
            .replace("name: dev\n", &format!("name: {context}\n"))
            .replace("https://dev.example", &format!("https://{context}.example"));
        std::fs::write(&path, text).unwrap();
        path
    }

    #[tokio::test]
    async fn an_added_context_connects_with_its_own_file() {
        #[allow(deprecated)]
        let _ = rustls::crypto::ring::default_provider().install_default();
        let dir = std::env::temp_dir().join("podscope-k8s-test-added");
        std::fs::create_dir_all(&dir).unwrap();
        let (one, two) = (kubeadm_file(&dir, "one"), kubeadm_file(&dir, "two"));
        let additional = [two.to_string_lossy().to_string()];

        let found = load_contexts_from(std::slice::from_ref(&one), &additional);
        let names: Vec<&str> = found.list.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["one", "prod", "two"]);
        let context = &found.list[2];
        assert_eq!(context.server.as_deref(), Some("https://two.example:6443"));

        let kubeconfig = Kubeconfig::read_from(context.source.as_ref().unwrap()).unwrap();
        let options = KubeConfigOptions {
            context: Some(context.name.clone()),
            ..Default::default()
        };
        let config = kube::Config::from_custom_kubeconfig(kubeconfig, &options)
            .await
            .unwrap();
        assert_eq!(config.cluster_url.host(), Some("two.example"));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn added_files_work_without_a_default_kubeconfig() {
        let path = temp_kc("only-added");
        let missing = path.with_file_name("missing");
        let found = load_contexts_from(&[missing], &[path.to_string_lossy().to_string()]);
        assert_eq!(found.list.len(), 2);
        assert_eq!(found.problems, []);
        assert_eq!(found.list[0].source.as_ref(), Some(&path));

        let nothing = load_contexts_from(&[], &[]);
        assert_eq!(nothing.problems[0].message, "No kubeconfig found");
        std::fs::remove_dir_all(path.parent().unwrap()).ok();
    }

    #[test]
    fn a_default_context_knows_its_file_and_hidden_names_are_reported() {
        let dir = std::env::temp_dir().join("podscope-k8s-test-files");
        std::fs::create_dir_all(&dir).unwrap();
        let (one, two) = (kubeadm_file(&dir, "one"), kubeadm_file(&dir, "two"));
        let found = load_contexts_from(&[one.clone(), two.clone()], &[]);
        let file_of = |name: &str| &found.list.iter().find(|c| c.name == name).unwrap().file;
        assert_eq!(file_of("one"), &one);
        assert_eq!(file_of("two"), &two);

        let text = std::fs::read_to_string(&two).unwrap();
        std::fs::write(&two, text.replace("prod.example", "other.example")).unwrap();
        let found = load_contexts_from(&[one], &[two.to_string_lossy().to_string()]);
        assert_eq!(found.problems.len(), 1, "{:?}", found.problems);
        assert!(found.problems[0].message.contains("\"prod\" is not listed"));
        assert_eq!(found.problems[0].added_file.as_ref(), Some(&two));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn removing_a_context_leaves_no_partial_file() {
        let path = temp_kc("atomic");
        remove_context_from_kubeconfig(&path, "dev", None).unwrap();
        assert_eq!(
            std::fs::read_dir(path.parent().unwrap()).unwrap().count(),
            1
        );
        std::fs::remove_dir_all(path.parent().unwrap()).ok();
    }

    /// Connects to a server that gives `reply` to every request.
    async fn connect_to_server(name: &str, reply: Option<&'static str>) -> Result<Option<String>> {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        #[allow(deprecated)]
        let _ = rustls::crypto::ring::default_provider().install_default();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        match reply {
            Some(reply) => {
                tokio::spawn(async move {
                    while let Ok((mut stream, _)) = listener.accept().await {
                        let _ = stream.read(&mut [0; 4096]).await;
                        let _ = stream.write_all(reply.as_bytes()).await;
                    }
                });
            }
            None => drop(listener),
        }
        let path = temp_kc(name);
        let text = KC.replace("https://dev.example:6443", &format!("http://{address}"));
        std::fs::write(&path, text).unwrap();
        let context = contexts_of(&Kubeconfig::read_from(&path)?, &path);
        let connected = connect(&context).await;
        std::fs::remove_dir_all(path.parent().unwrap()).ok();
        connected.map(|(_, version)| version)
    }

    fn contexts_of(document: &Kubeconfig, path: &Path) -> ContextInfo {
        super::contexts_of(document, document, Some(path), path)
            .into_iter()
            .find(|context| context.name == "dev")
            .unwrap()
    }

    #[tokio::test]
    async fn only_a_server_that_answers_counts_as_connected() {
        assert!(connect_to_server("refused", None).await.is_err());
        let denied = "HTTP/1.1 403 Forbidden\r\ncontent-length: 0\r\nconnection: close\r\n\r\n";
        assert_eq!(
            connect_to_server("denied", Some(denied)).await.unwrap(),
            None
        );
        let signed_out =
            "HTTP/1.1 401 Unauthorized\r\ncontent-length: 0\r\nconnection: close\r\n\r\n";
        assert!(connect_to_server("401", Some(signed_out)).await.is_err());
    }
}
