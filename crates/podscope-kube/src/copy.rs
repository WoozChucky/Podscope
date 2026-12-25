//! Copies files and folders between this PC and a container, by way of the `tar`
//! in it. Its arguments go to it as they are, never through a shell.
//!
//! Copies are registered globally, so that they can be listed and stopped
//! wherever they were started.

mod pack;
mod unpack;

use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use anyhow::{anyhow, bail, ensure, Context, Result};
use k8s_openapi::api::core::v1::Pod;
use kube::api::{Api, AttachParams};
use kube::Client;
use podscope_settings::locks::is_same_server;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::sync::{mpsc, watch};

use crate::exec::{self, ExecProblem};
use crate::manifest;

pub use unpack::is_allowed_name;

/// What to copy, and where to.
#[derive(Clone, Debug, PartialEq)]
pub enum Way {
    FromPod {
        /// The file or folder in the container, from [`clean_path`].
        path: String,
        /// The folder on this PC that it is put into.
        folder: PathBuf,
        /// What is there under this name, which the user agreed to lose.
        replace: Option<There>,
    },
    ToPod {
        /// The file or folder on this PC.
        source: PathBuf,
        /// The folder in the container that it is put into, from
        /// [`clean_path`].
        folder: String,
    },
}

/// What tells something on this PC from what took its place, or from itself
/// before it changed.
#[derive(Clone, Debug, PartialEq)]
pub struct There {
    pub is_link: bool,
    pub is_folder: bool,
    created: Option<SystemTime>,
    changed: Option<SystemTime>,
}

