//! The form that copies files and folders to and from a container of a Pod, and
//! what becomes of a copy after that. The copying itself is in
//! [`podscope_kube::copy`].

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::Result;
use kube::Client;
use podscope_kube::copy::{self, clean_path, name_here, Copied, CopyInfo, CopyRequest, There, Way};
use podscope_kube::debug;
use serde_json::Value;

use crate::blocked;
use crate::debug_container::load_pod;
use crate::k8s::ClusterConn;
use crate::model::{self, Context, Model};
use crate::navigation::ProcessRow;
use crate::notice;
use crate::object_menu::{container_names_of, default_container};
use crate::terminal_view::until_read_only;

pub const CONTAINER: &str = "Container";
pub const FROM_POD: &str = "From the Pod";
pub const TO_POD: &str = "To the Pod";
pub const PATH_THERE: &str = "Path in the container";
pub const FOLDER_THERE: &str = "Folder in the container";
pub const FOLDER_HERE: &str = "Folder on this PC";
pub const SOURCE_HERE: &str = "File or folder on this PC";
pub const CHOOSE: &str = "Choose…";
pub const CHOOSE_FILE: &str = "File…";
pub const CHOOSE_FOLDER: &str = "Folder…";
pub const COPY: &str = "Copy";
pub const BACK: &str = "Back";
/// Where one sees the rest of it.
pub const GOES_ON: &str = "The copy goes on when you leave this page. \
                           \"Processes\" in the status bar shows and stops it.";

const CHECK: &str = "check";

// ------------------------------------------------------ copies that run ---

fn count(number: u64, one: &str, more: &str) -> String {
    match number {
        1 => format!("1 {one}"),
        _ => format!("{number} {more}"),
    }
}

fn amount(files: u64, bytes: u64) -> String {
    let units = ["KiB", "MiB", "GiB", "TiB"];
    let mut size = format!("{bytes} B");
    let mut value = bytes as f64;
    for unit in units {
        if value < 1024.0 {
            break;
        }
        value /= 1024.0;
        size = format!("{value:.1} {unit}");
    }
    format!("{}, {size}", count(files, "file", "files"))
}

/// What is copied where, without the Pod.
fn both_ends(way: &Way) -> (String, String) {
    match way {
        Way::FromPod { path, folder, .. } => (path.clone(), folder.display().to_string()),
        Way::ToPod { source, folder } => (source.display().to_string(), folder.clone()),
    }
}

impl From<&CopyInfo> for ProcessRow {
    fn from(copy: &CopyInfo) -> Self {
        let (from, to) = both_ends(&copy.request.way);
        let done = match copy.is_stopping {
            true => "Stopping…".to_string(),
            false => amount(copy.files, copy.bytes),
        };
        let request = &copy.request;
        Self {
            id: copy.id,
            summary: format!("{done} · {from} → {to}"),
            target: format!(
                "{} · {}/{} ({})",
                request.cluster, request.namespace, request.pod, request.container
            ),
        }
    }
}

/// What to tell when a copy has ended.
fn describe(request: &CopyRequest, result: &Result<Copied>) -> (bool, String) {
    let (from, to) = both_ends(&request.way);
    let pod = format!("Pod {}/{}", request.namespace, request.pod);
    let (from, to) = match request.way {
        Way::FromPod { .. } => (format!("{from} of {pod}"), to),
        Way::ToPod { .. } => (from, format!("{to} of {pod}")),
    };
    let copied = match result {
        Ok(copied) => copied,
        Err(e) => return (false, format!("Not copied: {from} to {to}. {e:#}")),
    };
    let left_out = [
        (copied.left_out.links, "link", "links"),
        (
            copied.left_out.special,
            "device or pipe",
            "devices or pipes",
        ),
        (
            copied.left_out.names,
            "name that is not allowed",
            "names that are not allowed",
        ),
        (copied.left_out.repeated, "repeated name", "repeated names"),
    ];
    let left_out = left_out.into_iter().filter(|(number, ..)| *number > 0);
    let left_out: Vec<_> = left_out
        .map(|(number, one, more)| count(number, one, more))
        .collect();
    let mut text = format!(
        "Copied {from} to {to}: {}.",
        amount(copied.files, copied.bytes)
    );
    if !left_out.is_empty() {
        text += &format!(" Left out: {}.", left_out.join(", "));
    }
    if copied.has_changed {
        text += " Some files changed or were deleted while they were read, so the copy can lack them or their latest lines.";
    }
    if copied.is_unconfirmed {
        text += " The cluster did not confirm that all of it arrived, as Kubernetes before 1.30 never does, so look at it there.";
    }
    (!copied.is_unconfirmed, text)
}

