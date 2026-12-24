//! The navigator: the clusters and the pages of the cluster in front.

use std::ops::Range;

use gpui_kit::base::TestSupportExt;
use gpui_kit::component::scroll::Scrollbar;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use podscope_core::extensions::builtin_registry;
use podscope_core::main_window::WindowMessage as M;
use podscope_core::navigation::{nav_rows, nav_sections, NavAction, NavRow};
use podscope_core::page::Page;
use podscope_settings::{load_panel_width, save_panel_width, PanelKind};

use crate::frame::Main;
use crate::theme::colors;
use crate::widgets::{column, dot, focus_line, hint, row};

const ROW_HEIGHT: Pixels = px(29.0);

/// All rows have the same height, so that only those in view are drawn.
#[derive(Clone, PartialEq)]
enum Row {
    Title(&'static str),
    Cluster(Cluster),
    Nav(NavRow),
}

#[derive(Clone, PartialEq)]
struct Cluster {
    context: String,
    name: String,
    server: String,
    /// The class of its dot.
    state: &'static str,
    color: Option<String>,
    is_active: bool,
}

pub struct Sidebar {
    main: Main,
    rows: Vec<Row>,
    problems: Vec<String>,
    page: Option<Page>,
    scroll: UniformListScrollHandle,
    width: u16,
    /// Where the mouse and the edge were when it was taken.
    drag: Option<(Pixels, u16)>,
    _main: Subscription,
}

impl Sidebar {
    pub fn new(main: Main, cx: &mut Context<Self>) -> Self {
        let mut sidebar = Self {
            _main: cx.observe(&main, |this, _, cx| this.read(cx)),
            main,
            rows: Vec::new(),
            problems: Vec::new(),
            page: None,
            scroll: UniformListScrollHandle::new(),
            width: load_panel_width(PanelKind::Sidebar),
            drag: None,
        };
        sidebar.read(cx);
        sidebar
    }

    /// Takes what it shows from the window.
    fn read(&mut self, cx: &mut Context<Self>) {
        let main = self.main.read(cx).model();
        let states = main.cluster_states();
        let active = main.tab().map(|tab| &tab.context);
        let clusters = main.contexts.iter().map(|context| {
            let state = states.iter().find(|(name, _)| *name == context.name);
            let pref = main.prefs.get(&context.name);
            Row::Cluster(Cluster {
                context: context.name.clone(),
                name: main.cluster_name(&context.name),
                server: context.server.clone().unwrap_or_default(),
                state: state.map_or("unknown", |(_, class)| class),
                color: pref.and_then(|pref| pref.color.clone()),
                is_active: active == Some(&context.name),
            })
        });
        let sections = nav_sections(
            main.discovery(),
            main.is_discovering(),
            builtin_registry().navigation(),
        );
        let pages = nav_rows(&sections, main.expanded()).into_iter();
        let mut rows = vec![Row::Title("Clusters")];
        rows.extend(clusters);
        rows.push(Row::Title("Cluster"));
        rows.extend(pages.map(Row::Nav));
        let problems = main.problems.iter().map(|p| p.message.clone()).collect();
        let page = main.page().cloned();
        if self.rows != rows || self.problems != problems || self.page != page {
            (self.rows, self.problems, self.page) = (rows, problems, page);
            cx.notify();
        }
    }

    fn sends(
        &self,
        message: impl Fn() -> M + 'static,
    ) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
        let main = self.main.clone();
        move |_, _, cx| main.update(cx, |main, cx| main.send(message(), cx))
    }

    /// What all rows that can be clicked have in common.
    fn entry(&self, id: String, label: &str, is_active: bool, cx: &Context<Self>) -> Stateful<Div> {
        let p = colors(cx);
        row()
            .id(SharedString::from(id))
            .role(Role::TreeItem)
            .aria_label(label.to_string())
            .aria_selected(is_active)
            .tab_index(0)
            .h(ROW_HEIGHT)
            .w_full()
            .gap(px(9.0))
            .px(px(14.0))
            .text_size(px(13.5))
            .cursor_pointer()
            .hover(|style| style.bg(rgba(p.hover)))
            .focus_visible(|style| style.shadow(focus_line(p)))
            .when(is_active, |this| {
                this.bg(rgba(p.active_bg)).text_color(rgba(p.text_accent))
            })
    }

    fn cluster(&self, cluster: Cluster, cx: &Context<Self>) -> AnyElement {
        let p = colors(cx);
        let color = cluster.color.and_then(|c| Rgba::try_from(c.as_str()).ok());
        let id = format!("cluster-{}", cluster.context);
        let context = cluster.context;
        self.entry(id, &cluster.name, cluster.is_active, cx)
            .test_support()
            .when(!cluster.server.is_empty(), |this| {
                this.tooltip(hint(cluster.server))
            })
            .on_click(self.sends(move || M::OpenCluster(context.clone())))
            .child(dot(cluster.state, p))
            .child(
                div()
                    .child("⬢")
                    .when_some(color, |this, color| this.text_color(color)),
            )
            .child(div().flex_1().truncate().child(cluster.name))
            .into_any_element()
    }