impl There {
    /// `None` if there is nothing.
    pub fn at(path: &Path) -> Option<Self> {
        let there = fs::symlink_metadata(path).ok()?;
        Some(Self {
            is_link: there.is_symlink(),
            is_folder: there.is_dir(),
            created: there.created().ok(),
            changed: there.modified().ok(),
        })
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct CopyRequest {
    /// Name of the context the Pod belongs to.
    pub cluster: String,
    /// The address of its API server.
    pub server: String,
    pub namespace: String,
    pub pod: String,
    pub container: String,
    pub way: Way,
}

/// What did not come along.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct LeftOut {
    pub links: u64,
    /// Devices, pipes and the like.
    pub special: u64,
    /// Those with a name or path that this PC does not allow.
    pub names: u64,
    /// Those with the name of another one, for Windows also in upper and lower
    /// case.
    pub repeated: u64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Copied {
    pub files: u64,
    pub bytes: u64,
    pub left_out: LeftOut,
    /// Files grew, changed or went away while they were read, as logs do.
    pub has_changed: bool,
    /// The cluster did not say whether all of it arrived in the Pod.
    pub is_unconfirmed: bool,
}

/// How far a copy is.
#[derive(Default)]
pub(crate) struct Progress {
    files: AtomicU64,
    bytes: AtomicU64,
    has_changed: AtomicBool,
    is_unconfirmed: AtomicBool,
}

impl Progress {
    fn add_file(&self) {
        self.files.fetch_add(1, Ordering::Relaxed);
    }

    fn add_bytes(&self, count: u64) {
        self.bytes.fetch_add(count, Ordering::Relaxed);
    }

    fn files(&self) -> u64 {
        self.files.load(Ordering::Relaxed)
    }

    fn bytes(&self) -> u64 {
        self.bytes.load(Ordering::Relaxed)
    }
}

// ------------------------------------------------------------- the paths ---

/// The path of something in a container, without what does not matter in it. An
/// error is for the user.
pub fn clean_path(path: &str) -> Result<String, String> {
    let path = path.trim();
    if path.is_empty() {
        return Err("Enter a path in the container.".into());
    }
    if !path.starts_with('/') {
        return Err("The path in the container has to start with \"/\".".into());
    }
    if path.contains(char::is_control) {
        return Err("The path in the container has characters that cannot be shown.".into());
    }
    let parts = path.split('/').filter(|part| !matches!(*part, "" | "."));
    let parts: Vec<_> = parts.collect();
    // Behind a link it would lead somewhere else than it seems.
    if parts.contains(&"..") {
        return Err("Write the path in the container without \"..\".".into());
    }
    Ok(format!("/{}", parts.join("/")))
}

/// The folder and the name in it. The root has no name.
fn split(path: &str) -> (&str, Option<&str>) {
    match path.rsplit_once('/') {
        Some((_, "")) | None => ("/", None),
        Some(("", name)) => ("/", Some(name)),
        Some((folder, name)) => (folder, Some(name)),
    }
}

/// The name that a path in a container gets on this PC. The root of a container
/// is named after its Pod. An error is for the user.
pub fn name_here(path: &str, pod: &str) -> Result<String, String> {
    let name = split(path).1.unwrap_or(pod);
    match is_allowed_name(name) {
        true => Ok(name.to_string()),
        false => Err(format!("Windows does not allow the name \"{name}\".")),
    }
}

/// Text from a container without what could upset a window, and not too much of
/// it.
fn printable(text: &str) -> String {
    let shown = text.chars().filter(|c| !c.is_control() || *c == '\n');
    let shown: String = shown.take(1000).collect();
    shown.trim().to_string()
}

fn pack_command(path: &str) -> Vec<String> {
    let (folder, name) = split(path);
    let mut command = vec!["tar", "cf", "-", "-C", folder];
    // With "./" before it, a name is never an option, nor a pattern.
    let name = name.map(|name| format!("./{name}"));
    match &name {
        Some(name) => command.extend(["--", name]),
        // They have no end, or are not files.
        None => command.extend([
            "--exclude=./proc",
            "--exclude=./sys",
            "--exclude=./dev",
            "--",
            ".",
        ]),
    }
    command.into_iter().map(String::from).collect()
}

fn unpack_command(folder: &str) -> Vec<String> {
    // Everything belongs to whoever runs `tar`, and is as old as the copy.
    let command = ["tar", "-xmof", "-", "-C", folder];
    command.into_iter().map(String::from).collect()
}

// ------------------------------------------------------- those that run ---

/// Cloneable, UI-friendly view of a copy that runs.
#[derive(Clone, Debug, PartialEq)]
pub struct CopyInfo {
    pub id: u64,
    pub request: CopyRequest,
    pub files: u64,
    pub bytes: u64,
    pub is_stopping: bool,
}

struct Running {
    id: u64,
    request: CopyRequest,
    progress: Arc<Progress>,
    stop: watch::Sender<bool>,
}

static RUNNING: Mutex<Vec<Running>> = Mutex::new(Vec::new());
static NEXT_ID: AtomicU64 = AtomicU64::new(1);

pub fn list() -> Vec<CopyInfo> {
    let running = RUNNING.lock().unwrap();
    let info = |copy: &Running| CopyInfo {
        id: copy.id,
        request: copy.request.clone(),
        files: copy.progress.files(),
        bytes: copy.progress.bytes(),
        is_stopping: *copy.stop.borrow(),
    };
    running.iter().map(info).collect()
}

/// Tells a copy to stop. It is in the list until it has cleaned up.
///
/// Container runtimes do not end a program whose output nobody reads any more, so
/// a `tar` that was sending stays in the container and waits, as with `kubectl`.
pub fn stop(id: u64) {
    stop_where(|copy| copy.id == id);
}

/// Tells all copies to this PC to stop.
pub fn stop_from_pods() {
    stop_where(|copy| matches!(copy.request.way, Way::FromPod { .. }));
}

/// Tells all copies from and to a cluster to stop.
pub fn stop_on(server: &str) {
    stop_where(|copy| is_same_server(&copy.request.server, server));
}

fn stop_where(is_meant: impl Fn(&Running) -> bool) {
    let running = RUNNING.lock().unwrap();
    for copy in running.iter().filter(|copy| is_meant(copy)) {
        copy.stop.send_replace(true);
    }
}

/// Keeps a copy in the list.
struct Registered(u64);

impl Drop for Registered {
    fn drop(&mut self) {
        RUNNING.lock().unwrap().retain(|copy| copy.id != self.0);
    }
}

fn register(request: &CopyRequest) -> (Registered, Arc<Progress>, watch::Receiver<bool>) {
    let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let progress = Arc::new(Progress::default());
    let (stop, is_stopped) = watch::channel(false);
    RUNNING.lock().unwrap().push(Running {
        id,
        request: request.clone(),
        progress: progress.clone(),
        stop,
    });
    (Registered(id), progress, is_stopped)
}

/// Copies to the end, or until it is stopped. Dropping this does not clean up.
pub async fn run(client: &Client, request: &CopyRequest) -> Result<Copied> {
    let (_registered, progress, stopped) = register(request);
    let left_out = match &request.way {
        Way::FromPod {
            path,
            folder,
            replace,
        } => {
            let name = name_here(path, &request.pod).map_err(|e| anyhow!(e))?;
            let to = (folder.clone(), name, replace.clone());
            from_pod(client, request, path, to, &progress, stopped).await
        }
        Way::ToPod { source, folder } => {
            to_pod(client, request, source, folder, &progress, stopped).await
        }
    }?;
    Ok(Copied {
        files: progress.files(),
        bytes: progress.bytes(),
        left_out,
        has_changed: progress.has_changed.load(Ordering::Relaxed),
        is_unconfirmed: progress.is_unconfirmed.load(Ordering::Relaxed),
    })
}

/// Ends when the user stops the copy.
async fn until_stopped(mut stopped: watch::Receiver<bool>) -> anyhow::Error {
    if stopped.wait_for(|is_stopped| *is_stopped).await.is_err() {
        // Nobody can stop it any more.
        std::future::pending::<()>().await;
    }
    anyhow!("The copy was stopped.")
}

// --------------------------------------------------- between the threads ---

/// The size of the pieces that go from one side to the other.
const PIECE: usize = 64 * 1024;

/// How many of them wait for the slower side.
const PIECES: usize = 16;

/// Reads the pieces that arrive. The end of them is the end of the data.
struct Pieces {
    from: mpsc::Receiver<Vec<u8>>,
    piece: Vec<u8>,
    done: usize,
}

impl Read for Pieces {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if self.done == self.piece.len() {
            let Some(piece) = self.from.blocking_recv() else {
                return Ok(0);
            };
            (self.piece, self.done) = (piece, 0);
        }
        let read = Read::read(&mut &self.piece[self.done..], buffer)?;
        self.done += read;
        Ok(read)
    }
}

/// Sends what is written on in pieces.
struct Sending {
    to: mpsc::Sender<Vec<u8>>,
    piece: Vec<u8>,
}

impl Write for Sending {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.piece.extend_from_slice(data);
        if self.piece.len() >= PIECE {
            self.flush()?;
        }
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        let piece = std::mem::take(&mut self.piece);
        if piece.is_empty() {
            return Ok(());
        }
        let sent = self.to.blocking_send(piece);
        sent.map_err(|_| io::ErrorKind::BrokenPipe.into())
    }
}

