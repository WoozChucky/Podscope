//! The dashboards of Flux and External Secrets, drawn from
//! [`podscope_core::flux_view`] and [`podscope_core::eso_view`].

use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::base::{ElementExt, TestSupportExt};
use gpui_kit::component::button::ButtonVariants;
use gpui_kit::component::scroll::Scrollbar;
use gpui_kit::component::ActiveTheme;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use podscope_core::dashboard::{Board, Card, Section};
use podscope_core::eso_view::{self, EsoDashboard, EsoMessage, EsoStatus};
use podscope_core::flux_view::{self, FluxDashboard, FluxMessage, FluxStatus};
use podscope_core::grid::GridMessage;
use podscope_core::integration_table::Source;
use podscope_core::k8s::ClusterConn;
use podscope_core::main_window::WindowMessage;
use podscope_core::object_menu::Jump;
use podscope_core::page::Page;
use podscope_integrations::eso::EsoView;
use podscope_integrations::flux::FluxView;

use crate::columns::{self, Columns};
use crate::frame::Main;
use crate::integration_list::{not_installed, notice};
use crate::overview::{columns as columns_of_cards, SIDE};
use crate::part::Part;
use crate::table;
use crate::theme::colors;
use crate::widgets::{
    button, column, dot, focus_line, hint, loading, meta, outcome, row, title, toolbar, warning,
};

#[derive(Clone)]
pub enum Model {
    Flux(Entity<Part<FluxDashboard>>),
    ExternalSecrets(Entity<Part<EsoDashboard>>),
}

/// A part of the page from top to bottom, so that only those in view are drawn.
/// Those of a section have its place among the sections.
#[derive(Clone, Copy)]
enum Line {
    Warning,
    Cards,
    Title(usize),
    Note(usize),
    Head(usize),
    Row(usize, usize),
    More(usize),
    /// So that the last table does not end at the edge of the window.
    End,
}

type Leave = Rc<dyn Fn(Jump, &mut App)>;

pub struct DashboardPage {
    main: Main,
    leave: Leave,
    model: Model,
    lines: Vec<Line>,
    /// Of each section.
    columns: Vec<Columns>,
    /// The room for the cards, which decides how many are in a row.
    width: Rc<Cell<Pixels>>,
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

impl Model {
    /// What there is to show, if the page is not about something else.
    fn board<'a>(&self, cx: &'a App) -> Option<&'a Board> {
        match self {
            Self::Flux(part) => match part.read(cx).model().status() {
                FluxStatus::Known(board) => Some(board),
                FluxStatus::Loading | FluxStatus::Failed(_) | FluxStatus::NotInstalled => None,
            },
            Self::ExternalSecrets(part) => match part.read(cx).model().status() {
                EsoStatus::Known(board) => Some(board),
                EsoStatus::Loading
                | EsoStatus::Failed
                | EsoStatus::NotInstalled
                | EsoStatus::NotAllowed
                | EsoStatus::Unused => None,
            },
        }
    }

    fn change_columns(&self, section: usize, message: GridMessage, cx: &mut App) {
        match self {
            Self::Flux(part) => part.update(cx, |part, cx| {
                part.send(FluxMessage::Grid(section, message), cx);
            }),
            Self::ExternalSecrets(part) => part.update(cx, |part, cx| {
                part.send(EsoMessage::Grid(section, message), cx);
            }),
        }
    }
}

impl DashboardPage {
    /// `leave` goes to the object of a row.
    pub fn new(
        main: Main,
        leave: impl Fn(Jump, &mut App) + 'static,
        model: Model,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut page = Self {
            main,
            leave: Rc::new(leave),
            _model: match &model {
                Model::Flux(part) => cx.observe(part, |this, _, cx| this.read(cx)),
                Model::ExternalSecrets(part) => cx.observe(part, |this, _, cx| this.read(cx)),
            },
            model,
            lines: Vec::new(),
            columns: Vec::new(),
            width: Rc::default(),
            // Rows out of view cannot have the focus.
            list: ListState::new(0, ListAlignment::Top, px(0.0)),
            focus: cx.focus_handle().tab_index(0).tab_stop(true),
        };
        page.read(cx);
        page
    }

    /// Takes the lines from the model, and stays where the user scrolled to.
    fn read(&mut self, cx: &mut Context<Self>) {
        let board = self.model.board(cx);
        self.lines = board.map(lines).unwrap_or_default();
        let sections = board.map_or(0, |board| board.sections.len());
        for section in self.columns.len()..sections {
            let model = self.model.clone();
            let send = move |message, cx: &mut App| model.change_columns(section, message, cx);
            self.columns.push(Columns::new(send, cx));
        }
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
        let line = self.lines.get(place).copied();
        let (Some(line), Some(board)) = (line, self.model.board(cx)) else {
            return div().into_any_element();
        };
        let note = |text: &Option<String>| {
            let text = text.clone().unwrap_or_default();
            div()
                .px(px(SIDE))
                .py(px(8.0))
                .text_size(px(13.0))
                .text_color(rgba(colors(cx).text_dimmed))
                .child(text)
                .into_any_element()
        };
        match line {
            Line::Warning => div()
                .px(px(SIDE))
                .pt(px(12.0))
                .child(warning(
                    "warning",
                    board.warning.clone().unwrap_or_default(),
                    cx,
                ))
                .into_any_element(),
            Line::Cards => div()
                .w_full()
                .grid()
                .grid_cols(
                    columns_of_cards(self.width.get(), 200.0, 10.0).min(board.cards.len() as u16),
                )
                .gap(px(10.0))
                .px(px(SIDE))
                .pt(px(14.0))
                .children(board.cards.iter().map(|card| self.card(card, cx)))
                .into_any_element(),
            Line::Title(section) => self.title(section, &board.sections[section], cx),
            Line::Note(section) => note(&board.sections[section].note),
            Line::More(section) => note(&board.sections[section].more),
            Line::Head(section) => {
                let columns = &self.columns[section];
                let shown = columns.layout_fitted(&board.sections[section].sheet.grid);
                table::head(cx)
                    .id(("header", section))
                    .border_t_1()
                    .children(columns.heads(&shown, |_| None, cx))
                    .into_any_element()
            }
            Line::Row(section, row) => self.row(place, section, row, board, cx),
            Line::End => div().h(px(24.0)).into_any_element(),
        }
    }