/// Copies whatever becomes of the form, and tells how it ended.
///
/// One to a Pod is a change like others, which keeps the last window open. The
/// result never goes to the form, which is about to close and could lose it.
fn copy_to_the_end(client: Client, request: CopyRequest) {
    let is_change = matches!(request.way, Way::ToPod { .. });
    let running = is_change.then(|| notice::Running::new(&request.cluster));
    model::handle().spawn(async move {
        let server = request.server.clone();
        // The lock can also be set by another Podscope.
        let locked = model::handle().spawn(async move {
            until_read_only(&server).await;
            copy::stop_on(&server);
        });
        let result = copy::run(&client, &request).await;
        locked.abort();
        let (ok, text) = describe(&request, &result);
        notice::show(ok, format!("{}: {text}", request.cluster));
        drop(running);
    });
}

/// Said once before Podscope closes and with it ends a copy to this PC.
pub const ENDS_COPY: &str =
    "Files are still being copied from a Pod. Close Podscope again to stop that.";

/// Whether something is still being copied to this PC.
pub fn is_copying_here() -> bool {
    let mut copies = copy::list().into_iter();
    copies.any(|copy| !copy.is_stopping && matches!(copy.request.way, Way::FromPod { .. }))
}

/// How long the end of Podscope waits for copies that clean up.
const CLEANS_UP: Duration = Duration::from_secs(10);

/// Stops the copies to this PC and waits until nothing is left of them. For the
/// end of Podscope, which waits for those to a Pod like for other changes.
pub fn end_copies_from_pods() {
    copy::stop_from_pods();
    let is_from_pod = |copy: &CopyInfo| matches!(copy.request.way, Way::FromPod { .. });
    let start = Instant::now();
    while copy::list().iter().any(is_from_pod) && start.elapsed() < CLEANS_UP {
        std::thread::sleep(Duration::from_millis(20));
    }
}

// ------------------------------------------------------------ the form ---

/// What the form starts with.
#[derive(Debug, PartialEq)]
pub struct Found {
    containers: Vec<String>,
    first: Option<String>,
    /// Where files from elsewhere usually go.
    downloads: Option<String>,
}

impl Found {
    pub fn of(pod: &Value, downloads: Option<String>) -> Self {
        let mut containers = container_names_of(pod, "containers");
        containers.extend(debug::running(pod));
        Self {
            first: default_container(pod),
            containers,
            downloads,
        }
    }
}

fn downloads() -> Option<String> {
    let folder = PathBuf::from(std::env::var_os("USERPROFILE")?).join("Downloads");
    folder.is_dir().then(|| folder.to_str().map(String::from))?
}

/// The two ends of a copy, as they are typed.
#[derive(Default)]
pub struct Paths {
    pub there: String,
    pub here: String,
}

/// What the user has to agree to.
#[derive(Clone, Debug, PartialEq)]
pub struct Question {
    pub text: String,
    /// What the button says that agrees.
    pub agree: &'static str,
    /// What is lost on this PC then.
    pub replaces: Option<There>,
}

/// The form for a copy.
pub struct CopyForm {
    conn: ClusterConn,
    namespace: String,
    pub pod: String,
    pub containers: Vec<String>,
    pub is_loaded: bool,
    pub container: String,
    pub to_pod: bool,
    /// For the way that is not chosen, too.
    from: Paths,
    to: Paths,
    pub busy: bool,
    pub error: Option<String>,
    /// What waits for an answer.
    asking: Option<(CopyRequest, Question)>,
}

pub enum CopyMessage {
    Loaded(Result<Found, String>),
    Container(String),
    ToPod(bool),
    /// The path in the container.
    There(String),
    /// The path on this PC.
    Here(String),
    Copy,
    /// The files on this PC were looked at.
    Checked(Box<CopyRequest>, Result<Option<Question>, String>),
    Agree,
    Back,
    Close,
}

#[derive(Debug, PartialEq)]
pub enum CopyFormRequest {
    Close,
}