/// What a program says about its problems.
#[derive(Debug, Default)]
struct Complaints {
    /// The start of it.
    text: String,
    /// All of it is about files that changed while `tar` read them.
    is_harmless: bool,
}

async fn complaints(from: impl AsyncRead + Unpin) -> Complaints {
    /// No name in a container is longer than this.
    const LONGEST: u64 = 16 * 1024;
    let mut from = BufReader::new(from);
    let (mut text, mut has_changed, mut is_harmless) = (String::new(), false, true);
    loop {
        let mut line = Vec::new();
        // The rest is read too, so that the program does not wait.
        match (&mut from).take(LONGEST).read_until(b'\n', &mut line).await {
            Ok(1..) => {}
            _ => break,
        }
        let line = String::from_utf8_lossy(&line);
        match kind_of(line.trim_end()) {
            Complaint::Changed => has_changed = true,
            Complaint::Nothing => {}
            Complaint::Other => is_harmless = false,
        }
        if text.len() < 64 * 1024 {
            text.push_str(&line);
        }
    }
    Complaints {
        text: text.trim().to_string(),
        is_harmless: is_harmless && has_changed,
    }
}

#[derive(Debug, PartialEq)]
enum Complaint {
    /// A file grew, changed or went away while GNU `tar` read it. It then ends
    /// with 1.
    Changed,
    /// Does not count as a problem for `tar` either.
    Nothing,
    /// Also a file that became shorter. It is filled up with zeros, which is not
    /// the file any more.
    Other,
}

fn kind_of(line: &str) -> Complaint {
    let ends = |with: &str| line.ends_with(with);
    if ends(": file changed as we read it") || ends(": File removed before we read it") {
        Complaint::Changed
    } else if line.is_empty() || ends(": socket ignored") {
        Complaint::Nothing
    } else {
        Complaint::Other
    }
}

/// How long to wait for the last words of a program that has ended.
const LAST_WORDS: Duration = Duration::from_secs(3);

