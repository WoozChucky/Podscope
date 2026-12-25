//! Uses the tables, the dashboards and the port forwards in a window without a
//! screen.

use std::cell::RefCell;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui_kit::component::Root;
use gpui_kit::test::{TestQueryExt, TestWindowExt};
use gpui_kit::{
    point, px, size, App, AppContext, Context, Entity, IntoElement, Render, Role, TestAppContext,
    Window, WindowHandle,
};
use podscope_core::eso_view::EsoMessage;
use podscope_core::flux_view::{FluxDashboard, FluxMessage};
use podscope_core::grid::GridMessage;
use podscope_core::integration_table::{IntegrationMessage, IntegrationTable, Listed, Source};
use podscope_core::k8s::ClusterConn;
use podscope_core::node_view::{NodePods, NodePodsMessage};
use podscope_core::object_menu::{Jump, Place};
use podscope_core::object_panel::{PanelMessage, PanelRequest};
use podscope_core::page::Page;
use podscope_core::port_forward_view::ForwardsMessage;
use podscope_core::resource_table::{ResourceTable, TableMessage};
use podscope_core::rows::{CellView, RowView};
use podscope_core::test_support::{conn, conn_to, row};
use podscope_core::watch::RowDelta;
use podscope_integrations::eso::dashboard::{Attention, Dashboard, Snapshot};
use podscope_integrations::eso::EsoView;
use podscope_integrations::flux::{FluxSnapshot, FluxView, KindCounts};
use podscope_kube::actions::Action;
use podscope_kube::discovery::NavEntry;
use podscope_kube::portforward;
use serde_json::json;

use crate::dashboards::{self, DashboardPage, Model};
use crate::integration_list::IntegrationList;
use crate::node_details;
use crate::object_menu::{Owner, Table};
use crate::part::Part;
use crate::port_forwards::{self, Forwards, ForwardsPage};
use crate::resource_list::ResourceList;
use crate::tests::{init, open_all, open_window, titles};

type Requests = Rc<RefCell<Vec<PanelRequest>>>;
type Integration = Entity<Part<IntegrationTable>>;

pub fn show<V: Render>(
    cx: &mut TestAppContext,
    make: impl FnOnce(&mut Window, &mut Context<V>) -> V,
) -> WindowHandle<Root> {
    open_window(cx, size(px(1200.0), px(800.0)), |window, cx| {
        let view = cx.new(|cx| make(window, cx));
        Root::new(view, window, cx)
    })
}

/// Does something in a frame that is up to date, and what follows from it.
pub fn act<R>(
    window: WindowHandle<Root>,
    cx: &mut TestAppContext,
    does: impl FnOnce(&mut Window, &mut App) -> R,
) -> R {
    let result = cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        does(window, cx)
    });
    cx.run_until_parked();
    result.unwrap()
}

pub fn click(window: WindowHandle<Root>, cx: &mut TestAppContext, id: &str) {
    act(window, cx, |window, cx| window.click(id.to_string(), cx));
}

pub fn is_there(window: WindowHandle<Root>, cx: &mut TestAppContext, id: &str) -> bool {
    act(window, cx, |window, _| {
        window.try_find(id.to_string()).is_some()
    })
}

/// Chooses a command in the menu of a row.
pub fn choose(window: WindowHandle<Root>, cx: &mut TestAppContext, row: &str, label: &str) {
    act(window, cx, |window, cx| {
        window.right_click(row.to_string(), cx)
    });
    act(window, cx, |window, cx| {
        let item = window.within("popup-menu").find_by_label(label);
        let id = item.path().last().unwrap().clone();
        window.within("popup-menu").click(id, cx);
    });
}

/// Goes to the first row with the tab key, from a tick box before the rows.
fn tab_to_rows(window: WindowHandle<Root>, cx: &mut TestAppContext, from: &str) {
    click(window, cx, from);
    for _ in 0..30 {
        act(window, cx, |window, cx| window.press("tab", cx));
        act(window, cx, |window, cx| window.press("home", cx));
        if focused_row(window, cx).is_some() {
            return;
        }
    }
    panic!("no row got the focus");
}

