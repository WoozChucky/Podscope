//! The dashboards of Flux and External Secrets, drawn from
//! [`podscope_core::flux_view`] and [`podscope_core::eso_view`].

use std::rc::Rc;

use gpui_kit::base::TestSupportExt;
use gpui_kit::component::button::ButtonVariants;
use gpui_kit::component::scroll::Scrollbar;
use gpui_kit::component::ActiveTheme;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use podscope_core::eso_view::{self, EsoDashboard, EsoStatus};
use podscope_core::flux_view::{self, FluxDashboard, FluxStatus};
use podscope_core::integration_table::Source;
use podscope_core::k8s::ClusterConn;
use podscope_core::main_window::WindowMessage;
use podscope_core::page::Page;
use podscope_core::rows::{format_age, CellView};
use podscope_integrations::eso::{dashboard::Dashboard, EsoView};
use podscope_integrations::flux::{FluxSnapshot, FluxView};

use crate::frame::Main;
use crate::integration_list::{not_installed, notice};
use crate::part::Part;
use crate::table::{self, Columns};
use crate::theme::colors;
use crate::widgets::{
    button, column, focus_line, hint, loading, meta, outcome, row, title, toolbar, warning,
};

#[derive(Clone)]
pub enum Model {
    Flux(Entity<Part<FluxDashboard>>),
    ExternalSecrets(Entity<Part<EsoDashboard>>),
}

/// A number that leads to a page.
struct Card {
    count: String,
    label: &'static str,
    /// What the number is made of.
    detail: Option<String>,
    page: Page,
}

/// A part of the page from top to bottom, so that only those in view are drawn.
enum Line {
    Warning(String),
    /// A heading, with the number of things to look at.
    Title(&'static str, usize),
    Cards(Rc<Vec<Card>>),
    Note(String),
    Head(Rc<Columns>),
    /// A row of the table above it, and the page it leads to.
    Row(Rc<Columns>, Vec<CellView>, Option<Page>),
}

pub struct DashboardPage {
    main: Main,
    model: Model,
    lines: Vec<Line>,
    list: ListState,
    focus: FocusHandle,
    _model: Subscription,
}

pub fn flux(conn: ClusterConn, cx: &mut App) -> Model {
    let model = FluxDashboard::new(conn);
    Model::Flux(cx.new(|cx| Part::new(model, |_, (), _| {}, cx)))
}

pub fn external_secrets(conn: ClusterConn, cx: &mut App) -> Model {
    let model = EsoDashboard::new(conn);
    Model::ExternalSecrets(cx.new(|cx| Part::new(model, |_, (), _| {}, cx)))
}

impl DashboardPage {
    pub fn new(main: Main, model: Model, cx: &mut Context<Self>) -> Self {
        let mut page = Self {
            main,
            _model: match &model {
                Model::Flux(part) => cx.observe(part, |this, _, cx| this.read(cx)),
                Model::ExternalSecrets(part) => cx.observe(part, |this, _, cx| this.read(cx)),
            },
            model,
            lines: Vec::new(),
            // Rows out of view cannot have the focus.
            list: ListState::new(0, ListAlignment::Top, px(0.0)),
            focus: cx.focus_handle().tab_index(0).tab_stop(true),
        };
        page.read(cx);
        page
    }

    /// Takes the lines from the model, and stays where the user scrolled to.
    fn read(&mut self, cx: &mut Context<Self>) {
        self.lines = match &self.model {
            Model::Flux(part) => match part.read(cx).model().status() {
                FluxStatus::Known(snapshot) => flux_lines(snapshot),
                FluxStatus::Loading | FluxStatus::Failed(_) | FluxStatus::NotInstalled => {
                    Vec::new()
                }
            },
            Model::ExternalSecrets(part) => match part.read(cx).model().status() {
                EsoStatus::Known(dashboard) => eso_lines(dashboard),
                EsoStatus::Loading
                | EsoStatus::Failed
                | EsoStatus::NotInstalled
                | EsoStatus::NotAllowed
                | EsoStatus::Unused => Vec::new(),
            },
        };
        let top = self.list.logical_scroll_top();
        self.list.reset(self.lines.len());
        self.list.scroll_to(top);
        cx.notify();
    }

    fn opens(&self, page: &Page) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
        let (main, page) = (self.main.clone(), page.clone());
        move |_, _, cx| {
            let message = WindowMessage::ShowPage(page.clone());
            main.update(cx, |main, cx| main.send(message, cx));
        }
    }

