//! The page with what the cluster costs.

use gpui_kit::test::TestQueryExt;
use gpui_kit::{point, ScrollDelta};
use podscope_core::cost_page::{CostMessage as M, Rate};
use podscope_core::cost_view::{Figures, Request, OVER_MARK};
use podscope_core::test_support::cost_figures;
use podscope_observability::cost::{Detection, IDLE};
use podscope_settings::CostSettings;

use super::*;
use crate::cost_page::CostPage;

const COSTS: &[(&str, f64)] = &[("shop", 6.0), (IDLE, 4.0), ("infra", 2.0)];

fn open(cx: &mut TestAppContext) -> (WindowHandle<Root>, Entity<CostPage>) {
    init(cx);
    let mut page = None;
    let window = open_window(cx, size(px(1200.0), px(800.0)), |window, cx| {
        let cost = cx.new(|cx| CostPage::new(conn(), window, cx));
        page = Some(cost.clone());
        Root::new(cost, window, cx)
    });
    (window, page.unwrap())
}

fn send(page: &Entity<CostPage>, message: M, cx: &mut TestAppContext) {
    let cost = cx.update(|cx| page.read(cx).cost());
    cx.update(|cx| cost.update(cx, |cost, cx| cost.send(message, cx)));
    cx.run_until_parked();
}

/// The request that the page made first. Another period or a new search makes
/// another one.
const FIRST: Request = Request {
    window: "24h",
    round: 0,
};

fn found(page: &Entity<CostPage>, detection: Detection, cx: &mut TestAppContext) {
    send(page, M::Found(FIRST, "auto".into(), detection), cx);
}

fn detected() -> Detection {
    Detection::Detected {
        provider_id: "opencost".into(),
        display_name: "OpenCost".into(),
        handle: None,
        measured: true,
    }
}

fn open_with(figures: Figures, cx: &mut TestAppContext) -> (WindowHandle<Root>, Entity<CostPage>) {
    let (window, page) = open(cx);
    found(&page, detected(), cx);
    send(&page, M::Read(FIRST, Ok(Box::new(figures))), cx);
    // The cards are placed when the width is known.
    act(window, cx, |_, _| {});
    (window, page)
}