fn focused_row(window: WindowHandle<Root>, cx: &mut TestAppContext) -> Option<String> {
    act(window, cx, |window, _| {
        let rows = window.find_all_by_role(Role::Row).into_iter();
        let mut focused = rows.filter(|row| row.try_focused() == Ok(Some(true)) && row.visible());
        focused.next()?.label().map(String::from)
    })
}

fn go(window: WindowHandle<Root>, cx: &mut TestAppContext, key: &str) -> String {
    act(window, cx, |window, cx| window.press(key, cx));
    focused_row(window, cx).unwrap()
}

/// The table of a page with rows, and what it asks the window for.
fn table(
    cx: &mut TestAppContext,
    page: Page,
    rows: Vec<RowView>,
) -> (WindowHandle<Root>, Table, Requests) {
    init(cx);
    let conn = conn();
    // No page is made for this kind.
    conn.discovery.replace(&[NavEntry {
        id: "v1/Namespace".into(),
        kind: "Namespace".into(),
        group: String::new(),
        version: "v1".into(),
        plural: "namespaces".into(),
        namespaced: false,
        columns: Vec::new(),
        crd: false,
    }]);
    let asked = Requests::default();
    let requests = asked.clone();
    let table = cx.new(|cx| {
        let model = ResourceTable::new(conn.clone(), page, Vec::new(), Place::native(true));
        let ask = move |_: &mut _, request, _: &mut Context<_>| requests.borrow_mut().push(request);
        let mut table = Part::new(model, ask, cx);
        table.send(TableMessage::Rows(RowDelta::Replace(rows)), cx);
        table
    });
    let shown = table.clone();
    let window = show(cx, |window, cx| ResourceList::new(conn, shown, window, cx));
    (window, table, asked)
}

fn many(count: usize) -> Vec<RowView> {
    let rows = (0..count).map(|n| row("shop", &format!("web-{n:03}")));
    rows.collect()
}

/// For the columns in the windows here, without the checks and the scrollbar.
const ROOM: f32 = 1200.0 - 4.0 - 34.0 - 16.0;

fn headers(table: &Table, cx: &mut TestAppContext) -> Vec<(String, f32)> {
    cx.update(|cx| {
        let shown = table.read(cx).model().grid().layout(ROOM).into_iter();
        shown.map(|shown| (shown.name, shown.width)).collect()
    })
}

#[gpui_kit::test]
fn the_keys_walk_through_all_rows(cx: &mut TestAppContext) {
    let (window, table, _) = table(cx, Page::Pods, many(500));
    tab_to_rows(window, cx, "check-all");
    assert_eq!(focused_row(window, cx).as_deref(), Some("web-000"));
    assert_eq!(go(window, cx, "down"), "web-001");
    assert_eq!(go(window, cx, "up"), "web-000");
    assert_eq!(go(window, cx, "up"), "web-000");
    // Rows that were not drawn before.
    assert_eq!(go(window, cx, "end"), "web-499");
    assert_eq!(go(window, cx, "down"), "web-499");
    assert!(go(window, cx, "pageup").as_str() < "web-495");
    assert_eq!(go(window, cx, "home"), "web-000");
    assert!(go(window, cx, "pagedown").as_str() > "web-005");

    let last = go(window, cx, "end");
    act(window, cx, |window, cx| window.press("enter", cx));
    cx.update(|cx| {
        let selected = table.read(cx).model().panel.selected.clone();
        assert_eq!(selected.unwrap().name, last);
    });
    act(window, cx, |window, cx| window.press("escape", cx));
    let is_open = |cx: &mut App| table.read(cx).model().panel.selected.is_some();
    assert!(!cx.update(|cx| is_open(cx)));
    assert_eq!(focused_row(window, cx), Some(last));
}