    fn title(&self, place: usize, section: &Section, cx: &Context<Self>) -> AnyElement {
        let p = colors(cx);
        let model = self.model.clone();
        let choices = move |cx: &App| {
            let section = model.board(cx).and_then(|board| board.sections.get(place));
            section.map_or_else(Vec::new, |section| section.sheet.grid.choices())
        };
        let chooser = (section.sheet.total() > 0).then(|| {
            let id = SharedString::from(format!("columns-{place}"));
            self.columns[place].chooser(id, choices)
        });
        row()
            .w_full()
            .gap(px(8.0))
            .px(px(SIDE))
            .pt(px(22.0))
            .pb(px(8.0))
            .text_size(px(14.0))
            .font_weight(FontWeight::MEDIUM)
            .text_color(rgba(p.text_primary))
            .child(section.title)
            .when(section.badge > 0, |this| {
                this.child(
                    div()
                        .px(px(8.0))
                        .rounded(px(10.0))
                        .bg(rgba(p.error))
                        .text_size(px(11.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgba(p.on_error))
                        .child(section.badge.to_string()),
                )
            })
            .child(div().flex_1())
            .children(chooser)
            .into_any_element()
    }

    fn row(
        &self,
        place: usize,
        section: usize,
        at: usize,
        board: &Board,
        cx: &Context<Self>,
    ) -> AnyElement {
        let p = colors(cx);
        let sheet = &board.sections[section].sheet;
        let Some((jump, cells)) = sheet.row(at) else {
            return div().into_any_element();
        };
        let shown = self.columns[section].layout_fitted(&sheet.grid);
        let content = shown.iter().filter_map(|shown| {
            let cell = &cells.get(shown.index)?.view;
            Some(match shown.name == "Message" {
                // It is what one is here for, so it may take some lines.
                true => {
                    let text = table::cell(cell, cx).whitespace_normal().line_clamp(3);
                    columns::place(shown, text)
                }
                false => columns::text(shown, cell, cx),
            })
        });
        let label = cells.iter().map(|cell| cell.view.text.as_str());
        let label: Vec<&str> = label.filter(|text| !text.is_empty()).collect();
        let (leave, jump) = (self.leave.clone(), jump.clone());
        row()
            .id(("line", place))
            .test_support()
            .role(Role::Row)
            .aria_label(label.join(", "))
            .items_start()
            .pl(table::START)
            .py(px(7.0))
            .border_b_1()
            .border_color(rgba(p.row_border))
            .when(at % 2 == 1, |this| this.bg(rgba(p.stripe)))
            .text_size(px(13.0))
            .tab_index(0)
            .cursor_pointer()
            .hover(|style| style.bg(rgba(p.hover)))
            .focus_visible(|style| style.shadow(focus_line(p)))
            .on_click(move |_, _, cx| leave(jump.clone(), cx))
            .children(content)
            .into_any_element()
    }

    fn card(&self, card: &Card, cx: &Context<Self>) -> impl IntoElement {
        let p = colors(cx);
        let detail = div()
            .mt(px(2.0))
            .text_size(px(12.0))
            .text_color(rgba(p.text_dimmed))
            .child(card.detail.clone());
        column()
            .id(SharedString::from(card.label))
            .test_support()
            .role(Role::Button)
            .aria_label(format!("{}: {}", card.label, card.count))
            .tab_index(0)
            .min_w_0()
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
                row()
                    .gap(px(8.0))
                    .text_size(px(22.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgba(p.text_accent))
                    .children(card.state.map(|state| dot(state, p)))
                    .child(card.count.clone()),
            )
            .child(
                div()
                    .text_size(px(12.0))
                    .text_color(rgba(p.text_secondary))
                    .child(card.label),
            )
            .child(detail)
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
            .children(self.columns.iter().map(Columns::overlay))
            .on_prepaint(self.measured())
            .into_any_element()
    }

    /// Takes over how wide the page is, which is only known when it is drawn.
    fn measured(&self) -> impl Fn(Bounds<Pixels>, &mut Window, &mut App) + 'static {
        let tables: Vec<_> = self.columns.iter().map(Columns::measured).collect();
        let (width, list) = (self.width.clone(), self.list.clone());
        move |bounds, window, cx| {
            if width.replace(bounds.size.width) != bounds.size.width {
                // The heights of the lines were for another width.
                list.remeasure();
            }
            for table in &tables {
                table(bounds, window, cx);
            }
        }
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

/// The page from top to bottom.
fn lines(board: &Board) -> Vec<Line> {
    let mut lines = Vec::new();
    lines.extend(board.warning.is_some().then_some(Line::Warning));
    lines.push(Line::Cards);
    for (place, section) in board.sections.iter().enumerate() {
        lines.push(Line::Title(place));
        lines.extend(section.note.is_some().then_some(Line::Note(place)));
        if section.sheet.total() > 0 {
            lines.push(Line::Head(place));
            lines.extend((0..section.sheet.len()).map(|row| Line::Row(place, row)));
        }
        lines.extend(section.more.is_some().then_some(Line::More(place)));
    }
    lines.push(Line::End);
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