/// Why `tar` failed, for the user.
async fn explain(
    problem: ExecProblem,
    container: &str,
    complaints: tokio::task::JoinHandle<Complaints>,
) -> anyhow::Error {
    match problem {
        ExecProblem::Missing => anyhow!(
            "Container {container} has no \"tar\", which copying needs. \
             In a debug container that looks into it, its files are below /proc/1/root."
        ),
        ExecProblem::NotStarted(why) => anyhow!("\"tar\" did not start: {}", printable(&why)),
        ExecProblem::Lost => anyhow!("The connection to the Pod was lost."),
        ExecProblem::Code(code) => anyhow!(failed_with(code, &last_words(complaints).await.text)),
    }
}

async fn last_words(complaints: tokio::task::JoinHandle<Complaints>) -> Complaints {
    let said = tokio::time::timeout(LAST_WORDS, complaints).await;
    said.ok().and_then(Result::ok).unwrap_or_default()
}

fn failed_with(code: i32, said: &str) -> String {
    match printable(said) {
        said if said.is_empty() => format!("\"tar\" in the container ended with {code}."),
        said => format!("\"tar\" in the container ended with {code}: {said}"),
    }
}

// --------------------------------------------------------- from the Pod ---

/// What arrives, under another name until it is complete. Goes away with this.
struct Partial(PathBuf);

impl Partial {
    fn new(folder: &Path) -> Result<Self> {
        ensure!(folder.is_dir(), "There is no folder {}.", folder.display());
        let name = format!(".podscope-copy-{}", crate::debug::random_ending());
        let own = folder.join(name);
        fs::create_dir(&own).with_context(|| format!("Could not write to {}", folder.display()))?;
        Ok(Self(own))
    }

    fn content(&self) -> PathBuf {
        self.0.join("new")
    }

    /// Gives the complete copy its name. What had that name before goes away as a
    /// whole, so that nothing is written into it or through links in it.
    fn finish(self, to: &Path, replace: Option<&There>) -> Result<()> {
        let old = self.0.join("old");
        let there = There::at(to);
        let is_there = there.is_some();
        if is_there {
            ensure!(replace.is_some(), "{} exists by now.", to.display());
            // Nobody agreed to lose this.
            ensure!(
                replace == there.as_ref(),
                "{} changed during the copy, so it was left as it is.",
                to.display()
            );
            fs::rename(to, &old).with_context(|| format!("Could not replace {}", to.display()))?;
        }
        if let Err(e) = fs::rename(self.content(), to) {
            if is_there {
                // It must not go away with the rest.
                if let Err(back) = fs::rename(&old, to) {
                    let kept = old.display().to_string();
                    std::mem::forget(self);
                    bail!(
                        "Could not write {}. What was there is now {kept}. {back}",
                        to.display()
                    );
                }
            }
            return Err(e).with_context(|| format!("Could not write {}", to.display()));
        }
        Ok(())
    }
}

impl Drop for Partial {
    fn drop(&mut self) {
        // This does not follow links, and removes them instead.
        let _ = fs::remove_dir_all(&self.0);
    }
}

async fn blocking<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Result<T> {
    Ok(tokio::task::spawn_blocking(work).await?)
}

async fn from_pod(
    client: &Client,
    request: &CopyRequest,
    path: &str,
    (folder, name, replace): (PathBuf, String, Option<There>),
    progress: &Arc<Progress>,
    stopped: watch::Receiver<bool>,
) -> Result<LeftOut> {
    let to = folder.join(name);
    let partial = blocking(move || Partial::new(&folder)).await??;

    let (sender, from) = mpsc::channel(PIECES);
    let wanted = split(path).1.map(String::from);
    let (content, counted) = (partial.content(), progress.clone());
    let unpacking = blocking(move || {
        let pieces = Pieces {
            from,
            piece: Vec::new(),
            done: 0,
        };
        unpack::unpack(pieces, wanted.as_deref(), &content, &counted)
    });
    let unpacking = tokio::spawn(unpacking);
    // Without the sender, the other side comes to its end.
    let received = tokio::select! {
        received = receive(client, request, path, sender, progress) => received,
        stopped = until_stopped(stopped) => Err(stopped),
    };
    let unpacked = unpacking.await?;
    let result = match (received, unpacked) {
        (Err(e), _) => Err(e),
        (Ok(Received::All), unpacked) => unpacked.and_then(|unpacked| unpacked),
        // Why it stopped reading says more than that it did.
        (Ok(Received::NotAll), Err(e) | Ok(Err(e))) => Err(e),
        (Ok(Received::NotAll), Ok(Ok(_))) => Err(anyhow!("The copy ended too early.")),
    };
    blocking(move || {
        let left_out = result?;
        partial.finish(&to, replace.as_ref())?;
        Ok(left_out)
    })
    .await?
}

