//! The Overview, the Metrics page and the Metrics tab of the details.

use gpui_kit::test::TestQueryExt;
use gpui_kit::{point, ScrollDelta};
use podscope_core::capacity_view::{CapacityMessage, Source, UsageHistory};
use podscope_core::k8s::ClusterConn;
use podscope_core::metrics_page::MetricsMessage;
use podscope_core::model::Model;
use podscope_core::object_panel::PanelMessage;
use podscope_core::overview::{OverviewMessage, Snapshot};
use podscope_core::rows::RowView;
use podscope_kube::cluster_issues::IssueRow;
use podscope_observability::capacity::NodeCapacity;
use podscope_observability::cluster_history::{History, NodeUsage};
use podscope_observability::metrics::{self, NodeSample, PodMetric, Usage};

use super::*;
use crate::metrics_page::MetricsPage;
use crate::object_details::ObjectDetails;
use crate::object_menu::Owner;
use crate::overview::OverviewPage;
use podscope_core::object_menu::Place;

const USAGE: Usage = Usage {
    cpu_cores: 0.5,
    mem_bytes: 64.0 * 1024.0 * 1024.0,
};

/// A cluster with two nodes and a Pod that has a problem.
fn snapshot() -> Snapshot {
    let node = |name: &str| NodeCapacity {
        name: name.into(),
        ..NodeCapacity::default()
    };
    Snapshot {
        nodes_total: 2,
        capacity: vec![node("n1"), node("n2")],
        counts: vec![(Page::Pods, 3), (Page::Services, 7)],
        issues: Some(vec![IssueRow {
            kind: "BackOff".into(),
            object_group: String::new(),
            object_kind: "Pod".into(),
            name: "web".into(),
            namespace: "shop".into(),
            message: "restarting failed container".into(),
            created_unix: None,
        }]),
        ..Snapshot::default()
    }
}

/// One point a minute for an hour.
fn history() -> CapacityMessage {
    let points: Vec<_> = (0..=60).map(|minute| (minute * 60, 1.0)).collect();
    let history = History {
        start: 0,
        end: 3600,
        step: 60,
        nodes: vec![NodeUsage {
            node: "n1".into(),
            cpu: points.clone(),
            memory: points,
        }],
    };
    CapacityMessage::History(3600, Ok((Source::Prometheus, history)))
}

fn send<T: Model>(part: &Entity<Part<T>>, message: T::Message, cx: &mut TestAppContext) {
    cx.update(|cx| part.update(cx, |part, cx| part.send(message, cx)));
    cx.run_until_parked();
}

/// The Overview of a cluster that was seen before.
fn open_overview(cx: &mut TestAppContext) -> (WindowHandle<Root>, Entity<OverviewPage>) {
    init(cx);
    let conn = conn();
    conn.cache.set_overview(snapshot());
    let mut page = None;
    let window = open_window(cx, size(px(1200.0), px(900.0)), |window, cx| {
        let overview = cx.new(|cx| OverviewPage::new(conn, "dev".into(), window, cx));
        page = Some(overview.clone());
        Root::new(overview, window, cx)
    });
    let page = page.unwrap();
    let part = cx.update(|cx| page.read(cx).overview());
    send(&part, OverviewMessage::Capacity(history()), cx);
    (window, page)
}

/// Draws the window and uses it.
fn with_window<R>(
    cx: &mut TestAppContext,
    window: WindowHandle<Root>,
    work: impl FnOnce(&mut gpui_kit::Window, &mut App) -> R,
) -> R {
    let result = cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        work(window, cx)
    });
    cx.run_until_parked();
    result.unwrap()
}

/// Opens the Overview in the whole window.
fn overview_in_frame(cx: &mut TestAppContext) -> (WindowHandle<Root>, Main) {
    let (window, main) = open_all(cx);
    cx.update(|cx| {
        let conn: ClusterConn = {
            let tab = main.read(cx).model().tab().unwrap();
            tab.connection().unwrap().clone()
        };
        conn.cache.set_overview(snapshot());
        let mut pod = row("shop", "web");
        pod.object["kind"] = "Pod".into();
        let rows = vec![pod];
        conn.cache.apply(&Page::Pods, RowDelta::Replace(rows));
        main.update(cx, |main, cx| {
            main.send(WindowMessage::ShowPage(Page::Overview), cx);
        });
    });
    cx.run_until_parked();
    (window, main)
}

#[gpui_kit::test]
fn a_card_of_the_overview_opens_its_page(cx: &mut TestAppContext) {
    let (window, main) = overview_in_frame(cx);
    with_window(cx, window, |window, cx| {
        let down = ScrollDelta::Pixels(point(px(0.0), px(-300.0)));
        window.scroll("overview", down, cx);
        window.click("count-Services", cx);
    });
    let titles = cx.update(|cx| titles(&main, cx));
    assert_eq!(titles, ["Pods", "Overview", "Services"]);
}

