//! The Overview of a cluster, drawn from [`podscope_core::overview`].

use std::rc::Rc;

use gpui_kit::base::TestSupportExt;
use gpui_kit::component::menu::{DropdownMenu, PopupMenu, PopupMenuItem};
use gpui_kit::component::scroll::Scrollbar;
use gpui_kit::component::{ActiveTheme, ElementExt};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use podscope_core::capacity_view::{
    CapacityMessage, CapacityView, ResourceBars, UsageHistory, OVERCOMMITTED, RANGES,
};
use podscope_core::k8s::ClusterConn;
use podscope_core::object_menu::Jump;
use podscope_core::overview::{Loaded, Overview, OverviewMessage as M, Warning, Warnings};
use podscope_core::page::Page;

use crate::charts::{meter, resource_head, time_chart, OnSelect};
use crate::part::Part;
use crate::theme::colors;
use crate::widgets::{button, column, dot, focus_line, hint, loading, outcome, row, selectable};

/// Where the user goes from here.
pub enum Leave {
    Page(Page),
    Object(Jump),
}

pub struct OverviewPage {
    overview: Entity<Part<Overview>>,
    /// The moment that is marked in the charts.
    selected: Option<i64>,
    /// The chart that it was chosen in.
    read_in: usize,
    charts: [FocusHandle; 2],
    scroll: ScrollHandle,
    /// The room for the cards, which decides how many are in a row.
    width: Pixels,
    _subscriptions: [Subscription; 3],
}

impl EventEmitter<Leave> for OverviewPage {}

/// Something to choose in a menu.
struct Choice {
    label: String,
    is_on: bool,
    message: CapacityMessage,
}

/// How many cards of at least `min` fit beside each other.
pub fn columns(width: Pixels, min: f32, gap: f32) -> u16 {
    let count = (f32::from(width) - 2.0 * SIDE + gap) / (min + gap);
    count.floor().clamp(1.0, 100.0) as u16
}

/// The room at both sides of the page.
pub const SIDE: f32 = 16.0;

impl OverviewPage {
    pub fn new(
        conn: ClusterConn,
        context: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let model = Overview::new(conn, context);
        let overview = cx.new(|cx| Part::new(model, |_, (), _| {}, cx));
        overview.update(cx, |overview, cx| {
            let offset = jiff::ZonedDateTime::now().offset().seconds();
            overview.send(M::UtcOffset(offset.into()), cx);
        });
        let charts = [(); 2].map(|()| cx.focus_handle().tab_stop(true));
        let [cpu, memory] = &charts;
        Self {
            _subscriptions: [
                cx.observe(&overview, |_, _, cx| cx.notify()),
                cx.on_blur(cpu, window, |this, _, cx| this.select(0, None, cx)),
                cx.on_blur(memory, window, |this, _, cx| this.select(1, None, cx)),
            ],
            overview,
            selected: None,
            read_in: 0,
            charts,
            scroll: ScrollHandle::new(),
            width: px(0.0),
        }
    }

    #[cfg(test)]
    pub fn overview(&self) -> Entity<Part<Overview>> {
        self.overview.clone()
    }

    #[cfg(test)]
    pub fn selected(&self) -> Option<i64> {
        self.selected
    }

    /// The user reads a moment in a chart, or leaves the chart.
    fn select(&mut self, chart: usize, at: Option<i64>, cx: &mut Context<Self>) {
        // The pointer can be in the other chart before it is known to have left
        // this one.
        if at.is_none() && self.read_in != chart {
            return;
        }
        self.read_in = chart;
        if self.selected != at {
            self.selected = at;
            cx.notify();
        }
    }

    fn toolbar(&self, model: &Overview, cx: &Context<Self>) -> impl IntoElement {
        let p = colors(cx);
        page_toolbar("Overview", cx).children(model.stale_text().map(|text| {
            div()
                .id("stale")
                .role(Role::Status)
                .aria_label(text)
                .text_size(px(12.5))
                .text_color(rgba(p.text_dimmed))
                .child(text)
        }))
    }