enum Received {
    All,
    /// The other side did not want any more.
    NotAll,
}

/// Sends what is in the container on.
async fn receive(
    client: &Client,
    request: &CopyRequest,
    path: &str,
    pieces: mpsc::Sender<Vec<u8>>,
    progress: &Progress,
) -> Result<Received> {
    let pods: Api<Pod> = Api::namespaced(client.clone(), &request.namespace);
    let params = AttachParams::default()
        .container(&request.container)
        .stdin(false)
        .max_stdout_buf_size(4 * PIECE);
    let tar = pods.exec(&request.pod, pack_command(path), &params).await;
    let mut tar = tar.map_err(manifest::explain)?;
    let status = tar.take_status().context("no status")?;
    let mut output = tar.stdout().context("no output")?;
    let complaints = tokio::spawn(complaints(tar.stderr().context("no errors")?));
    loop {
        let mut piece = Vec::with_capacity(PIECE);
        if output.read_buf(&mut piece).await? == 0 {
            break;
        }
        if pieces.send(piece).await.is_err() {
            return Ok(Received::NotAll);
        }
    }
    match exec::outcome(status.await.as_ref()) {
        Ok(()) => Ok(Received::All),
        // The archive is whole, which the other side looks at too.
        Err(ExecProblem::Code(1)) => {
            let said = last_words(complaints).await;
            ensure!(said.is_harmless, failed_with(1, &said.text));
            progress.has_changed.store(true, Ordering::Relaxed);
            Ok(Received::All)
        }
        Err(problem) => Err(explain(problem, &request.container, complaints).await),
    }
}

// ----------------------------------------------------------- to the Pod ---