#[gpui_kit::test]
fn a_warning_opens_the_events_of_its_object(cx: &mut TestAppContext) {
    let (window, _main) = overview_in_frame(cx);
    with_window(cx, window, |window, cx| {
        window.click("chip", cx);
        window.render_frame(cx);
        let warning = window.find_by_label("Open Pod web");
        assert_eq!(warning.role(), Some(Role::Row));
        window.click(warning.path().last().unwrap().clone(), cx);
    });
    with_window(cx, window, |window, _| {
        assert_eq!(window.find("page-tab-Pods").selected(), Some(true));
        assert_eq!(window.find("Events").selected(), Some(true));
    });
}

#[gpui_kit::test]
fn the_pointer_and_the_keys_read_values_from_the_charts(cx: &mut TestAppContext) {
    let (window, page) = open_overview(cx);
    let selected = |cx: &mut TestAppContext| cx.update(|cx| page.read(cx).selected());
    with_window(cx, window, |window, cx| window.hover("plot-CPU", cx));
    assert_eq!(selected(cx), Some(1800));
    // The same moment is marked in both charts.
    with_window(cx, window, |window, _| {
        let readings = window.find_all("reading");
        let readings: Vec<_> = readings.iter().map(|reading| reading.label()).collect();
        let [Some(cpu), Some(memory)] = readings[..] else {
            panic!("{readings:?}");
        };
        assert!(cpu.starts_with("1.00 cores, "), "{cpu}");
        assert!(memory.starts_with("0 MiB, "), "{memory}");
    });

    with_window(cx, window, |window, cx| {
        window.click("plot-Memory", cx);
        window.press("right", cx);
    });
    assert_eq!(selected(cx), Some(1860));
    with_window(cx, window, |window, cx| window.press("end", cx));
    assert_eq!(selected(cx), Some(3600));
    with_window(cx, window, |window, cx| window.press("escape", cx));
    assert_eq!(selected(cx), None);
}

#[gpui_kit::test]
fn another_time_range_can_be_chosen(cx: &mut TestAppContext) {
    let (window, page) = open_overview(cx);
    let view = |cx: &mut TestAppContext| {
        cx.update(|cx| {
            let overview = page.read(cx).overview();
            overview.read(cx).model().capacity().unwrap().clone()
        })
    };
    assert!(matches!(view(cx).history, UsageHistory::Charts(_)));
    with_window(cx, window, |window, cx| window.click("Time range", cx));
    with_window(cx, window, |window, cx| {
        for key in ["down", "down", "enter"] {
            window.press(key, cx);
        }
    });
    assert_eq!(view(cx).range, 6 * 3600);

    with_window(cx, window, |window, cx| window.click("Nodes", cx));
    with_window(cx, window, |window, cx| {
        for key in ["down", "down", "enter"] {
            window.press(key, cx);
        }
    });
    assert_eq!(view(cx).chosen, "n1");
}

#[gpui_kit::test]
fn a_cluster_without_sources_gets_one_quiet_line(cx: &mut TestAppContext) {
    let (window, page) = open_overview(cx);
    let part = cx.update(|cx| page.read(cx).overview());
    let nothing = Ok((Source::Samples, History::default()));
    let absent = Err(metrics::NOT_INSTALLED.to_string());
    for message in [
        CapacityMessage::History(3600, nothing),
        CapacityMessage::Usage(absent),
    ] {
        send(&part, OverviewMessage::Capacity(message), cx);
    }
    with_window(cx, window, |window, _| {
        assert_eq!(window.find("no-source").role(), Some(Role::Status));
        assert!(window.try_find("plot-CPU").is_none());
        assert!(window.try_find("Time range").is_none());
    });
}

fn open_metrics(cx: &mut TestAppContext) -> (WindowHandle<Root>, Entity<MetricsPage>) {
    init(cx);
    let mut page = None;
    let window = open_window(cx, size(px(1200.0), px(800.0)), |window, cx| {
        let metrics = cx.new(|cx| MetricsPage::new(conn(), Vec::new(), cx));
        page = Some(metrics.clone());
        Root::new(metrics, window, cx)
    });
    (window, page.unwrap())
}

#[gpui_kit::test]
fn the_metrics_page_lists_the_usage_of_nodes_and_pods(cx: &mut TestAppContext) {
    let (window, page) = open_metrics(cx);
    let part = cx.update(|cx| page.read(cx).page());
    let nodes = vec![("n1".to_string(), USAGE)];
    send(&part, MetricsMessage::Nodes(Ok(nodes)), cx);
    let pods = (0..500).map(|n| PodMetric {
        namespace: if n % 2 == 0 { "shop" } else { "infra" }.into(),
        name: format!("web-{n:03}"),
        usage: USAGE,
    });
    send(&part, MetricsMessage::Pods(Ok(pods.collect())), cx);
    with_window(cx, window, |window, _| {
        let node = window.find("node/n1");
        assert_eq!(node.label(), Some("n1: CPU 500m, memory 64Mi"));
        assert!(window.try_find("pod/shop/web-000").is_some());
        assert!(window.try_find("pod/infra/web-001").is_some());
        // Only the rows in view are drawn.
        assert!(window.try_find("pod/shop/web-400").is_none());
    });

    cx.update(|cx| {
        page.update(cx, |page, cx| {
            page.show_namespaces(vec!["infra".into()], cx);
        });
    });
    cx.run_until_parked();
    with_window(cx, window, |window, _| {
        assert!(window.try_find("pod/shop/web-000").is_none());
        assert!(window.try_find("pod/infra/web-001").is_some());
    });
}

