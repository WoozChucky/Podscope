//! Uses the page with the Helm releases in a window without a screen. The helm
//! CLI of these tests never answers a question and refuses every change.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui_kit::component::Root;
use gpui_kit::test::{TestQueryExt, TestWindowExt};
use gpui_kit::{App, Entity, Render, Role, TestAppContext, WindowHandle};
use podscope_core::helm_forms::{ChartMessage as C, ReposMessage, RollbackMessage};
use podscope_core::helm_releases::{DetailsMessage, HelmDialog, HelmMessage as M, HelmReleases};
use podscope_core::helm_view::{HelmTab, HELM_MISSING, UPDATE_INDEXES};
use podscope_core::main_window::WindowMessage;
use podscope_core::object_menu::Jump;
use podscope_core::page::Page;
use podscope_core::test_support::{conn, release};
use podscope_integrations::helm::{Release, ReleaseResource, ResourceHealth};
use podscope_integrations::helm_cli::{self, Repo};

use crate::helm_forms::{ChartDialog, RollbackDialog, UninstallDialog};
use crate::helm_releases::{self, HelmPage};
use crate::page_tests::{act, choose, click, is_there, show};
use crate::tests::{init, open_all, titles};

type Jumps = Rc<RefCell<Vec<Jump>>>;

/// The page with two releases.
struct Shown {
    window: WindowHandle<Root>,
    page: Entity<HelmPage>,
    releases: helm_releases::Releases,
    jumps: Jumps,
}

/// One with a resource, so that its state has to be asked for.
fn web(revision: i64) -> Release {
    Release {
        revision,
        manifest: "apiVersion: apps/v1\nkind: Deployment\nmetadata:\n  name: web\n".into(),
        ..release("shop", "web")
    }
}

fn open(cx: &mut TestAppContext) -> Shown {
    init(cx);
    let jumps = Jumps::default();
    let asked = jumps.clone();
    let jump = move |to, _: &mut App| asked.borrow_mut().push(to);
    let releases = cx.update(|cx| helm_releases::open(conn(), Vec::new(), jump, cx));
    let (shown, mut page) = (releases.clone(), None);
    let window = show(cx, |window, cx| {
        page = Some(cx.entity());
        HelmPage::new(shown, window, cx)
    });
    let shown = Shown {
        window,
        page: page.unwrap(),
        releases,
        jumps,
    };
    let mut flux = release("shop", "flux");
    flux.storage_namespace = "flux-system".into();
    shown.send(cx, M::Listed(Ok(vec![web(1), flux])));
    shown
}

impl Shown {
    fn send(&self, cx: &mut TestAppContext, message: M) {
        cx.update(|cx| {
            self.releases.update(cx, |page, cx| page.send(message, cx));
        });
        cx.run_until_parked();
    }

    fn read<R>(&self, cx: &mut TestAppContext, read: impl FnOnce(&HelmReleases) -> R) -> R {
        cx.update(|cx| read(self.releases.read(cx).model()))
    }

    fn tell_details(&self, cx: &mut TestAppContext, message: DetailsMessage) {
        cx.update(|cx| {
            let details = self.page.read(cx).open_details().unwrap();
            let details = details.read(cx).details();
            details.update(cx, |details, cx| details.send(message, cx));
        });
        cx.run_until_parked();
    }

    /// The dialog that is open.
    fn dialog<V: Render>(&self, cx: &mut TestAppContext) -> Entity<V> {
        cx.update(|cx| self.page.read(cx).open_dialog())
            .and_then(|dialog| dialog.downcast().ok())
            .unwrap()
    }

    /// Tells the form for a chart what helm says about repositories and charts.
    fn tell_form(&self, cx: &mut TestAppContext, messages: Vec<C>) {
        let dialog: Entity<ChartDialog> = self.dialog(cx);
        cx.update(|cx| {
            let form = dialog.read(cx).form();
            for message in messages {
                form.update(cx, |form, cx| form.send(message, cx));
            }
        });
        cx.run_until_parked();
    }
}