    /// How many problems there are. It leads to them.
    fn chip(&self, count: usize, cx: &Context<Self>) -> impl IntoElement {
        let p = colors(cx);
        let chip = row()
            .id("chip")
            .test_support()
            .flex_none()
            .gap(px(7.0))
            .px(px(10.0))
            .py(px(4.0))
            .border_1()
            .border_color(rgba(p.border))
            .rounded(px(12.0))
            .bg(rgba(p.bg_primary))
            .text_size(px(12.0))
            .text_color(rgba(p.text_secondary));
        let chip = match count {
            0 => chip
                .child(dot("ok", p).size(px(7.0)))
                .child("No issues")
                .into_any_element(),
            _ => chip
                .role(Role::Button)
                .aria_label(format!("Warnings: {count}"))
                .tab_index(0)
                .cursor_pointer()
                .hover(|style| style.bg(rgba(p.hover)))
                .focus_visible(|style| style.shadow(focus_line(p)))
                .tooltip(hint("Show the warnings"))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.scroll.scroll_to_top_of_item(PARTS_BEFORE_WARNINGS);
                    cx.notify();
                }))
                .child(dot("error", p).size(px(7.0)))
                .child("Warnings")
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgba(p.text_accent))
                        .child(count.to_string()),
                )
                .into_any_element(),
        };
        row()
            .flex_none()
            .mx(px(SIDE))
            .mt(px(12.0))
            .mb(px(8.0))
            .child(chip)
    }

    // --------------------------------------------------------- capacity ---

    /// A button that opens a menu to choose from. Each group has a title,
    /// except for the first.
    fn chooser(
        &self,
        name: &'static str,
        groups: Vec<(&'static str, Vec<Choice>)>,
    ) -> impl IntoElement {
        let mut choices = groups.iter().flat_map(|(_, choices)| choices);
        let chosen = choices.find(|choice| choice.is_on);
        let chosen = chosen.map_or("", |choice| &choice.label);
        let overview = self.overview.clone();
        button(name, format!("{chosen} ▾"))
            .outline()
            .accessibility_label(format!("{name}: {chosen}"))
            .max_w(px(260.0))
            .dropdown_menu(move |menu, _, _| {
                let item = |choice: &Choice| {
                    let (overview, message) = (overview.clone(), choice.message.clone());
                    let item = PopupMenuItem::new(choice.label.clone()).checked(choice.is_on);
                    item.on_click(move |_, _, cx| {
                        let message = M::Capacity(message.clone());
                        overview.update(cx, |overview, cx| overview.send(message, cx));
                    })
                };
                let menu = menu.scrollable(true).max_h(px(420.0));
                groups.iter().fold(menu, |menu, (title, choices)| {
                    let menu = match title.is_empty() {
                        true => menu,
                        false => menu.separator().label(*title),
                    };
                    choices.iter().map(item).fold(menu, PopupMenu::item)
                })
            })
    }

    fn filters(&self, view: &CapacityView, cx: &Context<Self>) -> impl IntoElement {
        let p = colors(cx);
        let ranges = view.has_ranges.then(|| {
            let ranges = RANGES.iter().map(|(seconds, label)| Choice {
                label: label.to_string(),
                is_on: *seconds == view.range,
                message: CapacityMessage::Range(*seconds),
            });
            self.chooser("Time range", vec![("", ranges.collect())])
        });
        let nodes = (view.nodes.len() > 1).then(|| {
            let choice = |value: &str, label: &String| Choice {
                label: label.clone(),
                is_on: view.chosen == value,
                message: CapacityMessage::Scope(value.to_string()),
            };
            let groups = view.groups.iter();
            let groups = groups.map(|(value, label)| choice(value, label));
            let nodes = view.nodes.iter().map(|node| choice(node, node));
            let groups = vec![("", groups.collect()), ("One node", nodes.collect())];
            self.chooser("Nodes", groups)
        });
        row()
            .flex_none()
            .flex_wrap()
            .gap(px(10.0))
            .mx(px(SIDE))
            .mb(px(10.0))
            .children(ranges)
            .children(nodes)
            .child(
                div()
                    .text_size(px(12.0))
                    .text_color(rgba(p.text_dimmed))
                    .child(view.source_text),
            )
    }

    fn history(&self, view: &CapacityView, cx: &Context<Self>) -> AnyElement {
        match &view.history {
            UsageHistory::NoSource(_) => div().into_any_element(),
            UsageHistory::Charts(charts) => {
                let charts = charts.iter().zip(&self.charts).enumerate();
                let charts = charts.map(|(index, (chart, focus))| {
                    let page = cx.weak_entity();
                    let on_select: OnSelect = Rc::new(move |at, _, cx| {
                        // The page can be gone by then.
                        let _ = page.update(cx, |page, cx| page.select(index, at, cx));
                    });
                    time_chart(chart, self.selected, focus, on_select, cx)
                });
                let charts = column().gap(px(14.0)).children(charts);
                charts.into_any_element()
            }
            UsageHistory::Loading(text) => loading(*text, cx).into_any_element(),
            UsageHistory::Unknown => div().into_any_element(),
        }
    }

    fn capacity(&self, view: &CapacityView, cx: &Context<Self>) -> impl IntoElement {
        let error = view.history_error.as_ref();
        let usage = card("Usage over time", cx)
            .when(view.is_outdated, |this| this.opacity(0.55))
            .children(error.map(|error| cap_note("history-error", error, cx)))
            .child(self.history(view, cx));
        let resources = view.resources.iter();
        let resources = resources.map(|(label, bars)| resource(label, bars, cx));
        let pods_total = format!("of {}", view.pods_total);
        let pods = column()
            .id("pods-capacity")
            .child(resource_head("Pods", Some(pods_total), cx))
            .child(meter(&view.pods, cx));
        let missing = view.missing.as_ref();
        let no_usage = view.no_usage.as_ref();
        let shares = card("Share of what the nodes offer", cx)
            .child(column().gap(px(18.0)).children(resources).child(pods))
            .children(missing.map(|text| cap_note("missing", text, cx)))
            .children(no_usage.map(|text| cap_note("no-usage", text, cx)));
        // Without a source there is nothing to draw, now or later.
        let no_source = match &view.history {
            UsageHistory::NoSource(text) => Some(cap_note("no-source", text, cx)),
            _ => None,
        };
        let most = if no_source.is_some() { 1 } else { 2 };
        column()
            .flex_none()
            .child(section_title("Usage and capacity", cx))
            .map(|this| match no_source {
                Some(note) => this.child(div().px(px(SIDE)).pb(px(10.0)).child(note)),
                None => this.child(self.filters(view, cx)),
            })
            .child(
                div()
                    .grid()
                    .grid_cols(columns(self.width, 400.0, 14.0).min(most))
                    .gap(px(14.0))
                    .px(px(SIDE))
                    .children((most == 2).then_some(usage))
                    .child(shares),
            )
    }

    // ---------------------------------------------------------- objects ---

    fn facts(&self, model: &Overview, cx: &Context<Self>) -> impl IntoElement {
        let cards = [
            card("Cluster", cx).child(facts(model.cluster(), cx)),
            card("Pods", cx).child(loaded(model.pods(), cx, |pods| facts(pods, cx))),
            card("Nodes", cx).child(loaded(model.nodes(), cx, |nodes| facts(nodes, cx))),
        ];
        div()
            .flex_none()
            .grid()
            .grid_cols(columns(self.width, 280.0, 14.0).min(3))
            .gap(px(14.0))
            .p(px(SIDE))
            .children(cards)
    }

    fn counts(&self, model: &Overview, cx: &Context<Self>) -> impl IntoElement {
        let counts = loaded(model.counts(), cx, |counts| {
            let cards = counts.iter();
            let cards = cards.map(|(page, count)| self.count(page, *count, cx));
            div()
                .grid()
                .grid_cols(columns(self.width, 168.0, 10.0))
                .gap(px(10.0))
                .children(cards)
                .into_any_element()
        });
        column()
            .flex_none()
            .child(section_title("Resources", cx))
            .child(div().px(px(SIDE)).child(counts))
    }

    fn count(&self, page: &Page, count: usize, cx: &Context<Self>) -> impl IntoElement {
        let p = colors(cx);
        let title = page.title();
        let tip = format!("Open {title}");
        let page = page.clone();
        column()
            .id(SharedString::from(format!("count-{title}")))
            .test_support()
            .role(Role::Button)
            .aria_label(format!("{tip}: {count}"))
            .tab_index(0)
            .gap(px(2.0))
            .px(px(14.0))
            .py(px(10.0))
            .bg(rgba(p.bg_main))
            .border_1()
            .border_color(rgba(p.border))
            .rounded(cx.theme().radius)
            .cursor_pointer()
            .hover(|style| style.bg(rgba(p.hover)).border_color(rgba(p.accent)))
            .focus_visible(|style| style.shadow(focus_line(p)))
            .tooltip(hint(tip))
            .on_click(cx.listener(move |_, _, _, cx| cx.emit(Leave::Page(page.clone()))))
            .child(
                div()
                    .text_size(px(22.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgba(p.text_accent))
                    .child(count.to_string()),
            )
            .child(
                div()
                    .text_size(px(12.0))
                    .text_color(rgba(p.text_secondary))
                    .child(title),
            )
    }

    fn warnings(&self, model: &Overview, cx: &Context<Self>) -> impl IntoElement {
        let p = colors(cx);
        let state = |text: &'static str, tip: Option<&'static str>, color: u32| {
            let tip = tip.map(|tip| {
                let line = div().mt(px(2.0)).text_size(px(12.0));
                line.text_color(rgba(p.text_dimmed)).child(tip)
            });
            div()
                .id("warnings-state")
                .role(Role::Status)
                .aria_label(text)
                .px(px(14.0))
                .py(px(10.0))
                .bg(rgba(p.bg_main))
                .text_size(px(13.0))
                .text_color(rgba(color))
                .child(text)
                .children(tip)
                .into_any_element()
        };
        let content = match model.warnings() {
            Warnings::Loading(text) => loading(text, cx).into_any_element(),
            Warnings::Unknown(text) => state(text, None, p.text_dimmed),
            Warnings::Failed(text, tip) => state(text, Some(tip), p.error),
            Warnings::None(text, tip) => state(text, Some(tip), p.ok),
            Warnings::Some(warnings) => self.warning_rows(warnings, cx).into_any_element(),
        };
        let count = model.issue_count().filter(|count| *count > 0);
        let badge = count.map(|count| {
            div()
                .px(px(8.0))
                .rounded(px(10.0))
                .bg(rgba(p.error))
                .text_size(px(11.0))
                .line_height(px(16.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgba(p.btn_text))
                .child(count.to_string())
        });
        let title = section_title("Warnings", cx).children(badge);
        column()
            .flex_none()
            .child(title.flex().items_center().gap(px(8.0)))
            .child(
                div()
                    .mx(px(SIDE))
                    .mb(px(SIDE))
                    .border_1()
                    .border_color(rgba(p.border))
                    .rounded(cx.theme().radius)
                    .overflow_hidden()
                    .child(content),
            )
    }

    fn warning_rows(&self, warnings: Vec<Warning>, cx: &Context<Self>) -> impl IntoElement {
        let p = colors(cx);
        let head = warning_line(
            ["MESSAGE", "OBJECT", "TYPE", "AGE"].map(SharedString::from),
            [p.text_dimmed; 4],
        );
        let head = head.id("warnings-head").role(Role::Row).py(px(4.0));
        let head = head.text_size(px(11.0)).font_weight(FontWeight::MEDIUM);
        let rows = warnings.into_iter().map(|warning| {
            let Warning {
                key,
                message,
                object,
                kind,
                age,
                hint: tip,
                jump,
            } = warning;
            let colors = [
                p.text_secondary,
                p.text_accent,
                p.text_secondary,
                p.text_dimmed,
            ];
            warning_line([message, object, kind, age].map(Into::into), colors)
                .id(SharedString::from(format!("warning-{key}")))
                .test_support()
                .role(Role::Row)
                .aria_label(tip.clone())
                .py(px(6.0))
                .border_t_1()
                .border_color(rgba(p.border))
                .tooltip(hint(tip))
                .when_some(jump, |this, jump| {
                    this.tab_index(0)
                        .cursor_pointer()
                        .hover(|style| style.bg(rgba(p.hover)))
                        .focus_visible(|style| style.shadow(focus_line(p)))
                        .on_click(cx.listener(move |_, _, _, cx| {
                            cx.emit(Leave::Object(jump.clone()));
                        }))
                })
        });
        column()
            .id("warnings")
            .role(Role::Table)
            .aria_label("Warnings")
            .text_size(px(12.0))
            .child(head)
            .children(rows)
    }
}

/// How many parts of the page are above the warnings.
const PARTS_BEFORE_WARNINGS: usize = 3;

/// The bar at the top of a page, with its title.
pub fn page_toolbar(title: &'static str, cx: &App) -> Div {
    let p = colors(cx);
    row()
        .flex_none()
        .flex_wrap()
        .gap(px(12.0))
        .px(px(16.0))
        .py(px(10.0))
        .bg(rgba(p.bg_primary))
        .border_b_1()
        .border_color(rgba(p.border))
        .child(
            div()
                .id("title")
                .role(Role::Heading)
                .aria_label(title)
                .text_size(px(16.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(rgba(p.text_accent))
                .child(title),
        )
}

/// The title of a part of the page, in small capitals.
pub fn section_title(title: &str, cx: &App) -> Div {
    div()
        .flex_none()
        .mx(px(SIDE))
        .mt(px(16.0))
        .mb(px(8.0))
        .text_size(px(12.0))
        .font_weight(FontWeight::MEDIUM)
        .text_color(rgba(colors(cx).text_dimmed))
        .child(title.to_uppercase())
}

fn card(title: &'static str, cx: &App) -> Div {
    let p = colors(cx);
    column()
        .min_w_0()
        .px(px(16.0))
        .py(px(14.0))
        .bg(rgba(p.bg_main))
        .border_1()
        .border_color(rgba(p.border))
        .rounded(cx.theme().radius)
        .child(
            div()
                .mb(px(10.0))
                .text_size(px(12.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(rgba(p.text_dimmed))
                .child(title.to_uppercase()),
        )
}

fn cap_note(id: &'static str, text: &str, cx: &App) -> impl IntoElement {
    div()
        .id(id)
        .test_support()
        .role(Role::Status)
        .aria_label(text.to_string())
        .py(px(6.0))
        .text_size(px(12.5))
        .text_color(rgba(colors(cx).text_dimmed))
        .child(selectable(id, text.to_string()))
}

fn resource(label: &'static str, bars: &ResourceBars, cx: &App) -> impl IntoElement {
    let p = colors(cx);
    let total = div()
        .id("total")
        .text_size(px(12.5))
        .text_color(rgba(p.text_secondary))
        .tooltip(hint(bars.total_hint.clone()))
        .child(format!("of {}", bars.total));
    let flag = bars.overcommitted.clone().map(|risk| {
        div()
            .id("overcommitted")
            .px(px(8.0))
            .py(px(1.0))
            .border_1()
            .border_color(rgba(p.warning))
            .rounded(px(10.0))
            .text_size(px(11.5))
            .text_color(rgba(p.warning))
            .tooltip(hint(risk))
            .child(OVERCOMMITTED)
    });
    let head = resource_head(label, None, cx).child(total);
    column()
        .id(label)
        .child(head.child(div().flex_1()).children(flag))
        .child(meter(&bars.used, cx))
        .child(meter(&bars.requested, cx))
        .child(meter(&bars.limits, cx))
}

fn facts(facts: Vec<(&'static str, String)>, cx: &App) -> AnyElement {
    let p = colors(cx);
    let facts = facts.into_iter().map(|(label, value)| {
        let name = div().flex_none().text_color(rgba(p.text_secondary));
        let text = div().min_w_0().text_color(rgba(p.text_accent));
        row()
            .justify_between()
            .gap(px(12.0))
            .py(px(3.0))
            .child(name.child(label))
            .child(text.truncate().child(selectable(label, value)))
    });
    column()
        .text_size(px(13.0))
        .children(facts)
        .into_any_element()
}

/// Draws what is known, or says why it is not there.
fn loaded<T>(value: Loaded<T>, cx: &App, draw: impl FnOnce(T) -> AnyElement) -> AnyElement {
    match value {
        Loaded::Known(value) => draw(value),
        Loaded::Loading(text) => loading(text, cx).into_any_element(),
        Loaded::Unknown(text) => div()
            .text_color(rgba(colors(cx).text_dimmed))
            .child(text)
            .into_any_element(),
    }
}

/// The message, object, type and age of a warning, each in its colour.
fn warning_line(texts: [SharedString; 4], colors: [u32; 4]) -> Div {
    let widths = [0.52, 0.23, 0.12, 0.13];
    let cells = texts.into_iter().zip(colors).zip(widths);
    let cells = cells.enumerate().map(|(place, ((text, color), width))| {
        div()
            .flex_none()
            .w(relative(width))
            .px(px(6.0))
            .truncate()
            .when(place == 3, |this| this.text_right())
            .text_color(rgba(color))
            .child(text)
    });
    row().w_full().children(cells)
}

impl Render for OverviewPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let model = self.overview.read(cx).model();
        let error = model.error.clone().map(|text| {
            let error = outcome("error", false, text, cx);
            div().flex_none().px(px(16.0)).py(px(12.0)).child(error)
        });
        let view = model.capacity();
        // The chip counts these parts to find the warnings.
        let capacity = div().flex_none();
        let parts: [AnyElement; PARTS_BEFORE_WARNINGS + 1] = [
            capacity
                .children(view.map(|view| self.capacity(view, cx)))
                .into_any_element(),
            self.facts(model, cx).into_any_element(),
            self.counts(model, cx).into_any_element(),
            self.warnings(model, cx).into_any_element(),
        ];
        let page = cx.weak_entity();
        let body = column()
            .id("overview")
            .test_support()
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .children(parts);
        column()
            .id("page")
            .size_full()
            .child(self.toolbar(model, cx))
            .children(error)
            .children(model.issue_count().map(|count| self.chip(count, cx)))
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .on_prepaint(move |bounds, window, cx| {
                        let measured = page.update(cx, |page, _| {
                            let changed = page.width != bounds.size.width;
                            page.width = bounds.size.width;
                            changed
                        });
                        // It cannot be drawn again in the middle of this.
                        if measured.unwrap_or_default() {
                            window.on_next_frame(move |_, cx| {
                                let _ = page.update(cx, |_, cx| cx.notify());
                            });
                        }
                    })
                    .child(body)
                    .child(Scrollbar::vertical(&self.scroll)),
            )
    }
}