#[gpui_kit::test]
fn a_metrics_page_without_metrics_server_says_it_once(cx: &mut TestAppContext) {
    let (window, page) = open_metrics(cx);
    let part = cx.update(|cx| page.read(cx).page());
    let absent = || std::io::Error::other(metrics::NOT_INSTALLED).into();
    send(&part, MetricsMessage::Nodes(Err(absent())), cx);
    send(&part, MetricsMessage::Pods(Err(absent())), cx);
    with_window(cx, window, |window, _| {
        assert_eq!(window.find("nothing").role(), Some(Role::Status));
        assert!(window.find_all_by_role(Role::Alert).is_empty());
    });
}

/// The details of an object on their Metrics tab.
fn open_metrics_tab(
    page: Page,
    object: RowView,
    cx: &mut TestAppContext,
) -> (WindowHandle<Root>, Entity<ObjectDetails>) {
    init(cx);
    let table: Table = cx.new(|cx| {
        let model = ResourceTable::new(conn(), page, Vec::new(), Place::native(true));
        let mut table = Part::new(model, |_, _, _| {}, cx);
        table.send(M::Rows(RowDelta::Replace(vec![object.clone()])), cx);
        table.send(M::Panel(PanelMessage::Open(object)), cx);
        table
    });
    let mut details = None;
    let window = open_window(cx, size(px(1200.0), px(800.0)), |window, cx| {
        let panel = cx.new(|cx| ObjectDetails::new(conn(), Owner::Resources(table), window, cx));
        details = Some(panel.clone());
        Root::new(panel, window, cx)
    });
    with_window(cx, window, |window, cx| window.click("Metrics", cx));
    with_window(cx, window, |_, _| {});
    (window, details.unwrap())
}

#[gpui_kit::test]
fn the_metrics_of_a_pod_are_read_while_their_tab_is_open(cx: &mut TestAppContext) {
    let (window, details) = open_metrics_tab(Page::Pods, row("shop", "web"), cx);
    let metrics = cx.update(|cx| details.read(cx).open_metrics().unwrap());
    let usage = cx.update(|cx| metrics.read(cx).pod_usage());
    send(&usage, Ok(Some(USAGE)), cx);
    with_window(cx, window, |window, _| {
        let cpu = window.find("CPU");
        assert_eq!(cpu.label(), Some("CPU: 500m, req - · lim -"));
    });

    let metrics = {
        let weak = metrics.downgrade();
        drop((metrics, usage));
        weak
    };
    with_window(cx, window, |window, cx| window.click("Summary", cx));
    with_window(cx, window, |_, _| {});
    assert!(metrics.upgrade().is_none());
}

#[gpui_kit::test]
fn the_metrics_of_a_node_are_compared_with_its_capacity(cx: &mut TestAppContext) {
    let mut node = row("", "n1");
    node.object["kind"] = "Node".into();
    node.object["status"]["capacity"]["cpu"] = "2".into();
    let (window, details) = open_metrics_tab(Page::Nodes, node, cx);
    let metrics = cx.update(|cx| details.read(cx).open_metrics().unwrap());
    let usage = cx.update(|cx| metrics.read(cx).node_usage());
    let sample = NodeSample {
        usage: USAGE,
        timestamp: None,
        window: None,
    };
    send(&usage, Ok(Some(sample)), cx);
    with_window(cx, window, |window, _| {
        let cpu = window.find("CPU").label().unwrap().to_string();
        assert!(cpu.starts_with("CPU: 500m ") && cpu.contains("25"), "{cpu}");
    });
}

#[gpui_kit::test]
fn only_a_failure_is_an_alert_in_the_metrics_tab(cx: &mut TestAppContext) {
    let (window, details) = open_metrics_tab(Page::Pods, row("shop", "web"), cx);
    let metrics = cx.update(|cx| details.read(cx).open_metrics().unwrap());
    let (usage, history) = cx.update(|cx| {
        let metrics = metrics.read(cx);
        (metrics.pod_usage(), metrics.history())
    });
    let absent = podscope_observability::prometheus::NOT_FOUND;
    send(&history, Err(absent.to_string()), cx);
    send(&usage, Err(std::io::Error::other("no route").into()), cx);
    with_window(cx, window, |window, _| {
        assert_eq!(window.find("history-note").role(), Some(Role::Status));
        assert_eq!(window.find("usage-note").role(), Some(Role::Alert));
    });
}