async fn to_pod(
    client: &Client,
    request: &CopyRequest,
    source: &Path,
    folder: &str,
    progress: &Arc<Progress>,
    stopped: watch::Receiver<bool>,
) -> Result<LeftOut> {
    let name = source
        .file_name()
        .context("A whole drive cannot be copied.")?;
    let name = name.to_str().context("The name of this is not text.")?;
    let (source, name) = (source.to_path_buf(), name.to_string());
    let pods: Api<Pod> = Api::namespaced(client.clone(), &request.namespace);
    let params = AttachParams::default()
        .container(&request.container)
        .stdin(true)
        .stdout(false)
        .max_stdin_buf_size(4 * PIECE);
    // Whether `tar` can have written something already.
    let has_begun = AtomicBool::new(false);
    let sending = async {
        let mut tar = pods
            .exec(&request.pod, unpack_command(folder), &params)
            .await
            .map_err(manifest::explain)?;
        has_begun.store(true, Ordering::Relaxed);
        let mut input = tar.stdin().context("no input")?;
        let complaints = tokio::spawn(complaints(tar.stderr().context("no errors")?));
        let status = tar.take_status().context("no status")?;
        tokio::pin!(status);

        let (to, mut pieces) = mpsc::channel(PIECES);
        let unconfirmed = &progress.is_unconfirmed;
        let progress = progress.clone();
        let packing = tokio::spawn(blocking(move || {
            let piece = Vec::new();
            pack::pack(&source, &name, Sending { to, piece }, &progress)
        }));
        let send_all = async {
            while let Some(piece) = pieces.recv().await {
                input.write_all(&piece).await?;
            }
            input.flush().await
        };
        // Nobody reads the input of a program that has ended.
        let ended = tokio::select! {
            sent = send_all => match sent {
                Ok(()) => None,
                Err(_) => Some((&mut status).await),
            },
            status = &mut status => Some(status),
        };
        let (left_out, status) = match ended {
            None => {
                // Before `tar` hears that this is all.
                let left_out = packing.await???;
                input.shutdown().await?;
                let status = status.await;
                if status.is_none() {
                    // Before Kubernetes 1.30 the end of the input ends the whole
                    // connection, and then nobody says how `tar` ended.
                    unconfirmed.store(true, Ordering::Relaxed);
                    return Ok(left_out);
                }
                (Some(left_out), status)
            }
            Some(status) => {
                // It does not have to read the empty end of the archive.
                while exec::outcome(status.as_ref()).is_ok() && pieces.recv().await.is_some() {}
                drop(pieces);
                (packing.await??.ok(), status)
            }
        };
        match (exec::outcome(status.as_ref()), left_out) {
            (Ok(()), Some(left_out)) => Ok(left_out),
            (Ok(()), None) => bail!("\"tar\" in the container ended too early."),
            (Err(problem), _) => {
                let is_run = matches!(problem, ExecProblem::Code(_) | ExecProblem::Lost);
                has_begun.store(is_run, Ordering::Relaxed);
                Err(explain(problem, &request.container, complaints).await)
            }
        }
    };
    let sent = tokio::select! {
        sent = sending => sent,
        stopped = until_stopped(stopped) => Err(stopped),
    };
    sent.map_err(|e| match has_begun.load(Ordering::Relaxed) {
        true => anyhow!("{e:#}\nA part of the copy can be in {folder}."),
        false => e,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A new folder that goes away with the test.
    pub struct Folder(PathBuf);

    impl Folder {
        pub fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    pub fn folder() -> Folder {
        let name = format!("podscope-copy-test-{}", crate::debug::random_ending());
        let folder = std::env::temp_dir().join(name);
        fs::create_dir(&folder).unwrap();
        Folder(folder)
    }

    /// Links to a folder. On Windows it is a junction, which everybody may make.
    pub fn link(to: &Path, link: &Path) {
        #[cfg(unix)]
        std::os::unix::fs::symlink(to, link).unwrap();
        #[cfg(windows)]
        {
            let mut mklink = std::process::Command::new("cmd");
            mklink.args(["/c", "mklink", "/J"]).arg(link).arg(to);
            assert!(mklink.output().unwrap().status.success());
        }
    }

    fn command(path: &str) -> String {
        pack_command(&clean_path(path).unwrap()).join(" ")
    }

    #[test]
    fn paths_go_to_tar_as_they_are() {
        assert_eq!(command("/var/log/app"), "tar cf - -C /var/log -- ./app");
        assert_eq!(command(" /var//log/./ "), "tar cf - -C /var -- ./log");
        assert_eq!(command("/-dash"), "tar cf - -C / -- ./-dash");
        let spaces = pack_command(&clean_path("/a b/c; d").unwrap());
        assert_eq!(spaces[4..], ["/a b", "--", "./c; d"]);
        let root = command("/");
        assert!(root.starts_with("tar cf - -C / ") && root.ends_with(" -- ."));
        let to = unpack_command(&clean_path("/tmp/").unwrap());
        assert_eq!(to, ["tar", "-xmof", "-", "-C", "/tmp"]);
    }

    #[tokio::test]
    async fn files_that_change_while_they_are_read_are_no_problem() {
        let is_harmless = async |said: &str| complaints(said.as_bytes()).await.is_harmless;
        let grew = "tar: ./app/a.log: file changed as we read it\n";
        let gone = "tar: ./app/b.log: File removed before we read it\n";
        let socket = "tar: ./app/s: socket ignored\n";
        for said in [grew, gone, &format!("{grew}{socket}{gone}")] {
            assert!(is_harmless(said).await, "{said}");
        }
        // The one at the end counts, however much there is before it.
        let many = grew.repeat(5000);
        assert!(is_harmless(&many).await);
        for other in [
            "tar: ./app/a: File shrank by 9 bytes; padding with zeros",
            "tar: ./app/a: Cannot open: Permission denied",
        ] {
            assert!(!is_harmless(&format!("{grew}{other}\n{grew}")).await);
            assert!(!is_harmless(&format!("{many}{other}")).await, "{other}");
        }
        // Something else made it fail.
        assert!(!is_harmless("").await && !is_harmless(socket).await);
        assert!(complaints(many.as_bytes()).await.text.len() < 70_000);
    }

    #[test]
    fn paths_have_to_be_clear() {
        for path in [
            "",
            "  ",
            "tmp",
            "./tmp",
            "/tmp/../etc",
            "/..",
            "/a\nb",
            "C:\\tmp",
        ] {
            assert!(clean_path(path).is_err(), "{path:?}");
        }
        assert_eq!(clean_path("/").unwrap(), "/");
        assert_eq!(name_here("/var/log", "web").unwrap(), "log");
        assert_eq!(name_here("/", "web").unwrap(), "web");
        assert!(name_here("/dev/nul", "web").is_err());
        assert!(name_here("/data/a:b", "web").is_err());
    }

    /// A copy that is complete, with one file in it.
    fn arrived(folder: &Folder) -> Partial {
        let partial = Partial::new(folder.path()).unwrap();
        fs::create_dir(partial.content()).unwrap();
        fs::write(partial.content().join("a"), "new").unwrap();
        partial
    }

    fn names(folder: &Path) -> Vec<String> {
        let entries = fs::read_dir(folder).unwrap();
        let names = entries.map(|entry| entry.unwrap().file_name().into_string().unwrap());
        let mut names: Vec<_> = names.collect();
        names.sort();
        names
    }

    #[test]
    fn a_copy_gets_its_name_when_it_is_complete() {
        let folder = folder();
        let to = folder.path().join("app");
        let partial = arrived(&folder);
        assert!(!to.exists());
        partial.finish(&to, None).unwrap();
        assert_eq!(names(folder.path()), ["app"]);
        assert_eq!(names(&to), ["a"]);
    }

    #[test]
    fn what_did_not_end_well_leaves_nothing() {
        let folder = folder();
        drop(arrived(&folder));
        assert!(names(folder.path()).is_empty());
        assert!(Partial::new(&folder.path().join("nothing")).is_err());
    }

    #[test]
    fn something_is_only_replaced_when_that_was_agreed() {
        let folder = folder();
        let to = folder.path().join("app");
        fs::create_dir(&to).unwrap();
        fs::write(to.join("old"), "old").unwrap();
        assert!(arrived(&folder).finish(&to, None).is_err());
        assert_eq!(names(folder.path()), ["app"]);
        assert_eq!(names(&to), ["old"]);

        // Another one took its place since, which nobody agreed to lose.
        let agreed = There::at(&to);
        fs::remove_dir_all(&to).unwrap();
        fs::write(&to, "another").unwrap();
        assert!(arrived(&folder).finish(&to, agreed.as_ref()).is_err());
        assert_eq!(fs::read_to_string(&to).unwrap(), "another");

        let agreed = There::at(&to);
        arrived(&folder).finish(&to, agreed.as_ref()).unwrap();
        assert_eq!(names(folder.path()), ["app"]);
        assert_eq!(names(&to), ["a"]);
    }

    #[test]
    fn nothing_is_written_through_a_link_that_is_there() {
        let (folder, other) = (folder(), folder());
        fs::write(other.path().join("a"), "mine").unwrap();
        let to = folder.path().join("app");
        link(other.path(), &to);
        assert!(arrived(&folder).finish(&to, None).is_err());
        let agreed = There::at(&to);
        arrived(&folder).finish(&to, agreed.as_ref()).unwrap();
        // The link is gone, and what it led to is as it was.
        assert!(!fs::symlink_metadata(&to).unwrap().is_symlink());
        assert_eq!(fs::read_to_string(to.join("a")).unwrap(), "new");
        assert_eq!(fs::read_to_string(other.path().join("a")).unwrap(), "mine");
    }

    #[test]
    fn a_copy_is_listed_until_it_ends_and_can_be_stopped() {
        let request = CopyRequest {
            cluster: "dev".into(),
            server: "https://dev.example:6443".into(),
            namespace: "shop".into(),
            pod: "web-1".into(),
            container: "web".into(),
            way: Way::ToPod {
                source: "notes.txt".into(),
                folder: "/tmp".into(),
            },
        };
        let (registered, progress, stopped) = register(&request);
        progress.add_bytes(5);
        let id = registered.0;
        let own = || list().into_iter().find(|copy| copy.id == id);
        assert_eq!(
            (own().unwrap().bytes, own().unwrap().is_stopping),
            (5, false)
        );
        stop_from_pods();
        stop_on("https://other.example:6443");
        assert!(!*stopped.borrow());
        stop(id);
        assert!(*stopped.borrow() && own().unwrap().is_stopping);
        drop(registered);
        assert!(own().is_none());
        let (_registered, _, stopped) = register(&request);
        stop_on(&request.server);
        assert!(*stopped.borrow());
    }

    #[test]
    fn text_from_a_container_is_safe_to_show() {
        assert_eq!(printable("tar: \u{1b}[31ma\nb\r\n"), "tar: [31ma\nb");
        assert!(printable(&"x".repeat(9999)).len() == 1000);
    }
}
