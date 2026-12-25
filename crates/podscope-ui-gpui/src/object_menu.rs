//! Menus and buttons for the commands of the core on one object.

use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonCustomVariant, ButtonVariants};
use gpui_kit::component::menu::{DropdownMenu, PopupMenu, PopupMenuItem};
use gpui_kit::component::ActiveTheme;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use podscope_core::blocked::Blocked;
use podscope_core::integration_table::{IntegrationMessage, IntegrationTable};
use podscope_core::object_menu::{tool_buttons, Command, Entry, ToolAction, ToolButton, ToolIcon};
use podscope_core::object_panel::{ObjectPanel, PanelMessage};
use podscope_core::resource_table::{ResourceTable, TableMessage};
use podscope_core::rows::RowView;

use crate::part::Part;
use crate::theme::colors;
use crate::widgets::{icon, row, unless};

pub type Table = Entity<Part<ResourceTable>>;

/// The table that an object is in, whatever kind of table it is.
#[derive(Clone)]
pub enum Owner {
    Resources(Table),
    Integration(Entity<Part<IntegrationTable>>),
}

impl Owner {
    pub fn panel<'a>(&self, cx: &'a App) -> &'a ObjectPanel {
        match self {
            Self::Resources(table) => &table.read(cx).model().panel,
            Self::Integration(table) => &table.read(cx).model().panel,
        }
    }

    /// Group and kind of an object.
    pub fn kind(&self, row: &RowView, cx: &App) -> (String, String) {
        match self {
            Self::Resources(table) => {
                let model = table.read(cx).model();
                (model.group().to_string(), model.kind().to_string())
            }
            Self::Integration(table) => {
                let model = table.read(cx).model();
                (model.source().group().to_string(), model.kind(row))
            }
        }
    }

    pub fn facts(&self, row: &RowView, cx: &App) -> Vec<(String, String)> {
        match self {
            Self::Resources(table) => table.read(cx).model().facts(row),
            Self::Integration(table) => table.read(cx).model().facts(row),
        }
    }

    fn has_menu(&self, cx: &App) -> bool {
        match self {
            Self::Resources(table) => table.read(cx).model().has_menu(),
            Self::Integration(_) => true,
        }
    }

    pub fn send(&self, message: PanelMessage, cx: &mut App) {
        match self {
            Self::Resources(table) => {
                table.update(cx, |table, cx| table.send(TableMessage::Panel(message), cx));
            }
            Self::Integration(table) => {
                table.update(cx, |table, cx| {
                    table.send(IntegrationMessage::Panel(message), cx);
                });
            }
        }
    }

    /// Calls `changed` whenever the table does.
    pub fn observe<V: 'static>(
        &self,
        window: &mut Window,
        cx: &mut Context<V>,
        mut changed: impl FnMut(&mut V, &mut Window, &mut Context<V>) + 'static,
    ) -> Subscription {
        match self {
            Self::Resources(table) => cx.observe_in(table, window, move |this, _, window, cx| {
                changed(this, window, cx);
            }),
            Self::Integration(table) => cx.observe_in(table, window, move |this, _, window, cx| {
                changed(this, window, cx);
            }),
        }
    }
}

/// The object that the commands are for, and the table that runs them.
#[derive(Clone)]
pub struct Target {
    owner: Owner,
    group: String,
    kind: String,
    row: Rc<RowView>,
}

impl Target {
    pub fn new(owner: &Owner, row: RowView, cx: &App) -> Self {
        let (group, kind) = owner.kind(&row, cx);
        Self {
            owner: owner.clone(),
            group,
            kind,
            row: Rc::new(row),
        }
    }

    pub fn entries(&self, cx: &App) -> Vec<Entry> {
        match self.owner.has_menu(cx) {
            true => {
                let panel = self.owner.panel(cx);
                panel.menu(&self.group, &self.kind, &self.row)
            }
            false => Vec::new(),
        }
    }

    fn blocked(&self, command: &Command, cx: &App) -> Option<Blocked> {
        let panel = self.owner.panel(cx);
        panel.blocked(&self.group, &self.kind, &self.row, command)
    }

    /// Finds out what the user may do with the object, for the menu or the
    /// buttons.
    pub fn ask_access(&self, cx: &mut App) {
        let message = PanelMessage::MenuOpened {
            group: self.group.clone(),
            kind: self.kind.clone(),
            row: (*self.row).clone(),
        };
        self.owner.send(message, cx);
    }

    fn run(&self, command: Command, cx: &mut App) {
        if let Some(blocked) = self.blocked(&command, cx) {
            let status = PanelMessage::Status(Some((false, blocked.reason())));
            return self.owner.send(status, cx);
        }
        let message = PanelMessage::Run {
            group: self.group.clone(),
            kind: self.kind.clone(),
            row: (*self.row).clone(),
            command,
        };
        self.owner.send(message, cx);
    }