#[gpui_kit::test]
fn the_long_menu_of_a_pod_shows_its_last_command(cx: &mut TestAppContext) {
    let mut pod = row("shop", "web-000");
    pod.object["metadata"]["ownerReferences"] = json!([
        { "apiVersion": "apps/v1", "kind": "ReplicaSet", "name": "web", "uid": "1", "controller": true }
    ]);
    pod.object["spec"] = json!({
        "nodeName": "node-1",
        "containers": [{ "name": "web", "image": "web" }],
    });
    let (window, ..) = table(cx, Page::Pods, vec![pod]);
    tab_to_rows(window, cx, "check-all");
    act(window, cx, |window, cx| window.press("shift-f10", cx));
    act(window, cx, |window, _| {
        let menu = window.find("popup-menu").bounds();
        let last = window.within("popup-menu").find_by_label("Ask AI").bounds();
        assert!(last.bottom() <= menu.bottom(), "{last:?} in {menu:?}");
    });
}

#[gpui_kit::test]
fn a_dialog_from_the_menu_gives_the_focus_back_to_the_row(cx: &mut TestAppContext) {
    let (window, ..) = table(cx, Page::Pods, many(3));
    tab_to_rows(window, cx, "check-all");
    assert_eq!(go(window, cx, "end"), "web-002");
    act(window, cx, |window, cx| window.press("menu", cx));
    act(window, cx, |window, cx| {
        let item = window.within("popup-menu").find_by_label("Delete…");
        let id = item.path().last().unwrap().clone();
        window.within("popup-menu").click(id, cx);
    });
    act(window, cx, |window, _| {
        assert_eq!(window.find_all_by_role(Role::Dialog).len(), 1);
    });
    act(window, cx, |window, cx| window.press("escape", cx));
    assert_eq!(focused_row(window, cx).as_deref(), Some("web-002"));
}

#[gpui_kit::test]
fn a_menu_stays_open_when_its_row_moves(cx: &mut TestAppContext) {
    let (window, table, _) = table(cx, Page::Pods, many(5));
    tab_to_rows(window, cx, "check-all");
    assert_eq!(go(window, cx, "end"), "web-004");
    act(window, cx, |window, cx| window.press("shift-f10", cx));
    act(window, cx, |window, _| {
        let (row, menu) = (window.find("shop/web-004"), window.find("popup-menu"));
        assert_eq!(menu.bounds().origin, row.bounds().bottom_left());
    });
    cx.update(|cx| {
        table.update(cx, |table, cx| {
            let mut rows = many(5);
            rows.insert(0, row("shop", "first"));
            table.send(TableMessage::Rows(RowDelta::Replace(rows)), cx);
            table.send(TableMessage::RowsFailed("no route".into()), cx);
        });
    });
    assert!(is_there(window, cx, "popup-menu"));

    act(window, cx, |window, cx| window.press("escape", cx));
    assert!(!is_there(window, cx, "popup-menu"));
    assert_eq!(focused_row(window, cx).as_deref(), Some("web-004"));
    act(window, cx, |window, cx| window.press("menu", cx));
    assert!(is_there(window, cx, "popup-menu"));
}

#[gpui_kit::test]
fn columns_are_moved_and_hidden(cx: &mut TestAppContext) {
    let (window, table, _) = table(cx, Page::Services, many(3));
    let names = |cx: &mut TestAppContext| -> Vec<String> {
        let headers = headers(&table, cx).into_iter();
        headers.map(|(name, _)| name).collect()
    };
    cx.update(|cx| {
        table.update(cx, |table, cx| {
            table.send(TableMessage::Grid(GridMessage::ResetColumns), cx)
        });
    });
    let before = names(cx);
    let (first, second) = (before[2].clone(), before[3].clone());
    click(window, cx, "choose-columns");
    act(window, cx, |window, cx| {
        let choice = format!("column-{first}");
        window.within(choice).click("down", cx);
    });
    assert_eq!(names(cx)[2..4], [second.clone(), first.clone()]);
    act(window, cx, |window, cx| {
        let choice = format!("column-{first}");
        window.within(choice).click("shown", cx);
    });
    assert!(!names(cx).contains(&first));
    assert!(!is_there(window, cx, &format!("header-{first}")));
    click(window, cx, "reset-columns");
    assert_eq!(names(cx), before);
}

