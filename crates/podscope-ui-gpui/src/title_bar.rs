//! The title bar: search, hotbar, the tabs of the clusters and what changes the
//! whole window.

use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::base::{ElementExt, TestSupportExt};
use gpui_kit::component::button::{Button, ButtonCustomVariant, ButtonVariants};
use gpui_kit::component::menu::ContextMenuExt;
use gpui_kit::component::{ActiveTheme, Disableable, IconName as KitIcon, Sizable, TitleBar};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use podscope_core::main_window::WindowMessage as W;
use podscope_core::navigation::{
    ask_ai_tip, split_tip, TabView, ASK_AI, CLOSE_CLUSTER_TAB, NEW_WINDOW_TIP,
};
use podscope_core::object_menu::{IconName, ToolIcon};
use podscope_core::palette::{toggle_theme_label, SEARCH, SEARCH_KEY, SEARCH_TIP};
use podscope_core::workspace::Tab;
use podscope_settings::Theme;

use crate::frame::{close_button, Main};
use crate::theme::colors;
use crate::widgets::{focus_line, hint, icon, keep_press, key, lock_sign, row, sends};
use crate::{cluster_menu, hotbar};

pub struct TopBar {
    main: Main,
    /// How wide the search was when nothing was dragged.
    search_width: Rc<Cell<Option<Pixels>>>,
    _main: Subscription,
}

impl TopBar {
    pub fn new(main: Main, cx: &mut Context<Self>) -> Self {
        let _main = cx.observe(&main, |_, _, cx| cx.notify());
        Self {
            main,
            search_width: Rc::default(),
            _main,
        }
    }

    /// Looks like a field and opens the palette.
    fn search(&self, cx: &App) -> impl IntoElement {
        let p = colors(cx);
        // The hotbar shows all its places while a page is dragged. They must not
        // move away from the mouse then.
        let is_dragging = hotbar::is_dragging(cx);
        let kept = self.search_width.get().filter(|_| is_dragging);
        let width = self.search_width.clone();
        row()
            .id("search")
            .test_support()
            .role(Role::Button)
            .aria_label(SEARCH_TIP)
            .tooltip(hint(SEARCH_TIP))
            .tab_index(0)
            // Gives way before the clusters do.
            .flex_shrink(if kept.is_some() { 0.0 } else { 1000.0 })
            .w(kept.unwrap_or(px(480.0)))
            .min_w(px(150.0))
            .on_prepaint(move |bounds, _, _| {
                if !is_dragging {
                    width.set(Some(bounds.size.width));
                }
            })
            .h(px(26.0))
            .gap(px(8.0))
            .px(px(10.0))
            .overflow_hidden()
            .bg(rgba(p.bg_primary))
            .border_1()
            .border_color(rgba(p.border))
            .rounded(cx.theme().radius)
            .text_size(px(13.0))
            .text_color(rgba(p.text_dimmed))
            .cursor_pointer()
            .focus_visible(|style| style.shadow(focus_line(p)))
            .on_mouse_down(MouseButton::Left, keep_press)
            .on_click(sends(&self.main, || W::Palette(true)))
            .child("⌕")
            .child(div().flex_1().truncate().child(SEARCH))
            .child(key(SEARCH_KEY, cx))
    }

    fn tab(&self, tab: TabView, cx: &App) -> impl IntoElement {
        let p = colors(cx);
        let id = tab.id;
        let color = tab.color.and_then(|c| Rgba::try_from(c.as_str()).ok());
        let (text, bg, border) = match tab.active {
            true => (p.text_primary, p.active_bg, p.border),
            false => (p.text_dimmed, p.bg_primary, p.border_faint),
        };
        let (main, context) = (self.main.clone(), tab.context.clone());
        let is_read_only = main.read(cx).model().is_read_only(&context);
        row()
            .id(SharedString::from(format!("cluster-tab-{id}")))
            .test_support()
            .role(Role::Tab)
            .aria_label(tab.display.clone())
            .aria_selected(tab.active)
            .tab_index(0)
            .flex_none()
            .h(px(26.0))
            .gap(px(6.0))
            .pl(px(8.0))
            .pr(px(4.0))
            .border_1()
            .border_color(rgba(border))
            .rounded(px(3.0))
            .bg(rgba(bg))
            .text_color(rgba(text))
            .text_size(px(12.0))
            .cursor_pointer()
            .hover(|style| style.text_color(rgba(p.text_primary)))
            .focus_visible(|style| style.shadow(focus_line(p)))
            .tooltip(hint(tab.context))
            .on_mouse_down(MouseButton::Left, keep_press)
            .on_click(sends(&self.main, move || W::SelectCluster(id)))
            .child(
                div()
                    .child("⬢")
                    .when_some(color, |this, color| this.text_color(color)),
            )
            .child(div().max_w(px(240.0)).truncate().child(tab.display))
            .children(is_read_only.then(|| lock_sign(cx)))
            .child(close_button(&self.main, CLOSE_CLUSTER_TAB, move || {
                W::CloseCluster(id)
            }))
            .context_menu(move |menu, window, cx| {
                cluster_menu::fill(&main, &context, Some(id), menu, window, cx)
            })
    }

