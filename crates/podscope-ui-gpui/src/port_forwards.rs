//! The page with the port forwards of all clusters, drawn from
//! [`podscope_core::port_forward_view`].

use std::ops::Range;
use std::rc::Rc;

use gpui_kit::component::button::ButtonVariants;
use gpui_kit::component::menu::PopupMenuItem;
use gpui_kit::*;
use podscope_core::clipboard::copy;
use podscope_core::grid::{Cell, Shown};
use podscope_core::k8s::ClusterConn;
use podscope_core::page::Page;
use podscope_core::port_forward_view::{
    ForwardCommand, ForwardsMessage as M, ForwardsRequest, PortForwards, ADD_HINT,
    NOTHING_FORWARDED, NOTHING_FORWARDED_HINT, STOP_COLUMN, STOP_HINT,
};
use podscope_kube::portforward::ForwardInfo;

use crate::columns;
use crate::dialogs::{self, FocusBefore, ForwardFields};
use crate::integration_list::notice;
use crate::part::Part;
use crate::table::{self, Rows};
use crate::widgets::{button, column, meta, outcome, title, toolbar};

pub type Forwards = Entity<Part<PortForwards>>;

pub struct ForwardsPage {
    forwards: Forwards,
    rows: Rows,
    before_dialog: FocusBefore,
    _forwards: Subscription,
}

/// The forwards, with work that ends with the page.
pub fn open(conn: ClusterConn, namespaces: Vec<String>, cx: &mut App) -> Forwards {
    let on_request = |page: &mut Part<PortForwards>, request, cx: &mut Context<_>| match request {
        ForwardsRequest::OpenUrl(url) => cx.open_url(&url),
        ForwardsRequest::Copy(text) => {
            if let Err(e) = copy(text, false) {
                page.send(M::Status(Some((false, e))), cx);
            }
        }
    };
    cx.new(|cx| Part::new(PortForwards::new(conn, namespaces), on_request, cx))
}

impl ForwardsPage {
    pub fn new(forwards: Forwards, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let sent = forwards.clone();
        let send = move |message, cx: &mut App| {
            sent.update(cx, |page, cx| page.send(M::Grid(message), cx));
        };
        Self {
            _forwards: cx.observe_in(&forwards, window, |this, forwards, window, cx| {
                let is_adding = forwards.read(cx).model().adding;
                this.before_dialog.follow(is_adding, window, cx);
                cx.notify();
            }),
            forwards,
            rows: Rows::new(send, cx),
            before_dialog: FocusBefore::default(),
        }
    }

    pub fn send(&self, message: M, cx: &mut Context<Self>) {
        self.forwards.update(cx, |page, cx| page.send(message, cx));
    }

    fn visible_rows(&self, places: Range<usize>, cx: &Context<Self>) -> Vec<AnyElement> {
        let sheet = self.forwards.read(cx).model().sheet();
        let shown = self.rows.columns.layout(&sheet.grid, px(0.0));
        let rows = places.filter_map(|place| {
            let (forward, cells) = sheet.row(place)?;
            Some(self.row(place, &shown, forward, cells, cx))
        });
        rows.collect()
    }

    fn row(
        &self,
        place: usize,
        shown: &[Shown],
        forward: &ForwardInfo,
        cells: &[Cell],
        cx: &Context<Self>,
    ) -> AnyElement {
        let stop = || {
            let stopped = forward.clone();
            button("stop", ForwardCommand::Stop.label())
                .danger()
                .outline()
                .tooltip(STOP_HINT)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.send(M::Run(stopped.clone(), ForwardCommand::Stop), cx);
                }))
        };
        let cells = shown.iter().filter_map(|shown| {
            Some(match shown.name == STOP_COLUMN {
                true => columns::place(shown, div().child(stop())),
                false => columns::text(shown, &cells.get(shown.index)?.view, cx),
            })
        });
        let (page, target) = (self.forwards.clone(), forward.clone());
        let line = self
            .rows
            .line(row_id(forward), forward.pod.clone(), place, false, cx)
            .on_key_down(cx.listener(move |this, event, window, cx| {
                this.walk(place, event, window, cx);
            }))
            .children(cells);
        self.rows
            .with_menu(line, place, move |menu, _, _| {
                let commands = ForwardCommand::MENU.into_iter();
                commands.fold(menu, |menu, command| {
                    let Some(command) = command else {
                        return menu.separator();
                    };
                    let (page, target) = (page.clone(), target.clone());
                    let item = PopupMenuItem::new(command.label());
                    menu.item(item.on_click(move |_, _, cx| {
                        let message = M::Run(target.clone(), command);
                        page.update(cx, |page, cx| page.send(message, cx));
                    }))
                })
            })
            .into_any_element()
    }

    /// Goes to another row with the keys.
    fn walk(
        &mut self,
        place: usize,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let sheet = self.forwards.read(cx).model().sheet();
        let next = self.rows.next(event, place, sheet.len());
        if let Some((next, (row, _))) = next.and_then(|next| Some((next, sheet.row(next)?))) {
            let id = row_id(row);
            self.rows.go_to(next, id, window, cx);
            cx.stop_propagation();
            cx.notify();
        }
    }

    fn form(&self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let model = self.forwards.read(cx).model();
        if !model.adding {
            return None;
        }
        let initial = ForwardFields {
            namespace: model.first_namespace(),
            ..ForwardFields::default()
        };
        let sends = |cx: &mut App, page: &Forwards, message| {
            page.update(cx, |page, cx| page.send(message, cx));
        };
        let page = self.forwards.clone();
        let start = move |request, cx: &mut App| sends(cx, &page, M::Start(request));
        let page = self.forwards.clone();
        let cancel = Rc::new(move |cx: &mut App| sends(cx, &page, M::CloseForm));
        Some(dialogs::port_forward(initial, start, cancel, window, cx))
    }
}

fn row_id(forward: &ForwardInfo) -> SharedString {
    format!("forward-{}", forward.id).into()
}

impl Render for ForwardsPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let model = self.forwards.read(cx).model();
        let name = Page::PortForwards.title();
        let page = self.forwards.clone();
        let choices = move |cx: &App| page.read(cx).model().sheet().grid.choices();
        let bar = toolbar(cx)
            .child(title(name.clone(), cx))
            .child(meta(model.count_text(), cx))
            .child(div().flex_1())
            .child(self.rows.columns.chooser("columns", choices))
            .child(
                button("add", "+ Add")
                    .primary()
                    .tooltip(ADD_HINT)
                    .on_click(cx.listener(|this, _, _, cx| this.send(M::OpenForm, cx))),
            );
        let status = model.status.clone();
        let status = status.map(|(ok, text)| outcome("status", ok, text, cx));
        let count = model.sheet().len();
        let content = match count {
            0 => notice("⇆", NOTHING_FORWARDED, NOTHING_FORWARDED_HINT, cx).into_any_element(),
            _ => {
                let rows = cx.processor(|this, range, _, cx| this.visible_rows(range, cx));
                let list = uniform_list("rows", count, rows);
                let shown = self.rows.columns.layout(&model.sheet().grid, px(0.0));
                let heads = self.rows.columns.heads(&shown, |_| None, cx);
                let head = table::head(cx).children(heads);
                let width = columns::width(&shown);
                let table = self.rows.draw(name, width, head, count, list, None);
                table.into_any_element()
            }
        };
        column()
            .id("page")
            .relative()
            .size_full()
            .child(bar)
            .children(table::bands(status.into_iter().collect()))
            .child(content)
            .children(self.form(window, cx))
    }
}