/// Whether a copy puts something in this place on this PC.
fn goes_to(request: &CopyRequest, place: &Path) -> bool {
    let Way::FromPod { path, folder, .. } = &request.way else {
        return false;
    };
    let name = name_here(path, &request.pod);
    // Windows does not tell upper from lower case.
    let same = |name| folder.join(name).as_os_str().eq_ignore_ascii_case(place);
    name.is_ok_and(same)
}

/// Looks at this PC before a copy. Returns what the user has to agree to.
fn check(request: &CopyRequest) -> Result<Option<Question>, String> {
    let (folder, path) = match &request.way {
        Way::ToPod { source, folder } => {
            fs::metadata(source).map_err(|e| format!("{}: {e}", source.display()))?;
            if source.file_name().is_none() {
                return Err("A whole drive cannot be copied.".into());
            }
            let text = format!(
                "Copy {} into {folder} in container {} of Pod {}/{}, in cluster {}?\n\
                 Files with the same names there are overwritten.",
                source.display(),
                request.container,
                request.namespace,
                request.pod,
                request.cluster,
            );
            let agree = "Copy to the Pod";
            let replaces = None;
            return Ok(Some(Question {
                text,
                agree,
                replaces,
            }));
        }
        Way::FromPod { path, folder, .. } => (folder, path),
    };
    if !folder.is_dir() {
        return Err(format!("There is no folder {}.", folder.display()));
    }
    let to = folder.join(name_here(path, &request.pod)?);
    if copy::list().iter().any(|copy| goes_to(&copy.request, &to)) {
        return Err(format!(
            "Another copy to {} is still running.",
            to.display()
        ));
    }
    let Some(there) = There::at(&to) else {
        return Ok(None);
    };
    let to = to.display();
    let (what, agree) = match (there.is_link, there.is_folder) {
        (true, _) => (
            "It is a link. The copy takes its place, and what it leads to stays.",
            "Replace",
        ),
        (false, true) => (
            "The folder is deleted with everything in it, and the copy takes its place.",
            "Delete and Replace",
        ),
        (false, false) => ("The copy takes its place.", "Replace"),
    };
    Ok(Some(Question {
        text: format!("{to} exists already.\n{what}"),
        agree,
        replaces: Some(there),
    }))
}

impl CopyForm {
    pub fn new(conn: ClusterConn, namespace: &str, pod: &str) -> Self {
        Self {
            conn,
            namespace: namespace.to_string(),
            pod: pod.to_string(),
            containers: Vec::new(),
            is_loaded: false,
            container: String::new(),
            to_pod: false,
            from: Paths::default(),
            to: Paths {
                there: "/tmp".into(),
                here: String::new(),
            },
            busy: false,
            error: None,
            asking: None,
        }
    }

    pub fn title(&self) -> String {
        format!("Copy files · {}", self.pod)
    }

    /// The paths for the way that is chosen.
    pub fn paths(&self) -> &Paths {
        match self.to_pod {
            true => &self.to,
            false => &self.from,
        }
    }

    fn paths_mut(&mut self) -> &mut Paths {
        match self.to_pod {
            true => &mut self.to,
            false => &mut self.from,
        }
    }

    pub fn question(&self) -> Option<&Question> {
        self.asking.as_ref().map(|(_, question)| question)
    }

    pub fn can_copy(&self) -> bool {
        self.is_loaded && !self.busy && !self.container.is_empty()
    }

    /// Why nothing can be copied now, if the cluster was made read-only.
    pub fn blocked(&self) -> Option<String> {
        blocked::change(&self.conn).map(|blocked| blocked.reason())
    }

    /// What is asked for, or what is wrong with it.
    pub fn request(&self) -> Result<CopyRequest, String> {
        let paths = self.paths();
        let there = clean_path(&paths.there)?;
        let here = PathBuf::from(paths.here.trim());
        if here.as_os_str().is_empty() {
            return Err(match self.to_pod {
                true => "Choose a file or folder on this PC.".into(),
                false => "Choose a folder on this PC.".into(),
            });
        }
        if !here.is_absolute() {
            return Err("Enter the whole path on this PC, with its drive.".into());
        }
        let way = match self.to_pod {
            true => Way::ToPod {
                source: here,
                folder: there,
            },
            false => {
                name_here(&there, &self.pod)?;
                Way::FromPod {
                    path: there,
                    folder: here,
                    replace: None,
                }
            }
        };
        Ok(CopyRequest {
            cluster: self.conn.context.name.clone(),
            server: self.conn.server.clone(),
            namespace: self.namespace.clone(),
            pod: self.pod.clone(),
            container: self.container.clone(),
            way,
        })
    }