fn repos(names: &[&str]) -> Vec<Repo> {
    let repo = |name: &&str| Repo {
        name: name.to_string(),
        url: format!("https://{name}.example.com"),
    };
    names.iter().map(repo).collect()
}

fn known_charts() -> Vec<C> {
    let charts = helm_cli::parse_charts(
        r#"[{"name":"a/other","version":"9.0.0"},
            {"name":"b/web","version":"2.0.0"},
            {"name":"b/web","version":"1.0.0"}]"#,
    );
    vec![C::Repos(repos(&["a", "b"])), C::Charts(charts.unwrap())]
}

/// Chooses an entry of a list by searching for it.
fn pick(window: WindowHandle<Root>, cx: &mut TestAppContext, list: &str, entry: &str) {
    click(window, cx, list);
    act(window, cx, |window, cx| window.input(entry, cx));
    // The list filters in a task of its own.
    act(window, cx, |_, _| {});
    act(window, cx, |window, cx| window.press("enter", cx));
}

fn labels(window: WindowHandle<Root>, cx: &mut TestAppContext, role: Role) -> Vec<String> {
    act(window, cx, |window, _| {
        let found = window.find_all_by_role(role).into_iter();
        found.filter_map(|one| Some(one.label()?.into())).collect()
    })
}

/// Waits for work that the core does in a thread of its own.
fn wait_for(cx: &mut TestAppContext, mut done: impl FnMut(&mut App) -> bool) {
    let start = Instant::now();
    loop {
        cx.run_until_parked();
        if cx.update(&mut done) {
            return;
        }
        assert!(start.elapsed() < Duration::from_secs(5));
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[gpui_kit::test]
fn the_navigator_leads_to_the_page(cx: &mut TestAppContext) {
    let (window, main) = open_all(cx);
    cx.update(|cx| {
        main.update(cx, |main, cx| {
            main.send(WindowMessage::ShowPage(Page::HelmReleases), cx);
        });
    });
    assert!(!is_there(window, cx, "use-web"));
    assert!(is_there(window, cx, "create"));
    assert!(is_there(window, cx, "loading-Loading Helm releases…"));
    assert_eq!(cx.update(|cx| titles(&main, cx)), ["Pods", "Helm Releases"]);
}

#[gpui_kit::test]
fn the_chosen_namespaces_narrow_the_list(cx: &mut TestAppContext) {
    let shown = open(cx);
    let window = shown.window;
    assert!(is_there(window, cx, "shop/web"));
    assert!(is_there(window, cx, "flux-system/flux"));
    assert!(!is_there(window, cx, "helm-missing"), "{HELM_MISSING}");
    shown.send(cx, M::Namespaces(vec!["other".into()]));
    assert!(!is_there(window, cx, "shop/web"));
    assert!(is_there(window, cx, "empty"));
    shown.send(cx, M::Listed(Err(std::io::Error::other("no route").into())));
    assert!(is_there(window, cx, "problem"));
    assert!(!is_there(window, cx, "empty"));
}

#[gpui_kit::test]
fn a_row_opens_the_details_with_their_tabs(cx: &mut TestAppContext) {
    let shown = open(cx);
    let window = shown.window;
    click(window, cx, "shop/web");
    assert_eq!(
        labels(window, cx, Role::Tab),
        ["Summary", "Values", "History"]
    );
    let notes = DetailsMessage::Notes("NOTES:\nHello".into());
    shown.tell_details(cx, notes);
    click(window, cx, "Notes");
    assert_eq!(shown.read(cx, |page| page.tab), HelmTab::Notes);

    click(window, cx, "History");
    assert!(is_there(window, cx, "loading-Loading the history…"));
    let history = helm_cli::parse_history(
        r#"[{"revision":1,"updated":"","status":"superseded","chart":"web-1"},
            {"revision":2,"updated":"","status":"deployed","chart":"web-2"}]"#,
    );
    shown.tell_details(cx, DetailsMessage::History(history));
    assert!(!is_there(window, cx, "loading-Loading the history…"));

    // The tab stays when the release gets another revision.
    shown.send(cx, M::Listed(Ok(vec![web(2)])));
    assert!(is_there(window, cx, "loading-Loading the history…"));
    click(window, cx, "close");
    assert!(shown.read(cx, |page| page.selected.is_none()));
    assert!(!is_there(window, cx, "details"));
}

#[gpui_kit::test]
fn the_values_are_shown_when_asked_for(cx: &mut TestAppContext) {
    let shown = open(cx);
    let window = shown.window;
    click(window, cx, "shop/web");
    click(window, cx, "Values");
    assert!(is_there(window, cx, "loading-Loading the values…"));
    let values = DetailsMessage::Values(Ok("password: secret\n".into()));
    shown.tell_details(cx, values);
    assert_eq!(labels(window, cx, Role::MultilineTextInput), [""; 0]);
    click(window, cx, "show-values");
    assert_eq!(labels(window, cx, Role::MultilineTextInput), ["YAML"]);
    // They hide again when another tab was open.
    click(window, cx, "Summary");
    click(window, cx, "Values");
    assert!(is_there(window, cx, "show-values"));
}

#[gpui_kit::test]
fn a_resource_of_a_release_leads_to_its_details(cx: &mut TestAppContext) {
    let shown = open(cx);
    let window = shown.window;
    let resource = |name: &str, health| ReleaseResource {
        api_version: "apps/v1".into(),
        kind: "Deployment".into(),
        namespace: "shop".into(),
        name: name.into(),
        health,
    };
    click(window, cx, "shop/web");
    let resources = vec![
        resource("gone", ResourceHealth::Missing),
        resource("web", ResourceHealth::Healthy),
    ];
    shown.tell_details(cx, DetailsMessage::Resources(Ok(resources)));
    // There is nothing to open of one that is missing.
    assert_eq!(labels(window, cx, Role::Link), ["Open Deployment web"]);
    act(window, cx, |window, cx| {
        window.click("open", cx);
    });
    let jumps = shown.jumps.borrow();
    assert_eq!(jumps.len(), 1);
    assert_eq!(jumps[0].page, Page::Deployments);
}

#[gpui_kit::test]
fn the_menu_and_the_tools_open_the_dialogs(cx: &mut TestAppContext) {
    let shown = open(cx);
    let window = shown.window;
    let dialog = |cx: &mut TestAppContext| shown.read(cx, |page| page.dialog.clone());
    for (label, wanted) in [
        ("Upgrade…", HelmDialog::Upgrade(web(1))),
        ("Rollback…", HelmDialog::RollBack(web(1))),
        ("Uninstall…", HelmDialog::Uninstall(web(1))),
    ] {
        choose(window, cx, "shop/web", label);
        assert_eq!(dialog(cx), Some(wanted));
        click(window, cx, "cancel");
        assert_eq!(dialog(cx), None);
    }
    choose(window, cx, "shop/web", "Open Details");
    for (tool, wanted) in [
        ("tool-Upgrade", HelmDialog::Upgrade(web(1))),
        ("tool-Roll back", HelmDialog::RollBack(web(1))),
        ("tool-Uninstall", HelmDialog::Uninstall(web(1))),
    ] {
        click(window, cx, tool);
        assert_eq!(dialog(cx), Some(wanted));
        act(window, cx, |window, cx| window.press("escape", cx));
        assert_eq!(dialog(cx), None);
    }
    assert!(is_there(window, cx, "tool-Copy"));
}

#[gpui_kit::test]
fn a_release_of_flux_cannot_be_changed(cx: &mut TestAppContext) {
    let shown = open(cx);
    let window = shown.window;
    click(window, cx, "flux-system/flux");
    assert!(is_there(window, cx, "cannot-change"));
    assert!(is_there(window, cx, "tool-Copy"));
    assert!(!is_there(window, cx, "tool-Upgrade"));
    assert!(!is_there(window, cx, "tool-Uninstall"));
}

#[gpui_kit::test]
fn a_chart_is_chosen_and_installed(cx: &mut TestAppContext) {
    let shown = open(cx);
    let window = shown.window;
    click(window, cx, "create");
    assert!(is_there(window, cx, "add-first-repository"));
    shown.tell_form(cx, known_charts());
    assert!(!is_there(window, cx, "add-first-repository"));

    pick(window, cx, "repository", "b");
    pick(window, cx, "version", "1.0");
    click(window, cx, "release");
    act(window, cx, |window, cx| window.input("my-web", cx));
    click(window, cx, "wait");
    let dialog: Entity<ChartDialog> = shown.dialog(cx);
    let form = cx.update(|cx| dialog.read(cx).form());
    cx.update(|cx| {
        let request = &form.read(cx).model().request;
        assert_eq!((&*request.repo, &*request.chart), ("b", "web"));
        assert_eq!((&*request.version, &*request.release), ("1.0.0", "my-web"));
        assert_eq!(&*request.namespace, "default");
        assert!(request.wait && !request.rollback_on_failure);
    });

    // The values of the chart come into the editor, where they can be changed.
    click(window, cx, "load-values");
    let values = C::ChartValues(Ok("replicas: 1\n".into()));
    shown.tell_form(cx, vec![values]);
    act(window, cx, |window, cx| {
        let path = window.find_by_label("Values").path().to_vec();
        // The part with the text has the same name in every field.
        let [.., field, _, text] = &path[..] else {
            panic!("{path:?}");
        };
        window.within(field.clone()).click(text.clone(), cx);
    });
    act(window, cx, |window, cx| window.press("ctrl-home", cx));
    act(window, cx, |window, cx| window.input("a: b ", cx));
    cx.update(|cx| {
        let values = &form.read(cx).model().request.values;
        assert_eq!(values, "a: b replicas: 1\n");
    });

    shown.tell_form(cx, vec![C::Previewed(Ok("kind: Service".into()))]);
    let editors = labels(window, cx, Role::MultilineTextInput);
    assert_eq!(editors, ["Values", "Preview (dry run)"]);
    click(window, cx, "preview");
    assert!(cx.update(|cx| form.read(cx).model().preview.is_none()));

    // Helm refuses, which the dialog stays open for.
    act(window, cx, |window, cx| {
        window.click("apply", cx);
        assert!(form.read(cx).model().applying);
        window.render_frame(cx);
        window.press("escape", cx);
    });
    wait_for(cx, |cx| form.read(cx).model().error.is_some());
    assert!(shown.read(cx, |page| page.dialog.is_some()));
    assert!(is_there(window, cx, "dialog-error-scroll"));

    shown.tell_form(cx, vec![C::Applied(Ok(String::new()))]);
    assert!(!is_there(window, cx, "release"));
}

#[gpui_kit::test]
fn an_upgrade_waits_for_the_values_of_the_release(cx: &mut TestAppContext) {
    let shown = open(cx);
    let window = shown.window;
    choose(window, cx, "shop/web", "Upgrade…");
    shown.tell_form(cx, known_charts());
    assert!(!is_there(window, cx, "release"));
    assert!(!is_there(window, cx, "manage-repositories"));
    let dialog: Entity<ChartDialog> = shown.dialog(cx);
    let form = cx.update(|cx| dialog.read(cx).form());
    click(window, cx, "apply");
    assert!(cx.update(|cx| !form.read(cx).model().busy));

    let values = C::CurrentValues(Ok("replicas: 2\n".into()));
    shown.tell_form(cx, vec![values]);
    act(window, cx, |window, cx| {
        window.click("apply", cx);
        let form = form.read(cx).model();
        assert!(form.applying);
        assert_eq!(form.request.values, "replicas: 2\n");
        assert_eq!(form.request.version, "1.0.0");
    });
    // Without its dialog the outcome would be a notice in the windows of the
    // other tests.
    wait_for(cx, |cx| form.read(cx).model().error.is_some());
}

#[gpui_kit::test]
fn repositories_are_managed_above_the_install_form(cx: &mut TestAppContext) {
    let shown = open(cx);
    let window = shown.window;
    click(window, cx, "create");
    click(window, cx, "manage-repositories");
    let dialog: Entity<ChartDialog> = shown.dialog(cx);
    let repositories = cx.update(|cx| dialog.read(cx).repositories(cx).unwrap());
    cx.update(|cx| {
        repositories.update(cx, |dialog, cx| {
            dialog.send(ReposMessage::Listed(repos(&["a", "b"])), cx);
        });
    });
    click(window, cx, "new-name");
    act(window, cx, |window, cx| window.input("c", cx));
    click(window, cx, "add-repository");
    // It lacks the URL.
    assert!(is_there(window, cx, "dialog-error-scroll"));
    click(window, cx, "new-url");
    act(window, cx, |window, cx| {
        window.input("https://c.example.com", cx)
    });
    act(window, cx, |window, cx| {
        window.click("add-repository", cx);
        assert!(repositories.read(cx).model().busy, "{UPDATE_INDEXES}");
    });
    wait_for(cx, |cx| repositories.read(cx).model().error.is_some());
    act(window, cx, |window, cx| {
        window.within("repository-b").click("remove", cx);
        assert!(repositories.read(cx).model().busy);
    });

    // Escape only closes the dialog on top.
    act(window, cx, |window, cx| window.press("escape", cx));
    assert!(!is_there(window, cx, "new-name"));
    assert!(is_there(window, cx, "release"));
    act(window, cx, |window, cx| window.press("escape", cx));
    assert!(!is_there(window, cx, "release"));
}

#[gpui_kit::test]
fn a_rollback_goes_to_the_chosen_revision(cx: &mut TestAppContext) {
    let shown = open(cx);
    let window = shown.window;
    choose(window, cx, "shop/web", "Rollback…");
    assert!(!is_there(window, cx, "revision"));
    let dialog: Entity<RollbackDialog> = shown.dialog(cx);
    let form = cx.update(|cx| dialog.read(cx).form());
    let history = helm_cli::parse_history(
        r#"[{"revision":1,"updated":"","status":"superseded","chart":"web-1"},
            {"revision":2,"updated":"","status":"superseded","chart":"web-2"},
            {"revision":3,"updated":"","status":"deployed","chart":"web-3"}]"#,
    );
    cx.update(|cx| {
        form.update(cx, |form, cx| {
            form.send(RollbackMessage::History(history), cx);
        });
    });
    cx.run_until_parked();
    assert_eq!(cx.update(|cx| form.read(cx).model().revision.clone()), "2");
    pick(window, cx, "revision", "#1");
    assert_eq!(cx.update(|cx| form.read(cx).model().revision.clone()), "1");
    act(window, cx, |window, cx| {
        window.click("apply", cx);
        assert!(form.read(cx).model().busy);
    });
    wait_for(cx, |cx| form.read(cx).model().error.is_some());
}

#[gpui_kit::test]
fn an_uninstall_asks_first_and_says_why_it_failed(cx: &mut TestAppContext) {
    let shown = open(cx);
    let window = shown.window;
    choose(window, cx, "shop/web", "Uninstall…");
    let dialog: Entity<UninstallDialog> = shown.dialog(cx);
    let form = cx.update(|cx| dialog.read(cx).form());
    assert!(cx.update(|cx| !form.read(cx).model().busy));
    act(window, cx, |window, cx| {
        window.click("apply", cx);
        assert!(form.read(cx).model().busy);
    });
    wait_for(cx, |cx| form.read(cx).model().error.is_some());
    assert!(is_there(window, cx, "dialog-error-scroll"));
}