    /// An entry of the menu. It turns grey while the menu is open if the answer
    /// of the cluster arrives by then, and says why when it is chosen.
    fn item(&self, label: &str, command: &Command, cx: &App) -> PopupMenuItem {
        let name = match self.blocked(command, cx) {
            Some(blocked) => format!("{label}, {}", blocked.label()),
            None => label.to_string(),
        };
        let (target, command) = (self.clone(), command.clone());
        let label = SharedString::from(label.to_string());
        let draw = move |_: &mut Window, cx: &mut App| {
            let blocked = target.blocked(&command, cx);
            let dimmed = rgba(colors(cx).text_dimmed);
            row()
                .flex_1()
                .justify_between()
                .gap(px(16.0))
                .child(div().child(label.clone()))
                .when_some(blocked, |this, blocked| {
                    let why = div().flex_none().text_size(px(11.0));
                    this.text_color(dimmed).child(why.child(blocked.label()))
                })
        };
        PopupMenuItem::element(draw).accessibility_label(name)
    }

    fn items(&self, menu: PopupMenu, items: &[(String, Command)], cx: &App) -> PopupMenu {
        let add = |menu: PopupMenu, (label, command): &(String, Command)| {
            let (target, command) = (self.clone(), command.clone());
            let item = self.item(label, &command, cx);
            menu.item(item.on_click(move |_, _, cx| {
                // The menu gives the focus back first. A dialog remembers what has
                // it, for when it closes.
                let (target, command) = (target.clone(), command.clone());
                cx.defer(move |cx| target.run(command, cx));
            }))
        };
        items.iter().fold(menu, add)
    }

    /// Fills the menu of a row.
    pub fn fill(
        &self,
        menu: PopupMenu,
        window: &mut Window,
        cx: &mut Context<PopupMenu>,
    ) -> PopupMenu {
        let menu = menu.min_w(px(200.0)).max_w(px(320.0));
        let target = self.clone();
        // The table is being read right now.
        cx.defer(move |cx| target.ask_access(cx));
        let entries = self.entries(cx).into_iter();
        entries.fold(menu, |menu, entry| match entry {
            Entry::Item(label, command) => self.items(menu, &[(label, command)], cx),
            Entry::Separator => menu.separator(),
            Entry::Submenu(label, items) => {
                let target = self.clone();
                menu.submenu(label, window, cx, move |menu, _, cx| {
                    target.items(menu, &items, cx)
                })
            }
        })
    }

    /// The buttons for the object.
    pub fn tool_bar(&self, cx: &App) -> impl IntoElement {
        let buttons = tool_buttons(self.entries(cx), &self.kind).into_iter();
        tool_row(buttons.map(|button| Some(self.tool(button?, cx))), cx)
    }

    fn tool(&self, tool: ToolButton, cx: &App) -> AnyElement {
        let button = tool_button(tool.icon, tool.label, tool.tip, tool.danger, cx);
        let target = self.clone();
        match tool.action {
            ToolAction::Run(command) => {
                let blocked = self.blocked(&command, cx).map(|blocked| blocked.reason());
                unless(button, blocked)
                    .on_click(move |_, _, cx| target.run(command.clone(), cx))
                    .into_any_element()
            }
            ToolAction::Choose(items) => button
                .child(more_mark(cx))
                .dropdown_menu(move |menu, _, cx| target.items(menu, &items, cx))
                .into_any_element(),
        }
    }
}

/// The buttons in the header of details, with `None` for a gap.
pub fn tool_row(buttons: impl IntoIterator<Item = Option<AnyElement>>, cx: &App) -> Stateful<Div> {
    let p = colors(cx);
    let buttons = buttons.into_iter().map(|button| {
        button.unwrap_or_else(|| {
            let line = div().w(px(1.0)).h(px(16.0)).mx(px(5.0));
            line.bg(rgba(p.border)).into_any_element()
        })
    });
    row()
        .id("tools")
        .role(Role::Toolbar)
        .aria_label("Actions")
        .flex_wrap()
        .gap(px(2.0))
        .ml(px(-5.0))
        .children(buttons)
}

/// A button for [`tool_row`], which still has to do something.
pub fn tool_button(
    symbol: ToolIcon,
    label: impl Into<SharedString>,
    tip: impl Into<SharedString>,
    danger: bool,
    cx: &App,
) -> Button {
    let p = colors(cx);
    let label = label.into();
    let color = match symbol {
        ToolIcon::Assistant => p.accent,
        ToolIcon::Named(_) => p.text_secondary,
    };
    let (hover, hover_text) = match danger {
        true => (p.bg_err_tint, p.error_text),
        false => (p.hover, p.text_accent),
    };
    let look = ButtonCustomVariant::new(cx)
        .foreground(rgba(color).into())
        .hover(rgba(hover).into())
        .hover_foreground(rgba(hover_text).into())
        .active(rgba(hover).into());
    Button::new(SharedString::from(format!("tool-{label}")))
        .custom(look)
        .size(px(28.0))
        .p_0()
        .accessibility_label(label)
        .tooltip(tip)
        .child(icon(symbol.strokes()))
}

/// The corner of a tool that says that it opens a menu.
pub fn more_mark(cx: &App) -> impl IntoElement {
    div()
        .absolute()
        .right(px(4.0))
        .bottom(px(4.0))
        .size(px(3.0))
        .bg(cx.theme().muted_foreground)
}