    fn page(&self, index: usize, nav: NavRow, cx: &Context<Self>) -> AnyElement {
        let p = colors(cx);
        let (is_active, caret) = match &nav.action {
            NavAction::Show(page) => (self.page.as_ref() == Some(page), None),
            NavAction::Toggle { is_open: true, .. } => (false, Some("▾")),
            NavAction::Toggle { .. } => (false, Some("▸")),
            NavAction::None => (false, None),
        };
        let indent = [14.0, 30.0, 46.0][nav.depth.min(2)];
        let icon = nav.icon.map(|icon| {
            let icon = div().w(px(16.0)).text_size(px(13.0)).child(icon);
            icon.flex_none().text_center().opacity(0.85)
        });
        let id = format!("nav-{index}-{}", nav.label);
        let entry = self
            .entry(id, &nav.label, is_active, cx)
            .test_support()
            .pl(px(indent))
            .children(icon)
            .child(div().flex_1().truncate().child(nav.label))
            .children(caret.map(|caret| {
                let caret = div().text_size(px(10.0)).child(caret);
                caret.text_color(rgba(p.text_dimmed))
            }));
        match nav.action {
            NavAction::Show(page) => entry
                .on_click(self.sends(move || M::ShowPage(page.clone())))
                .into_any_element(),
            NavAction::Toggle { name, is_open } => entry
                .aria_expanded(is_open)
                .on_click(self.sends(move || M::ToggleGroup(name.clone())))
                .into_any_element(),
            NavAction::None => entry
                .italic()
                .cursor_default()
                .text_color(rgba(p.text_dimmed))
                .into_any_element(),
        }
    }

    fn rows_in(&self, range: Range<usize>, cx: &Context<Self>) -> Vec<AnyElement> {
        let p = colors(cx);
        let rows = range.filter_map(|index| Some((index, self.rows.get(index)?.clone())));
        let rows = rows.map(|(index, row)| match row {
            Row::Title(title) => self::row()
                .h(ROW_HEIGHT)
                .px(px(14.0))
                .pt(px(6.0))
                .text_size(px(11.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(rgba(p.text_dimmed))
                .child(title.to_uppercase())
                .into_any_element(),
            Row::Cluster(cluster) => self.cluster(cluster, cx),
            Row::Nav(nav) => self.page(index, nav, cx),
        });
        rows.collect()
    }

    fn resize(&mut self, width: f32, cx: &mut Context<Self>) {
        let (min, max) = PanelKind::Sidebar.bounds();
        self.width = width.round().clamp(min.into(), max.into()) as u16;
        cx.notify();
    }

    /// The edge to drag, or to move with the arrow keys.
    fn edge(&self, cx: &Context<Self>) -> impl IntoElement {
        let p = colors(cx);
        div()
            .id("sidebar-edge")
            .role(Role::Splitter)
            .aria_label("Resize the navigator")
            .absolute()
            .top_0()
            .right_0()
            .h_full()
            .w(px(5.0))
            .cursor_col_resize()
            .tab_index(0)
            .hover(|style| style.bg(rgba(p.accent)))
            .focus_visible(|style| style.bg(rgba(p.accent)))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    this.drag = Some((event.position.x, this.width));
                }),
            )
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                let by = match event.keystroke.key.as_str() {
                    "left" => -16.0,
                    "right" => 16.0,
                    _ => return,
                };
                cx.stop_propagation();
                this.resize(f32::from(this.width) + by, cx);
                save_panel_width(PanelKind::Sidebar, this.width);
            }))
    }
}

impl Render for Sidebar {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = colors(cx);
        if let Some((start, width)) = self.drag {
            // The mouse can be anywhere until the button is let go of.
            let this = cx.entity();
            window.on_mouse_event(move |event: &MouseMoveEvent, _, _, cx| {
                let width = f32::from(width) + f32::from(event.position.x - start);
                this.update(cx, |this, cx| {
                    if this.drag.is_some() {
                        this.resize(width, cx);
                    }
                });
            });
            let this = cx.entity();
            window.on_mouse_event(move |_: &MouseUpEvent, _, _, cx| {
                this.update(cx, |this, cx| {
                    if this.drag.take().is_some() {
                        save_panel_width(PanelKind::Sidebar, this.width);
                        cx.notify();
                    }
                });
            });
        }
        let problems = self.problems.iter().map(|problem| {
            let problem = div().px(px(14.0)).py(px(4.0)).child(problem.clone());
            problem.text_size(px(12.0)).text_color(rgba(p.error_text))
        });
        let rows = cx.processor(|this, range, _, cx| this.rows_in(range, cx));
        column()
            .relative()
            .flex_none()
            .w(px(self.width.into()))
            .h_full()
            .bg(rgba(p.bg_sidebar))
            .border_r_1()
            .border_color(rgba(p.border))
            .children(problems)
            .child(
                div()
                    .id("navigator")
                    .role(Role::Tree)
                    .aria_label("Navigator")
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .py(px(6.0))
                    .child(
                        uniform_list("navigator-rows", self.rows.len(), rows)
                            .track_scroll(&self.scroll)
                            .size_full(),
                    )
                    .child(Scrollbar::vertical(&self.scroll)),
            )
            .child(self.edge(cx))
    }
}