#[gpui_kit::test]
fn arrow_keys_resize_a_column(cx: &mut TestAppContext) {
    let (window, table, _) = table(cx, Page::ConfigMaps, many(3));
    cx.update(|cx| {
        table.update(cx, |table, cx| {
            table.send(TableMessage::Grid(GridMessage::ResetWidths), cx)
        });
    });
    let width = |cx: &mut TestAppContext| headers(&table, cx)[1].1;
    let before = width(cx);
    // The first click sorts, and the handle is what comes next.
    click(window, cx, "header-Name");
    act(window, cx, |window, cx| window.press("tab", cx));
    act(window, cx, |window, cx| window.press("right", cx));
    assert_eq!(width(cx), before + 16.0);
    act(window, cx, |window, cx| window.press("left", cx));
    assert_eq!(width(cx), before);
}

#[gpui_kit::test]
fn checked_rows_are_deleted_after_a_question(cx: &mut TestAppContext) {
    let (window, table, _) = table(cx, Page::Pods, many(5));
    for name in ["shop/web-001", "shop/web-003"] {
        act(window, cx, |window, cx| {
            window.within(name.to_string()).click("check", cx)
        });
    }
    click(window, cx, "delete-checked");
    assert!(cx.update(|cx| table.read(cx).model().asking_to_delete));
    click(window, cx, "cancel");
    assert!(cx.update(|cx| !table.read(cx).model().asking_to_delete));
    assert!(cx.update(|cx| !table.read(cx).model().deleting));

    click(window, cx, "delete-checked");
    act(window, cx, |window, cx| {
        window.click("delete", cx);
        let model = table.read(cx).model();
        assert!(model.deleting && !model.asking_to_delete);
    });
}

#[gpui_kit::test]
fn restart_and_evict_ask_first(cx: &mut TestAppContext) {
    let mut rows = many(5);
    // Without a controller nothing would make the pod again.
    let owner = json!([{"kind": "ReplicaSet", "name": "web", "controller": true}]);
    rows[2].object["metadata"]["ownerReferences"] = owner;
    let (window, table, _) = table(cx, Page::Pods, rows);
    for (label, wanted) in [("Restart…", Action::Restart), ("Evict…", Action::Evict)] {
        choose(window, cx, "shop/web-002", label);
        let asked = cx.update(|cx| table.read(cx).model().panel.confirming.clone());
        let (row, action) = asked.unwrap();
        assert_eq!(row.name, "web-002");
        assert!(action == wanted);
        click(window, cx, "confirm");
        assert!(cx.update(|cx| table.read(cx).model().panel.confirming.is_none()));
    }
}

#[gpui_kit::test]
fn a_menu_narrows_the_window_to_a_namespace(cx: &mut TestAppContext) {
    let (window, _, asked) = table(
        cx,
        Page::Generic("v1/Namespace".into()),
        vec![row("", "shop")],
    );
    choose(window, cx, "/shop", "Show Only This Namespace");
    let asked = asked.borrow();
    assert!(matches!(&asked[..], [PanelRequest::PickNamespaces(names)] if names == &["shop"]));
}

/// The table of a page of Flux or External Secrets.
fn integration(
    cx: &mut TestAppContext,
    source: Source,
    listed: Listed,
) -> (WindowHandle<Root>, Integration) {
    init(cx);
    let table = cx.new(|cx| {
        let model = IntegrationTable::new(conn(), source, Vec::new(), Place::native(true));
        let mut table = Part::new(model, |_, _, _| {}, cx);
        table.send(IntegrationMessage::Listed(listed), cx);
        table
    });
    let shown = table.clone();
    let window = show(cx, |window, cx| {
        IntegrationList::new(conn(), shown, window, cx)
    });
    (window, table)
}

fn of_kind(kind: &str, name: &str) -> RowView {
    let mut row = row("shop", name);
    row.object["kind"] = json!(kind);
    row
}

fn listed(rows: Vec<RowView>) -> Listed {
    Listed {
        rows: Some(rows),
        ..Listed::default()
    }
}

fn key(row: &RowView) -> String {
    IntegrationTable::key(row)
}