    fn line(&self, place: usize, cx: &Context<Self>) -> AnyElement {
        let p = colors(cx);
        let Some(line) = self.lines.get(place) else {
            return div().into_any_element();
        };
        match line {
            Line::Warning(text) => div()
                .px(px(16.0))
                .pt(px(12.0))
                .child(warning("warning", text.clone(), cx))
                .into_any_element(),
            Line::Title(text, count) => row()
                .gap(px(8.0))
                .px(px(16.0))
                .pt(px(16.0))
                .pb(px(8.0))
                .text_size(px(12.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(rgba(p.text_dimmed))
                .child(text.to_uppercase())
                .when(*count > 0, |this| {
                    this.child(
                        div()
                            .px(px(8.0))
                            .rounded(px(10.0))
                            .bg(rgba(p.error))
                            .text_size(px(11.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgba(p.on_error))
                            .child(count.to_string()),
                    )
                })
                .into_any_element(),
            Line::Cards(cards) => row()
                .items_stretch()
                .flex_wrap()
                .gap(px(10.0))
                .px(px(16.0))
                .py(px(8.0))
                .children(cards.iter().map(|card| self.card(card, cx)))
                .into_any_element(),
            Line::Note(text) => div()
                .px(px(16.0))
                .pb(px(8.0))
                .text_size(px(13.0))
                .text_color(rgba(p.text_dimmed))
                .child(text.clone())
                .into_any_element(),
            Line::Head(columns) => table::head(cx).children(columns.heads()).into_any_element(),
            Line::Row(columns, cells, page) => {
                let cells = cells.iter().map(|cell| {
                    let text = table::cell(cell, cx);
                    text.whitespace_normal()
                });
                row()
                    .id(("line", place))
                    .test_support()
                    .role(Role::Row)
                    .items_start()
                    .py(px(7.0))
                    .border_b_1()
                    .border_color(rgba(p.row_border))
                    .text_size(px(13.0))
                    .hover(|style| style.bg(rgba(p.hover)))
                    .when_some(page.as_ref(), |this, page| {
                        this.tab_index(0)
                            .cursor_pointer()
                            .focus_visible(|style| style.shadow(focus_line(p)))
                            .on_click(self.opens(page))
                    })
                    .children(columns.cells(cells))
                    .into_any_element()
            }
        }
    }

    fn card(&self, card: &Card, cx: &Context<Self>) -> impl IntoElement {
        let p = colors(cx);
        let detail = card.detail.clone().map(|detail| {
            let detail = div().mt(px(2.0)).child(detail);
            detail.text_size(px(12.0)).text_color(rgba(p.text_dimmed))
        });
        column()
            .id(SharedString::from(card.label))
            .test_support()
            .role(Role::Button)
            .aria_label(format!("{}: {}", card.label, card.count))
            .tab_index(0)
            .flex_1()
            .min_w(px(200.0))
            .max_w(px(320.0))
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
            .tooltip(hint(format!("Open {}", card.page.title())))
            .on_click(self.opens(&card.page))
            .child(
                div()
                    .text_size(px(22.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgba(p.text_accent))
                    .child(card.count.clone()),
            )
            .child(
                div()
                    .text_size(px(12.0))
                    .text_color(rgba(p.text_secondary))
                    .child(card.label),
            )
            .children(detail)
    }

    /// The lines, which the keys scroll wherever the focus is among them.
    fn all_lines(&self, cx: &Context<Self>) -> AnyElement {
        let lines = list(
            self.list.clone(),
            cx.processor(|this, place, _, cx| this.line(place, cx)),
        );
        div()
            .id("lines")
            .test_support()
            .relative()
            .flex_1()
            .min_h_0()
            .track_focus(&self.focus)
            .focus_visible(|style| style.shadow(focus_line(colors(cx))))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                if event.keystroke.modifiers.modified() {
                    return;
                }
                let shown = this.list.viewport_bounds().size.height;
                let by = match event.keystroke.key.as_str() {
                    "up" => px(-40.0),
                    "down" => px(40.0),
                    "pageup" => shown * -0.9,
                    "pagedown" => shown * 0.9,
                    "home" => {
                        this.list.scroll_to(ListOffset::default());
                        px(0.0)
                    }
                    "end" => {
                        this.list.scroll_to_end();
                        px(0.0)
                    }
                    _ => return,
                };
                this.list.scroll_by(by);
                cx.stop_propagation();
                cx.notify();
            }))
            .child(lines.size_full())
            .child(Scrollbar::vertical(&self.list))
            .into_any_element()
    }

    fn flux(&self, model: &FluxDashboard, cx: &Context<Self>) -> Vec<AnyElement> {
        let bar = toolbar(cx).child(title(flux_view::TITLE, cx));
        let content = match model.status() {
            FluxStatus::Known(_) => {
                let bar = bar.child(meta(flux_view::SUBTITLE, cx));
                return vec![bar.into_any_element(), self.all_lines(cx)];
            }
            FluxStatus::Loading => loading(flux_view::LOADING, cx).into_any_element(),
            FluxStatus::NotInstalled => not_installed(Source::Flux(FluxView::Dashboard), cx),
            FluxStatus::Failed(text) => {
                let bands = table::bands(vec![outcome("error", false, text, cx)]);
                div().children(bands).into_any_element()
            }
        };
        vec![bar.into_any_element(), content]
    }

    fn external_secrets(&self, model: &EsoDashboard, cx: &Context<Self>) -> Vec<AnyElement> {
        let source = Source::ExternalSecrets(EsoView::Dashboard);
        let stale = model.stale_text().map(|text| meta(text, cx));
        let bar = toolbar(cx).child(title(source.title(), cx));
        let mut page = vec![bar.children(stale).into_any_element()];
        let error = model.error.clone();
        let error = error.map(|text| outcome("error", false, text, cx));
        let bands = table::bands(error.into_iter().collect());
        page.extend(bands.map(IntoElement::into_any_element));
        page.push(match model.status() {
            EsoStatus::Known(_) => self.all_lines(cx),
            EsoStatus::Loading => loading(eso_view::LOADING, cx).into_any_element(),
            EsoStatus::Failed => table::nothing(eso_view::ICON, eso_view::NOT_LOADED.into(), cx),
            EsoStatus::NotInstalled => not_installed(source, cx),
            EsoStatus::NotAllowed => notice(
                eso_view::ICON,
                eso_view::NOT_ALLOWED,
                eso_view::NOT_ALLOWED_HINT,
                cx,
            )
            .into_any_element(),
            EsoStatus::Unused => notice(
                eso_view::ICON,
                eso_view::NOTHING_CREATED,
                eso_view::NOTHING_CREATED_HINT,
                cx,
            )
            .child(
                button("guide", eso_view::OPEN_GUIDE)
                    .link()
                    .on_click(|_, _, cx| cx.open_url(eso_view::GETTING_STARTED)),
            )
            .into_any_element(),
        });
        page
    }
}

fn cell(text: impl Into<String>, class: &'static str) -> CellView {
    CellView {
        text: text.into(),
        class,
        dot: None,
    }
}

/// A cell that says whether an event is a warning.
fn event(text: &str, is_warning: bool) -> CellView {
    CellView {
        dot: Some(if is_warning { "warning" } else { "ok" }),
        ..cell(text, "")
    }
}

/// Adds a table to the lines.
fn add_table(
    lines: &mut Vec<Line>,
    names: &'static [&'static str],
    rows: Vec<(Vec<CellView>, Option<Page>)>,
) {
    let texts = rows
        .iter()
        .map(|(cells, _)| cells.iter().map(|cell| cell.text.as_str()));
    let columns = Rc::new(Columns::fit(&[], names, texts));
    lines.push(Line::Head(columns.clone()));
    let rows = rows.into_iter();
    lines.extend(rows.map(|(cells, page)| Line::Row(columns.clone(), cells, page)));
}