    fn copy(&self, request: CopyRequest, cx: &mut Context<Self>) {
        let client = self.conn.client.clone();
        cx.save(move || copy_to_the_end(client, request));
        cx.request(CopyFormRequest::Close);
    }
}

impl Model for CopyForm {
    type Message = CopyMessage;
    type Request = CopyFormRequest;

    fn start(&mut self, cx: &mut Context<Self>) {
        let (client, namespace) = (self.conn.client.clone(), self.namespace.clone());
        let pod = self.pod.clone();
        cx.start("pod to copy from", move |out| async move {
            let pod = load_pod(client, &namespace, &pod).await;
            out.send(CopyMessage::Loaded(
                pod.map(|pod| Found::of(&pod, downloads())),
            ));
        });
    }

    fn update(&mut self, message: CopyMessage, cx: &mut Context<Self>) {
        use CopyMessage as M;
        match message {
            M::Loaded(Ok(found)) => {
                self.containers = found.containers;
                self.container = found.first.unwrap_or_default();
                // The user can have typed something by now.
                if self.from.here.is_empty() {
                    self.from.here = found.downloads.unwrap_or_default();
                }
                self.is_loaded = true;
            }
            M::Loaded(Err(e)) => self.error = Some(e),
            M::Container(container) => self.container = container,
            M::ToPod(to_pod) => {
                self.to_pod = to_pod;
                self.error = None;
            }
            M::There(path) => self.paths_mut().there = path,
            M::Here(path) => self.paths_mut().here = path,
            M::Copy | M::Agree if self.blocked().is_some() => {}
            M::Copy if self.can_copy() && self.asking.is_none() => match self.request() {
                Ok(request) => {
                    self.error = None;
                    self.busy = true;
                    cx.start(CHECK, move |out| async move {
                        let checking = tokio::task::spawn_blocking(move || {
                            let checked = check(&request);
                            (request, checked)
                        });
                        if let Ok((request, checked)) = checking.await {
                            out.send(M::Checked(Box::new(request), checked));
                        }
                    });
                }
                Err(e) => self.error = Some(e),
            },
            M::Copy => {}
            M::Checked(request, checked) => {
                self.busy = false;
                match checked {
                    Ok(None) => self.copy(*request, cx),
                    Ok(Some(question)) => self.asking = Some((*request, question)),
                    Err(e) => self.error = Some(e),
                }
            }
            M::Agree => {
                if let Some((mut request, question)) = self.asking.take() {
                    if let Way::FromPod { replace, .. } = &mut request.way {
                        *replace = question.replaces;
                    }
                    self.copy(request, cx);
                }
            }
            M::Back => self.asking = None,
            M::Close => cx.request(CopyFormRequest::Close),
        }
    }
}

#[cfg(test)]
mod tests {
    use podscope_kube::copy::LeftOut;
    use serde_json::json;

    use super::*;
    use crate::test_support::conn;

    fn send(form: &mut CopyForm, message: CopyMessage) -> Context<CopyForm> {
        let mut cx = Context::default();
        form.update(message, &mut cx);
        cx
    }

    fn form() -> CopyForm {
        let pod = json!({
            "spec": {"containers": [{"name": "web"}, {"name": "side"}]},
            "status": {"ephemeralContainerStatuses": [
                {"name": "debug-on", "state": {"running": {"startedAt": "x"}}},
            ]}
        });
        let mut form = CopyForm::new(conn(), "shop", "web-1");
        let downloads = Some(std::env::temp_dir().display().to_string());
        send(
            &mut form,
            CopyMessage::Loaded(Ok(Found::of(&pod, downloads))),
        );
        form
    }

    /// Presses "Copy" and returns the error or what was asked for.
    fn pressed(form: &mut CopyForm) -> Result<CopyRequest, String> {
        let cx = send(form, CopyMessage::Copy);
        match form.error.clone() {
            Some(error) => {
                assert!(cx.started().is_empty());
                Err(error)
            }
            None => {
                assert_eq!(cx.started(), [CHECK]);
                form.busy = false;
                form.request()
            }
        }
    }