/// Uses the window in a frame that is up to date.
fn act<R>(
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

fn click(window: WindowHandle<Root>, id: &'static str, cx: &mut TestAppContext) {
    act(window, cx, |window, cx| window.click(id, cx));
}

fn label(window: WindowHandle<Root>, id: &'static str, cx: &mut TestAppContext) -> String {
    act(window, cx, |window, _| {
        window.find(id).label().unwrap().to_string()
    })
}

/// Scrolls to the end of the page.
fn scroll_down(window: WindowHandle<Root>, cx: &mut TestAppContext) {
    act(window, cx, |window, cx| {
        let down = ScrollDelta::Pixels(point(px(0.0), px(-100_000.0)));
        window.scroll("costs", down, cx);
    });
}

/// The rows of the table from top to bottom.
fn rows(window: WindowHandle<Root>, cx: &mut TestAppContext) -> Vec<String> {
    act(window, cx, |window, _| {
        let rows = window.find_all_by_role(Role::Row).into_iter();
        let rows = rows.filter_map(|row| Some(row.label()?.split_once(": total")?.0.to_string()));
        rows.collect()
    })
}

#[gpui_kit::test]
fn a_cluster_without_a_cost_source_is_explained_quietly(cx: &mut TestAppContext) {
    let (window, page) = open(cx);
    found(&page, Detection::NotDetected, cx);
    act(window, cx, |window, _| {
        let notice = window.find("notice");
        assert_eq!(notice.role(), Some(Role::Status));
        assert_eq!(notice.label(), Some("No cost source found"));
        assert!(window.find_all_by_role(Role::Alert).is_empty());
        assert!(window.try_find("change-settings").is_none());
    });
    // Asking again looks for it.
    click(window, "retry", cx);
    assert!(cx.update(|cx| page.read(cx).cost().read(cx).model().searching()));

    let limited = Request { round: 1, ..FIRST };
    let nothing = M::Found(limited, "opencost".into(), Detection::NotDetected);
    send(&page, nothing, cx);
    click(window, "change-settings", cx);
}

#[gpui_kit::test]
fn a_failed_search_is_an_error(cx: &mut TestAppContext) {
    let (window, page) = open(cx);
    found(&page, Detection::Failed("no route".into()), cx);
    assert_eq!(
        label(window, "notice", cx),
        "Could not check for a cost source"
    );
    act(window, cx, |window, _| {
        let error = window.find("error");
        assert_eq!(error.role(), Some(Role::Alert));
        assert_eq!(error.label(), Some("no route"));
    });
}

#[gpui_kit::test]
fn the_figures_are_shown_with_and_without_idle_capacity(cx: &mut TestAppContext) {
    let (window, _page) = open_with(cost_figures("24h", COSTS), cx);
    assert_eq!(
        label(window, "Total cost", cx),
        "Total cost: $8.00. Last 24 hours, without idle capacity"
    );
    assert_eq!(rows(window, cx), ["shop", "infra"]);
    click(window, "include-idle", cx);
    assert_eq!(
        label(window, "Total cost", cx),
        "Total cost: $12.00. Last 24 hours, with idle capacity"
    );
    assert_eq!(rows(window, cx), ["shop", "Idle capacity", "infra"]);
}

#[gpui_kit::test]
fn a_header_sorts_the_table(cx: &mut TestAppContext) {
    let (window, _page) = open_with(cost_figures("24h", COSTS), cx);
    scroll_down(window, cx);
    assert_eq!(label(window, "header-Total", cx), "Total, descending");
    click(window, "header-Total", cx);
    assert_eq!(rows(window, cx), ["infra", "shop"]);
    assert_eq!(label(window, "header-Total", cx), "Total, ascending");
    // By keyboard: the next column after a click on this one.
    act(window, cx, |window, cx| window.press("enter", cx));
    assert_eq!(rows(window, cx), ["shop", "infra"]);
    click(window, "header-Namespace", cx);
    assert_eq!(rows(window, cx), ["infra", "shop"]);
}

#[gpui_kit::test]
fn only_the_namespaces_in_view_are_drawn(cx: &mut TestAppContext) {
    let names: Vec<_> = (0..500).map(|n| format!("team-{n:03}")).collect();
    let costs: Vec<_> = names.iter().map(|name| (name.as_str(), 1.0)).collect();
    let (window, _page) = open_with(cost_figures("24h", &costs), cx);
    assert!(rows(window, cx).len() < 60);
    scroll_down(window, cx);
    let shown = rows(window, cx);
    assert!(shown.len() < 60);
    assert_eq!(shown.last().map(String::as_str), Some("team-499"));
    // The header stays in view, and sorts.
    act(window, cx, |window, cx| {
        window.within("sticky").click("header-Namespace", cx);
    });
}

#[gpui_kit::test]
fn the_pointer_and_the_keys_read_costs_from_the_chart(cx: &mut TestAppContext) {
    let (window, page) = open_with(cost_figures("24h", COSTS), cx);
    let reading = |cx: &mut TestAppContext| cx.update(|cx| page.read(cx).reading());
    act(window, cx, |window, cx| window.hover(("slot", 0usize), cx));
    assert_eq!(reading(cx), Some(0));
    act(window, cx, |window, _| {
        assert_eq!(window.find("cost-plot").role(), Some(Role::Slider));
        assert!(window.try_find("costs-read").is_some());
    });
    act(window, cx, |window, cx| window.hover("title", cx));
    assert_eq!(reading(cx), None);

    act(window, cx, |window, cx| {
        window.click(("slot", 0usize), cx);
        window.press("right", cx);
    });
    assert_eq!(reading(cx), Some(1));
    act(window, cx, |window, cx| window.press("right", cx));
    assert_eq!(reading(cx), Some(1));
    act(window, cx, |window, cx| window.press("home", cx));
    assert_eq!(reading(cx), Some(0));
    act(window, cx, |window, cx| window.press("escape", cx));
    assert_eq!(reading(cx), None);
}

#[gpui_kit::test]
fn another_period_can_be_chosen(cx: &mut TestAppContext) {
    let (window, page) = open_with(cost_figures("24h", COSTS), cx);
    click(window, "7d", cx);
    assert_eq!(
        cx.update(|cx| page.read(cx).cost().read(cx).model().window()),
        "7d"
    );
    act(window, cx, |window, _| {
        assert!(window.try_find("cost-plot").is_none());
    });
    let week = Request {
        window: "7d",
        ..FIRST
    };
    send(
        &page,
        M::Read(week, Ok(Box::new(cost_figures("7d", COSTS)))),
        cx,
    );
    assert!(label(window, "Total cost", cx).contains("Last 7 days"));
}

#[gpui_kit::test]
fn old_figures_stay_and_say_why_they_are_old(cx: &mut TestAppContext) {
    let (window, page) = open_with(cost_figures("24h", COSTS), cx);
    send(&page, M::Read(FIRST, Err("timeout".into())), cx);
    let stale = label(window, "stale", cx);
    assert!(stale.starts_with("Refresh failed."), "{stale}");
    assert!(stale.ends_with("timeout"), "{stale}");
    assert_eq!(rows(window, cx), ["shop", "infra"]);
    click(window, "retry", cx);
    assert!(cx.update(|cx| page.read(cx).cost().read(cx).model().searching()));
}

#[gpui_kit::test]
fn an_estimate_and_an_efficiency_over_the_requests_are_marked(cx: &mut TestAppContext) {
    let mut figures = cost_figures("24h", COSTS);
    figures.measured = false;
    figures.allocation.namespaces[0].efficiency = Some(1.5);
    let (window, _page) = open_with(figures, cx);
    assert!(label(window, "estimate", cx).starts_with("List-price estimate."));
    scroll_down(window, cx);
    let row = label(window, "cost-shop", cx);
    assert!(row.ends_with(&format!("{OVER_MARK} 150%")), "{row}");
}

#[gpui_kit::test]
fn the_settings_are_changed_and_checked(cx: &mut TestAppContext) {
    let (window, page) = open_with(cost_figures("24h", COSTS), cx);
    send(&page, M::SettingsRead(CostSettings::new()), cx);
    let form = |cx: &mut TestAppContext| {
        cx.update(|cx| page.read(cx).cost().read(cx).model().settings.clone())
    };
    click(window, "provider", cx);
    act(window, cx, |window, cx| {
        for key in ["down", "down", "enter"] {
            window.press(key, cx);
        }
    });
    assert_eq!(form(cx).unwrap().provider, "off");

    act(window, cx, |window, cx| {
        let label = Rate::SpotDiscount.label();
        window.within(label).click("input-state", cx);
        window.input("2", cx);
    });
    assert_eq!(form(cx).unwrap().text(Rate::SpotDiscount), "2");
    act(window, cx, |window, _| {
        assert!(!window.find_all_by_role(Role::Alert).is_empty());
    });
    // It cannot be saved like this.
    click(window, "save", cx);
    act(window, cx, |window, cx| window.press("enter", cx));
    assert!(form(cx).is_some());
    act(window, cx, |window, cx| window.press("escape", cx));
    assert!(form(cx).is_none());
}