fn flux_lines(snapshot: &FluxSnapshot) -> Vec<Line> {
    let mut lines = Vec::new();
    let banner = flux_view::attention_banner(snapshot.attention.len());
    lines.extend(banner.map(Line::Warning));
    lines.push(Line::Title("Overview", 0));
    let cards = flux_view::cards(snapshot).map(|card| Card {
        count: card.count,
        label: card.label,
        detail: None,
        page: Page::Flux(card.view),
    });
    lines.push(Line::Cards(Rc::new(cards.into())));

    lines.push(Line::Title("Needs attention", 0));
    if snapshot.attention.is_empty() {
        lines.push(Line::Note(flux_view::NO_ATTENTION.into()));
    } else {
        let rows = snapshot.attention.iter().map(|object| {
            let cells = vec![
                cell(&object.kind, ""),
                cell(&object.namespace, "dim"),
                cell(&object.name, ""),
                cell(&object.message, "dim"),
            ];
            (cells, None)
        });
        add_table(&mut lines, &flux_view::ATTENTION_COLUMNS, rows.collect());
    }

    lines.push(Line::Title("Recent activity", 0));
    if snapshot.activity.is_empty() {
        lines.push(Line::Note(flux_view::NO_ACTIVITY.into()));
    } else {
        let rows = snapshot.activity.iter().map(|activity| {
            let cells = vec![
                cell(&activity.age, "dim"),
                event(flux_view::event_type(activity), activity.warning),
                cell(&activity.object, "dim mono"),
                cell(&activity.message, "dim"),
            ];
            (cells, None)
        });
        add_table(&mut lines, &flux_view::ACTIVITY_COLUMNS, rows.collect());
    }
    lines
}