    #[test]
    fn all_containers_that_run_can_be_chosen() {
        let form = form();
        assert_eq!(form.containers, ["web", "side", "debug-on"]);
        assert_eq!(form.container, "web");
        assert!(!form.paths().here.is_empty());
    }

    #[test]
    fn both_paths_have_to_be_whole() {
        let mut form = form();
        assert!(pressed(&mut form).unwrap_err().contains("in the container"));
        send(&mut form, CopyMessage::There("var/log".into()));
        assert!(pressed(&mut form).unwrap_err().contains("start with"));
        send(&mut form, CopyMessage::There("/var/a:b".into()));
        assert!(pressed(&mut form).unwrap_err().contains("not allow"));
        send(&mut form, CopyMessage::There("/var/log".into()));
        assert!(pressed(&mut form).is_ok());
        for (here, why) in [(" ", "Choose"), ("Downloads", "whole path")] {
            send(&mut form, CopyMessage::Here(here.into()));
            assert!(pressed(&mut form).unwrap_err().contains(why));
        }
    }

    #[test]
    fn each_way_keeps_its_paths() {
        let mut form = form();
        send(&mut form, CopyMessage::There("/var/log".into()));
        let here = form.paths().here.clone();
        send(&mut form, CopyMessage::ToPod(true));
        assert_eq!(
            (form.paths().there.as_str(), form.paths().here.as_str()),
            ("/tmp", "")
        );
        assert!(pressed(&mut form).unwrap_err().contains("file or folder"));
        send(&mut form, CopyMessage::Here(here.clone()));
        let request = pressed(&mut form).unwrap();
        let (source, folder) = (PathBuf::from(&here), "/tmp".to_string());
        assert_eq!(request.way, Way::ToPod { source, folder });
        send(&mut form, CopyMessage::ToPod(false));
        assert_eq!(form.paths().there, "/var/log");
        assert_eq!(form.paths().here, here);
    }

    /// A folder of its own for a test, which goes away with it.
    struct Folder(PathBuf);