    /// A button with only an icon.
    fn tool(
        &self,
        id: &'static str,
        name: IconName,
        tip: &'static str,
        message: fn() -> W,
    ) -> Button {
        Button::new(id)
            .ghost()
            .size(px(28.0))
            .p_0()
            .accessibility_label(tip)
            .tooltip(tip)
            .child(icon(name.strokes()))
            .on_click(sends(&self.main, message))
    }

    fn ask_ai(&self, is_connected: bool, cx: &App) -> impl IntoElement {
        let p = colors(cx);
        let look = ButtonCustomVariant::new(cx)
            .foreground(rgba(p.btn_text).into())
            .hover(rgba(p.accent).into())
            .hover_foreground(rgba(p.on_accent).into())
            .active(rgba(p.accent).into());
        Button::new("ask-ai")
            .custom(look)
            .small()
            .label(ASK_AI)
            .icon(icon(ToolIcon::Assistant.strokes()).size(px(14.0)))
            // The kit thins out the background of a variant.
            .bg(rgba(p.btn_default))
            .when(!is_connected, |this| {
                this.text_color(rgba(p.btn_text)).opacity(0.45)
            })
            .tooltip(ask_ai_tip(is_connected))
            .disabled(!is_connected)
            .on_click(sends(&self.main, || W::OpenAsk))
    }

    fn theme(&self, theme: Theme) -> impl IntoElement {
        let tip = toggle_theme_label(theme);
        Button::new("theme")
            .ghost()
            .small()
            .icon(match theme {
                Theme::Dark => KitIcon::Sun,
                Theme::Light => KitIcon::Moon,
            })
            .accessibility_label(tip)
            .tooltip(tip)
            .on_click(sends(&self.main, || W::ToggleTheme))
    }
}

impl Render for TopBar {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = colors(cx);
        let model = self.main.read(cx).model();
        let tab = model.tab();
        let is_split = tab.is_some_and(|tab| tab.split_page.is_some());
        let can_separate = tab.is_some_and(Tab::can_separate);
        let is_connected = tab.is_some_and(|tab| tab.connection().is_some());
        let tabs = model.tab_views().into_iter();
        let tabs: Vec<_> = tabs
            .map(|tab| self.tab(tab, cx).into_any_element())
            .collect();
        TitleBar::new()
            .h(px(40.0))
            .bg(rgba(p.bg_main))
            .child(
                // Laid out apart from the bar, which is as wide as its content.
                // Otherwise many tabs push the buttons out of the window.
                div().relative().flex_1().h_full().child(
                    row()
                        .absolute()
                        .inset_0()
                        .overflow_hidden()
                        .gap(px(12.0))
                        .child(self.search(cx))
                        .child(hotbar::draw(&self.main, cx))
                        .child(
                            row()
                                .id("cluster-tabs")
                                .role(Role::TabList)
                                .aria_label("Clusters")
                                .min_w_0()
                                .overflow_x_scroll()
                                .gap(px(4.0))
                                .children(tabs),
                        ),
                ),
            )
            .child(
                row()
                    .on_mouse_down(MouseButton::Left, keep_press)
                    .flex_none()
                    .gap(px(8.0))
                    .pl(px(12.0))
                    .pr(px(8.0))
                    .child(
                        self.tool("new-window", IconName::NewWindow, NEW_WINDOW_TIP, || {
                            W::OpenSeparateWindow
                        })
                        .disabled(!can_separate),
                    )
                    .child(
                        self.tool("split-view", IconName::Split, split_tip(is_split), || {
                            W::ToggleSplit
                        }),
                    )
                    .child(self.ask_ai(is_connected, cx))
                    .child(self.theme(model.theme)),
            )
    }
}