fn eso_lines(dashboard: &Dashboard) -> Vec<Line> {
    let mut lines = Vec::new();
    lines.extend(dashboard.incomplete.clone().map(Line::Warning));
    let cards = dashboard.figures.iter().map(|figure| {
        let (count, detail) = eso_view::figure_text(figure);
        Card {
            count,
            label: figure.title,
            detail: Some(detail),
            page: Page::ExternalSecrets(figure.view),
        }
    });
    lines.push(Line::Cards(Rc::new(cards.collect())));
    let leads_to = |view| Some(Page::ExternalSecrets(view));

    lines.push(Line::Title("Needs attention", dashboard.attention.len()));
    if let Some(text) = eso_view::attention_note(dashboard) {
        lines.push(Line::Note(text));
    } else {
        let rows = dashboard.attention.iter().map(|object| {
            let cells = vec![
                object.status.clone(),
                cell(object.kind, ""),
                cell(&object.namespace, "dim"),
                cell(&object.name, ""),
                cell(&object.message, "dim"),
            ];
            (cells, leads_to(EsoView::of_kind(object.kind)))
        });
        add_table(&mut lines, &eso_view::ATTENTION_COLUMNS, rows.collect());
    }

    lines.push(Line::Title("Stores", 0));
    if let Some(text) = eso_view::stores_note(dashboard) {
        lines.push(Line::Note(text));
    } else if let Ok(stores) = &dashboard.stores {
        let rows = stores.iter().map(|row| {
            let cells = vec![
                row.status.clone(),
                cell(row.store.kind, ""),
                cell(&row.store.namespace, "dim"),
                cell(&row.store.name, ""),
                cell(&row.provider, "dim"),
                cell(eso_view::used_by_text(row.used_by), ""),
            ];
            (cells, leads_to(EsoView::SecretStores))
        });
        add_table(&mut lines, &eso_view::STORE_COLUMNS, rows.collect());
    }

    lines.push(Line::Title("Recent operator events", 0));
    if let Some(text) = eso_view::activity_note(dashboard) {
        lines.push(Line::Note(text));
    } else if let Ok(events) = &dashboard.activity {
        let rows = eso_view::shown_events(events).iter().map(|activity| {
            let cells = vec![
                event(&activity.reason, activity.warning),
                cell(format!("{}/{}", activity.kind, activity.name), ""),
                cell(&activity.namespace, "dim"),
                cell(activity.count.to_string(), ""),
                cell(format_age(activity.last_seen), "dim"),
                cell(&activity.message, "dim"),
            ];
            (cells, leads_to(EsoView::of_kind(&activity.kind)))
        });
        add_table(&mut lines, &eso_view::EVENT_COLUMNS, rows.collect());
        lines.extend(eso_view::hidden_events_text(events.len()).map(Line::Note));
    }

    lines.push(Line::Title("Managed Kubernetes Secrets", 0));
    lines.push(Line::Note(eso_view::managed_secrets_note(dashboard)));
    let secrets = dashboard.managed_secrets.as_ref().ok();
    if let Some(secrets) = secrets.filter(|secrets| !secrets.is_empty()) {
        let rows = secrets.iter().map(|secret| {
            let cells = vec![
                cell(eso_view::used_text(secret.used), ""),
                cell(&secret.namespace, "dim"),
                cell(&secret.name, ""),
                cell(secret.external_secrets.join(", "), "dim"),
            ];
            (cells, leads_to(EsoView::ExternalSecrets))
        });
        add_table(&mut lines, &eso_view::SECRET_COLUMNS, rows.collect());
    }
    lines
}

impl Render for DashboardPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let parts = match &self.model {
            Model::Flux(part) => self.flux(part.read(cx).model(), cx),
            Model::ExternalSecrets(part) => self.external_secrets(part.read(cx).model(), cx),
        };
        column().id("page").size_full().children(parts)
    }
}