#[gpui_kit::test]
fn flux_objects_open_and_are_suspended_from_the_menu(cx: &mut TestAppContext) {
    let rows = ["app", "infra"].map(|name| of_kind("Kustomization", name));
    let infra = key(&rows[1]);
    let source = Source::Flux(FluxView::Kustomizations);
    let (window, table) = integration(cx, source, listed(rows.into()));

    choose(window, cx, &infra, "Suspend…");
    let asked = cx.update(|cx| table.read(cx).model().panel.confirming.clone());
    let (row, action) = asked.unwrap();
    assert_eq!(row.name, "infra");
    assert!(action == Action::Suspend(true));
    click(window, cx, "cancel");

    click(window, cx, &infra);
    let selected = cx.update(|cx| table.read(cx).model().panel.selected.clone());
    assert_eq!(selected.unwrap().name, "infra");
    assert!(is_there(window, cx, "Summary"));
    click(window, cx, "close");
    assert!(cx.update(|cx| table.read(cx).model().panel.selected.is_none()));
}

#[gpui_kit::test]
fn external_secrets_are_filtered_and_walked_through(cx: &mut TestAppContext) {
    let rows = ["db", "mail", "mailbox"].map(|name| of_kind("ExternalSecret", name));
    let (db, mail) = (key(&rows[0]), key(&rows[1]));
    let source = Source::ExternalSecrets(EsoView::ExternalSecrets);
    let (window, table) = integration(cx, source, listed(rows.into()));
    act(window, cx, |window, cx| {
        window.click("filter", cx);
        window.input("mail", cx);
    });
    let count = cx.update(|cx| table.read(cx).model().count_text());
    assert_eq!(count, "2 of 3");
    assert!(is_there(window, cx, &mail) && !is_there(window, cx, &db));

    tab_to_rows(window, cx, "filter");
    assert_eq!(go(window, cx, "end"), "mailbox");
    act(window, cx, |window, cx| window.press("enter", cx));
    let selected = cx.update(|cx| table.read(cx).model().panel.selected.clone());
    assert_eq!(selected.unwrap().name, "mailbox");
}

#[gpui_kit::test]
fn a_page_without_its_kinds_has_no_table(cx: &mut TestAppContext) {
    let missing = Listed {
        not_installed: true,
        ..Listed::default()
    };
    let source = Source::Flux(FluxView::HelmReleases);
    let (window, _) = integration(cx, source, missing);
    assert!(!is_there(window, cx, "filter"));
}

fn forwards(cx: &mut TestAppContext, conn: ClusterConn) -> (WindowHandle<Root>, Forwards) {
    init(cx);
    let page = cx.update(|cx| port_forwards::open(conn, vec!["shop".into()], cx));
    let shown = page.clone();
    let window = show(cx, |window, cx| ForwardsPage::new(shown, window, cx));
    (window, page)
}

#[gpui_kit::test]
fn the_form_for_a_forward_says_what_is_missing(cx: &mut TestAppContext) {
    let (window, page) = forwards(cx, conn());
    click(window, cx, "add");
    assert!(is_there(window, cx, "forward"));
    // Without a pod it stays open.
    click(window, cx, "forward");
    assert!(cx.update(|cx| page.read(cx).model().adding));
    click(window, cx, "cancel");
    assert!(cx.update(|cx| !page.read(cx).model().adding));
    assert!(!is_there(window, cx, "forward"));
}

/// A server that has every pod one asks for.
fn server() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let _ = stream.read(&mut [0; 4096]);
            let pod = r#"{"apiVersion":"v1","kind":"Pod","metadata":{"name":"web"}}"#;
            let head = "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close";
            let answer = format!("{head}\r\nContent-Length: {}\r\n\r\n{pod}", pod.len());
            let _ = stream.write_all(answer.as_bytes());
        }
    });
    address
}

