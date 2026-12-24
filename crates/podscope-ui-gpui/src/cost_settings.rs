//! The dialog with the source and the prices of the costs.

use std::rc::Rc;

use gpui_kit::base::TestSupportExt;
use gpui_kit::component::button::ButtonVariants;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{DropdownMenu, PopupMenu, PopupMenuItem};
use gpui_kit::component::{Disableable, Sizable};
use gpui_kit::*;
use podscope_core::cost_page::{
    CostMessage as M, Rate, SettingsForm, COST_SETTINGS, NODE_PRICES_HINT, PRICES_HINT,
    PRICES_LABEL, SETTINGS_SCOPE, SOURCE_LABEL,
};
use podscope_core::cost_view::{provider_label, PROVIDERS};

use crate::cost_page::Cost;
use crate::dialogs::{cancel_button, text, Modal};
use crate::theme::colors;
use crate::widgets::{button, column, selectable};

pub struct SettingsDialog {
    cost: Cost,
    fields: Vec<(Rate, Entity<InputState>)>,
    _subscriptions: Vec<Subscription>,
}

impl SettingsDialog {
    pub fn new(cost: Cost, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let form = cost.read(cx).model().settings.clone();
        let mut subscriptions = vec![cx.observe(&cost, |_, _, cx| cx.notify())];
        let fields = Rate::ALL.map(|rate| {
            let saved = form.as_ref().map(|form| form.text(rate).to_string());
            let field = cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(rate.default_text())
                    .default_value(saved.unwrap_or_default())
            });
            let changed = cx.subscribe(&field, move |this, field, event, cx| match event {
                InputEvent::Change => {
                    let text = field.read(cx).value().to_string();
                    this.send(M::Rate(rate, text), cx);
                }
                InputEvent::PressEnter { .. } => this.send(M::SaveSettings, cx),
                InputEvent::Focus | InputEvent::Blur => {}
            });
            subscriptions.push(changed);
            (rate, field)
        });
        Self {
            cost,
            fields: fields.into(),
            _subscriptions: subscriptions,
        }
    }

    fn send(&self, message: M, cx: &mut Context<Self>) {
        self.cost.update(cx, |cost, cx| cost.send(message, cx));
    }

    /// A button that opens the sources to choose from.
    fn providers(&self, form: &SettingsForm) -> impl IntoElement {
        let (cost, chosen) = (self.cost.clone(), form.provider);
        let label = provider_label(chosen).to_string();
        button("provider", format!("{label} ▾"))
            .outline()
            .accessibility_label(format!("{SOURCE_LABEL}: {label}"))
            .dropdown_menu(move |menu, _, _| {
                let items = PROVIDERS.into_iter().map(|(id, label, _)| {
                    let cost = cost.clone();
                    let item = PopupMenuItem::new(label).checked(id == chosen);
                    item.on_click(move |_, _, cx| {
                        let message = M::Provider(id.to_string());
                        cost.update(cx, |cost, cx| cost.send(message, cx));
                    })
                });
                items.fold(menu, PopupMenu::item)
            })
    }

    fn field(
        &self,
        rate: Rate,
        field: &Entity<InputState>,
        form: &SettingsForm,
        cx: &App,
    ) -> impl IntoElement {
        let error = form.error(rate).map(|error| {
            div()
                .id("problem")
                .test_support()
                .role(Role::Alert)
                .aria_label(error.clone())
                .mt(px(4.0))
                .text_size(px(11.5))
                .text_color(rgba(colors(cx).error_text))
                .child(error)
        });
        column()
            .id(rate.label())
            .min_w_0()
            .child(caption(rate.label(), cx))
            .child(Input::new(field).small().aria_label(rate.label()))
            .children(error)
    }
}

fn caption(text: &'static str, cx: &App) -> Div {
    div()
        .mb(px(4.0))
        .text_size(px(12.0))
        .text_color(rgba(colors(cx).text_secondary))
        .child(text)
}

fn remark(cx: &App) -> Div {
    div()
        .mt(px(4.0))
        .text_size(px(11.5))
        .line_height(relative(1.45))
        .text_color(rgba(colors(cx).text_dimmed))
}

/// How to set the prices of nodes. What is code can be copied from it.
fn node_prices(form: &SettingsForm, cx: &App) -> impl IntoElement {
    let code = HighlightStyle {
        color: Some(rgba(colors(cx).text_primary).into()),
        ..HighlightStyle::default()
    };
    let mut hint = String::new();
    let mut highlights = Vec::new();
    for (part, is_code) in NODE_PRICES_HINT {
        let start = hint.len();
        hint.push_str(part);
        if is_code {
            highlights.push((start..hint.len(), code));
        }
    }
    hint.push_str(&form.node_prices().unwrap_or_default());
    selectable("node-prices", hint).highlights(highlights)
}

impl Render for SettingsDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // The page takes the dialog away when it closes.
        let Some(form) = self.cost.read(cx).model().settings.clone() else {
            return div().into_any_element();
        };
        let fields = div().grid().grid_cols(2).gap_x(px(14.0)).gap_y(px(10.0));
        let fields = fields.children(
            self.fields
                .iter()
                .map(|(rate, field)| self.field(*rate, field, &form, cx)),
        );
        let body = column()
            .id("settings-body")
            // Leaves room for the title and the buttons.
            .max_h(window.viewport_size().height - px(150.0))
            .overflow_y_scroll()
            .child(text(SETTINGS_SCOPE, cx))
            .child(caption(SOURCE_LABEL, cx).mt(px(14.0)))
            .child(div().flex().child(self.providers(&form)))
            .child(remark(cx).child(form.hint()))
            .child(caption(PRICES_LABEL, cx).mt(px(14.0)).mb(px(6.0)))
            .child(fields)
            .child(remark(cx).child(PRICES_HINT))
            .child(remark(cx).child(node_prices(&form, cx)));
        let sends = |message: fn() -> M| {
            let cost = self.cost.clone();
            move |cx: &mut App| cost.update(cx, |cost, cx| cost.send(message(), cx))
        };
        let (cancel, save) = (
            Rc::new(sends(|| M::CloseSettings)),
            sends(|| M::SaveSettings),
        );
        let save = button("save", "Save")
            .primary()
            .disabled(!form.can_save())
            .on_click(move |_, _, cx| save(cx));
        let cancel: Rc<dyn Fn(&mut App)> = cancel;
        let buttons = vec![cancel_button(&cancel), save.into_any_element()];
        let modal = Modal {
            id: "cost-settings",
            title: COST_SETTINGS.into(),
            width: 560.0,
            cancel,
            focus: None,
        };
        modal.draw(body, buttons, window, cx)
    }
}