    impl Folder {
        fn new(name: &str) -> Self {
            let name = format!("podscope-copy-form-{}-{name}", std::process::id());
            let folder = std::env::temp_dir().join(name);
            let _ = fs::remove_dir_all(&folder);
            fs::create_dir(&folder).unwrap();
            Self(folder)
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn from_pod(folder: &Path) -> CopyRequest {
        CopyRequest {
            cluster: "dev".into(),
            server: "https://dev.example:6443".into(),
            namespace: "shop".into(),
            pod: "web-1".into(),
            container: "web".into(),
            way: Way::FromPod {
                path: "/var/app".into(),
                folder: folder.to_path_buf(),
                replace: None,
            },
        }
    }

    #[test]
    fn something_that_exists_is_only_replaced_after_a_question() {
        let folder = Folder::new("exists");
        let request = from_pod(&folder.0);
        assert_eq!(check(&request), Ok(None));
        fs::write(folder.0.join("app"), "x").unwrap();
        assert_eq!(check(&request).unwrap().unwrap().agree, "Replace");
        fs::remove_file(folder.0.join("app")).unwrap();
        fs::create_dir(folder.0.join("app")).unwrap();
        let question = check(&request).unwrap().unwrap();
        assert!(question.text.contains("deleted with everything in it"));
        assert!(check(&from_pod(&folder.0.join("nothing"))).is_err());

        let mut form = form();
        let checked =
            || CopyMessage::Checked(Box::new(request.clone()), Ok(Some(question.clone())));
        assert!(send(&mut form, checked()).take_requests().is_empty());
        assert_eq!(form.question(), Some(&question));
        // Enter in a field does not answer it.
        assert!(send(&mut form, CopyMessage::Copy).started().is_empty());
        send(&mut form, CopyMessage::Back);
        assert!(form.question().is_none());
        assert!(send(&mut form, CopyMessage::Agree)
            .take_requests()
            .is_empty());
        send(&mut form, checked());
        let mut cx = send(&mut form, CopyMessage::Agree);
        assert_eq!(cx.take_requests(), [CopyFormRequest::Close]);
    }

    #[test]
    fn a_copy_to_a_pod_always_asks_and_names_it() {
        let folder = Folder::new("to-pod");
        let source = folder.0.join("notes.txt");
        let mut request = from_pod(&folder.0);
        request.way = Way::ToPod {
            source: source.clone(),
            folder: "/etc/app".into(),
        };
        assert!(check(&request).is_err(), "there is no such file");
        fs::write(&source, "x").unwrap();
        let question = check(&request).unwrap().unwrap();
        for part in [
            "notes.txt",
            "/etc/app",
            "container web",
            "shop/web-1",
            "dev",
            "overwritten",
        ] {
            assert!(question.text.contains(part), "{part}");
        }
    }

    #[test]
    fn nothing_new_to_ask_starts_at_once() {
        let mut form = form();
        let request = from_pod(Path::new("x"));
        let mut cx = send(&mut form, CopyMessage::Checked(Box::new(request), Ok(None)));
        assert_eq!(cx.take_requests(), [CopyFormRequest::Close]);
        let error = Err("There is no folder.".to_string());
        let request = from_pod(Path::new("x"));
        let mut cx = send(&mut form, CopyMessage::Checked(Box::new(request), error));
        assert!(cx.take_requests().is_empty() && form.error.is_some());
    }

    #[test]
    fn the_result_says_what_was_left_out() {
        let request = from_pod(Path::new("here"));
        let mut copied = Copied {
            files: 1,
            bytes: 3 * 1024 * 1024 / 2,
            left_out: LeftOut::default(),
            has_changed: false,
            is_unconfirmed: false,
        };
        let (ok, text) = describe(&request, &Ok(copied));
        assert!(ok);
        assert_eq!(
            text,
            "Copied /var/app of Pod shop/web-1 to here: 1 file, 1.5 MiB."
        );
        copied.left_out = LeftOut {
            links: 2,
            names: 1,
            ..LeftOut::default()
        };
        let (_, text) = describe(&request, &Ok(copied));
        assert!(text.ends_with("Left out: 2 links, 1 name that is not allowed."));
        copied.has_changed = true;
        assert!(describe(&request, &Ok(copied)).1.contains("deleted while"));
        copied.is_unconfirmed = true;
        let (ok, text) = describe(&request, &Ok(copied));
        assert!(!ok && text.contains("did not confirm"), "{text}");
        let (ok, text) = describe(&request, &Err(anyhow::anyhow!("The copy was stopped.")));
        assert!(!ok && text.starts_with("Not copied: "), "{text}");
    }

    #[test]
    fn a_copy_that_runs_shows_how_far_it_is() {
        let mut copy = CopyInfo {
            id: 3,
            request: from_pod(Path::new("here")),
            files: 12,
            bytes: 2048,
            is_stopping: false,
        };
        let row = ProcessRow::from(&copy);
        assert_eq!(row.summary, "12 files, 2.0 KiB · /var/app → here");
        assert_eq!(row.target, "dev · shop/web-1 (web)");
        copy.is_stopping = true;
        assert!(ProcessRow::from(&copy).summary.starts_with("Stopping…"));
        assert_eq!(amount(0, 0), "0 files, 0 B");
    }

    #[test]
    fn the_end_of_podscope_stops_a_copy_and_leaves_nothing() {
        let folder = Folder::new("end");
        let mut notices = notice::subscribe();
        let request = from_pod(&folder.0);
        // The cluster of this connection never answers.
        copy_to_the_end(conn().client, request.clone());
        let is_own = |copy: &CopyInfo| copy.request == request;
        let is_begun = || fs::read_dir(&folder.0).unwrap().count() > 0;
        let start = Instant::now();
        while !is_begun() && start.elapsed() < CLEANS_UP {
            std::thread::yield_now();
        }
        assert!(is_begun() && copy::list().iter().any(is_own));
        assert!(is_copying_here());
        // Two would replace what the other one brings.
        let error = check(&request).unwrap_err();
        assert!(error.contains("still running"), "{error}");

        end_copies_from_pods();
        assert!(!copy::list().iter().any(is_own));
        assert!(!is_begun());
        // The form has nothing to do with the result. Other tests can show
        // notices too.
        let own = loop {
            let notice = futures::executor::block_on(futures::StreamExt::next(&mut notices));
            let notice = notice.unwrap();
            if notice.text.contains("/var/app") {
                break notice;
            }
        };
        assert!(!own.ok && own.text.contains("stopped"), "{}", own.text);
    }
}