#[gpui_kit::test]
fn a_forward_is_opened_in_the_browser_and_stopped(cx: &mut TestAppContext) {
    let conn = conn_to(&server());
    let started = podscope_core::model::handle().block_on(portforward::start(
        &conn.client,
        "dev",
        "shop",
        "web",
        0,
        80,
    ));
    let forward = started.unwrap();
    let (window, page) = forwards(cx, conn);
    cx.update(|cx| {
        let message = ForwardsMessage::Listed(vec![forward.clone()]);
        page.update(cx, |page, cx| page.send(message, cx));
    });
    let row = format!("forward-{}", forward.id);
    choose(window, cx, &row, "Open in Browser");
    let url = format!("http://127.0.0.1:{}/", forward.local_port);
    assert_eq!(cx.opened_url(), Some(url));

    act(window, cx, |window, cx| {
        window.within(row).click("stop", cx)
    });
    // The core stops it in a thread of its own.
    let start = Instant::now();
    let is_there = || portforward::list().iter().any(|info| info.id == forward.id);
    while is_there() && start.elapsed() < Duration::from_secs(5) {
        std::thread::yield_now();
    }
    assert!(!is_there());
}

type Jumps = Rc<RefCell<Vec<Jump>>>;

fn dashboard(
    cx: &mut TestAppContext,
    model: Model,
) -> (WindowHandle<Root>, crate::frame::Main, Jumps) {
    let (_, main) = open_all(cx);
    let (shown, jumps) = (main.clone(), Jumps::default());
    let jumped = jumps.clone();
    let leave = move |jump, _: &mut App| jumped.borrow_mut().push(jump);
    let window = show(cx, |_, cx| DashboardPage::new(shown, leave, model, cx));
    (window, main, jumps)
}

#[gpui_kit::test]
fn the_figures_of_flux_lead_to_their_pages(cx: &mut TestAppContext) {
    init(cx);
    let snapshot = FluxSnapshot {
        installed: true,
        kustomizations: KindCounts { ready: 1, total: 2 },
        helm_releases: KindCounts::default(),
        sources: KindCounts::default(),
        attention: Vec::new(),
        activity: Vec::new(),
    };
    let part: Entity<Part<FluxDashboard>> = cx.new(|cx| {
        let mut part = Part::new(FluxDashboard::new(conn()), |_, (), _| {}, cx);
        part.send(FluxMessage::Read(Ok(snapshot)), cx);
        part
    });
    let label = "Kustomizations ready";
    let (window, main, _) = dashboard(cx, Model::Flux(part));
    act(window, cx, |window, _| {
        assert_eq!(window.find(label).label(), Some(&*format!("{label}: 1/2")));
    });
    click(window, cx, label);
    let page = Page::Flux(FluxView::Kustomizations);
    assert_eq!(
        cx.update(|cx| titles(&main, cx)),
        ["Pods".into(), page.title()]
    );
}

#[gpui_kit::test]
fn what_needs_attention_leads_to_its_object(cx: &mut TestAppContext) {
    init(cx);
    let model = cx.update(|cx| dashboards::external_secrets(conn(), cx));
    let Model::ExternalSecrets(part) = &model else {
        unreachable!()
    };
    let attention = Attention {
        status: CellView {
            text: "Not ready".into(),
            class: "",
            dot: Some("error"),
        },
        kind: "ExternalSecret",
        namespace: "shop".into(),
        name: "db".into(),
        message: "no such key".into(),
    };
    let figures = Dashboard {
        figures: Vec::new(),
        incomplete: None,
        attention: vec![attention],
        stores: Ok(Vec::new()),
        managed_secrets: Ok(Vec::new()),
        pods_problem: None,
        activity: Ok(Vec::new()),
    };
    cx.update(|cx| {
        part.update(cx, |part, cx| {
            part.send(EsoMessage::Read(Snapshot::Figures(figures)), cx)
        });
    });
    let (window, _, jumps) = dashboard(cx, model);
    act(window, cx, |window, cx| {
        let rows = window.find_all_by_role(Role::Row);
        let row = rows.iter().find(|row| {
            let label = row.label().unwrap_or_default();
            label.contains("no such key")
        });
        let id = row.unwrap().path().last().unwrap().clone();
        window.click(id, cx);
    });
    let jumps = jumps.borrow();
    let [jump] = &jumps[..] else {
        panic!("{}", jumps.len());
    };
    assert_eq!(jump.page, Page::ExternalSecrets(EsoView::ExternalSecrets));
}

