//! Menus and buttons for the commands of the core on one object.

use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonCustomVariant, ButtonVariants};
use gpui_kit::component::menu::{DropdownMenu, PopupMenu, PopupMenuItem};
use gpui_kit::component::ActiveTheme;
use gpui_kit::*;
use podscope_core::object_menu::{tool_buttons, Command, Entry, ToolAction, ToolButton, ToolIcon};
use podscope_core::object_panel::PanelMessage;
use podscope_core::resource_table::{ResourceTable, TableMessage as M};
use podscope_core::rows::RowView;

use crate::part::Part;
use crate::theme::colors;
use crate::widgets::{icon, row};

pub type Table = Entity<Part<ResourceTable>>;

/// The object that the commands are for, and the table that runs them.
#[derive(Clone)]
pub struct Target {
    table: Table,
    group: String,
    kind: String,
    row: Rc<RowView>,
}

impl Target {
    pub fn new(table: &Table, row: RowView, cx: &App) -> Self {
        let model = table.read(cx).model();
        Self {
            table: table.clone(),
            group: model.group().to_string(),
            kind: model.kind().to_string(),
            row: Rc::new(row),
        }
    }

    pub fn entries(&self, cx: &App) -> Vec<Entry> {
        let model = self.table.read(cx).model();
        match model.has_menu() {
            true => model.panel.menu(&self.group, &self.kind, &self.row),
            false => Vec::new(),
        }
    }

    fn run(&self, command: Command, cx: &mut App) {
        let message = PanelMessage::Run {
            group: self.group.clone(),
            kind: self.kind.clone(),
            row: (*self.row).clone(),
            command,
        };
        self.table
            .update(cx, |table, cx| table.send(M::Panel(message), cx));
    }

    fn items(&self, menu: PopupMenu, items: &[(String, Command)]) -> PopupMenu {
        let add = |menu: PopupMenu, (label, command): &(String, Command)| {
            let (target, command) = (self.clone(), command.clone());
            let item = PopupMenuItem::new(label.clone());
            menu.item(item.on_click(move |_, _, cx| target.run(command.clone(), cx)))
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
        let entries = self.entries(cx).into_iter();
        entries.fold(menu, |menu, entry| match entry {
            Entry::Item(label, command) => self.items(menu, &[(label, command)]),
            Entry::Separator => menu.separator(),
            Entry::Submenu(label, items) => {
                let target = self.clone();
                menu.submenu(label, window, cx, move |menu, _, _| {
                    target.items(menu, &items)
                })
            }
        })
    }

    /// The buttons for the object.
    pub fn tool_bar(&self, cx: &App) -> impl IntoElement {
        let p = colors(cx);
        let buttons = tool_buttons(self.entries(cx), &self.kind).into_iter();
        let buttons = buttons.map(|button| match button {
            Some(button) => self.tool(button, cx),
            None => {
                let line = div().w(px(1.0)).h(px(16.0)).mx(px(5.0));
                line.bg(rgba(p.border)).into_any_element()
            }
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

    fn tool(&self, tool: ToolButton, cx: &App) -> AnyElement {
        let p = colors(cx);
        let color = match tool.icon {
            ToolIcon::Assistant => p.accent,
            ToolIcon::Named(_) => p.text_secondary,
        };
        let (hover, hover_text) = match tool.danger {
            true => (p.bg_err_tint, p.error_text),
            false => (p.hover, p.text_accent),
        };
        let look = ButtonCustomVariant::new(cx)
            .foreground(rgba(color).into())
            .hover(rgba(hover).into())
            .hover_foreground(rgba(hover_text).into())
            .active(rgba(hover).into());
        let button = Button::new(SharedString::from(format!("tool-{}", tool.label)))
            .custom(look)
            .size(px(28.0))
            .p_0()
            .accessibility_label(tool.label)
            .tooltip(tool.tip)
            .child(icon(tool.icon.strokes()));
        let target = self.clone();
        match tool.action {
            ToolAction::Run(command) => button
                .on_click(move |_, _, cx| target.run(command.clone(), cx))
                .into_any_element(),
            ToolAction::Choose(items) => button
                // The corner that says that this opens a menu.
                .child(
                    div()
                        .absolute()
                        .right(px(4.0))
                        .bottom(px(4.0))
                        .size(px(3.0))
                        .bg(cx.theme().muted_foreground),
                )
                .dropdown_menu(move |menu, _, _| target.items(menu, &items))
                .into_any_element(),
        }
    }
}