#[gpui_kit::test]
fn the_new_pages_open_in_the_window(cx: &mut TestAppContext) {
    let (window, main) = open_all(cx);
    let flux = |view| Page::Flux(view);
    let secrets = |view| Page::ExternalSecrets(view);
    for (page, part) in [
        (Page::PortForwards, "add"),
        (flux(FluxView::Kustomizations), "filter"),
        (secrets(EsoView::SecretStores), "filter"),
        (flux(FluxView::Dashboard), "title"),
        (secrets(EsoView::Dashboard), "title"),
    ] {
        cx.update(|cx| {
            let message = podscope_core::main_window::WindowMessage::ShowPage(page);
            main.update(cx, |main, cx| main.send(message, cx));
        });
        cx.run_until_parked();
        assert!(!is_there(window, cx, "use-web"));
        assert!(is_there(window, cx, part), "{part}");
    }
}

/// The pods of a node without the rest of its details.
struct PodsOnly {
    pods: Entity<Part<NodePods>>,
    owner: Owner,
}

impl Render for PodsOnly {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        node_details::pods(self.pods.read(cx).model(), &conn(), &self.owner, cx)
    }
}

#[gpui_kit::test]
fn a_pod_of_a_node_leads_to_its_details(cx: &mut TestAppContext) {
    let (_, table, asked) = table(cx, Page::Nodes, vec![row("", "n1")]);
    let pods = cx.new(|cx| {
        let pods = NodePods::new(conn().client, "n1".into());
        let mut pods = Part::new(pods, |_, (), _| {}, cx);
        pods.send(NodePodsMessage::Pods(Ok(vec![row("shop", "web")])), cx);
        pods
    });
    let owner = Owner::Resources(table);
    let window = show(cx, |_, _| PodsOnly { pods, owner });
    act(window, cx, |window, _| {
        let pod = window.find("node-pod-shop/web");
        assert_eq!(
            (pod.role(), pod.label()),
            (Some(Role::Link), Some("Open Pod web"))
        );
    });
    click(window, cx, "node-pod-shop/web");
    assert!(matches!(&asked.borrow()[..], [PanelRequest::Jump(_)]));
}

#[gpui_kit::test]
fn the_summary_of_a_node_has_its_conditions(cx: &mut TestAppContext) {
    let mut node = row("", "n1");
    node.object["status"] = json!({"conditions": [{"type": "Ready", "status": "True"}]});
    let (window, table, _) = table(cx, Page::Nodes, vec![node.clone()]);
    cx.update(|cx| {
        let message = TableMessage::Panel(PanelMessage::Open(node));
        table.update(cx, |table, cx| table.send(message, cx));
    });
    act(window, cx, |window, _| window.find(("condition", 0usize)));
}

#[gpui_kit::test]
fn the_mouse_moves_and_resizes_columns(cx: &mut TestAppContext) {
    let (window, table, _) = table(cx, Page::Services, many(3));
    let reset = [GridMessage::ResetColumns, GridMessage::ResetWidths];
    cx.update(|cx| {
        table.update(cx, |table, cx| {
            for message in reset {
                table.send(TableMessage::Grid(message), cx);
            }
        });
    });
    let before = headers(&table, cx);
    let (first, second) = (before[0].0.clone(), before[1].0.clone());
    let center = |cx: &mut TestAppContext, name: &str| {
        let name = format!("header-{name}");
        act(window, cx, |window, _| window.find(name).bounds().center())
    };
    let (from, to) = (center(cx, &first), center(cx, &second));
    act(window, cx, |window, cx| window.drag(from, to, cx));
    let names: Vec<_> = headers(&table, cx)
        .into_iter()
        .map(|(name, _)| name)
        .collect();
    assert_eq!(names[..2], [second.clone(), first]);

    let width = |cx: &mut TestAppContext| headers(&table, cx)[0].1;
    let old = width(cx);
    let edge = act(window, cx, |window, _| {
        let header = window.within(format!("header-{second}"));
        header.find("resize").bounds().center()
    });
    let to = edge + point(px(40.0), px(0.0));
    act(window, cx, |window, cx| window.drag(edge, to, cx));
    assert_eq!(width(cx), old + 40.0);
}
