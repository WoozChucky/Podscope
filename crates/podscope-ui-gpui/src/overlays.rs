//! What can lie above the page: the palette, the dialogs for clusters, the
//! About window and the card about a new version.

use gpui_kit::*;

use crate::about::{self, Update};
use crate::frame::Main;
use crate::palette::PaletteView;
use crate::{cluster_manager, keys};

pub struct Overlays {
    main: Main,
    updates: Update,
    palette: Option<Entity<PaletteView>>,
    _subscriptions: [Subscription; 3],
}

impl Overlays {
    pub fn new(main: Main, updates: Update, window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self {
            _subscriptions: [
                cx.observe_in(&main, window, Self::main_changed),
                cx.observe(&updates, |_, _, cx| cx.notify()),
                keys::listen(&main, window, cx),
            ],
            main,
            updates,
            palette: None,
        }
    }

    fn main_changed(&mut self, main: Main, window: &mut Window, cx: &mut Context<Self>) {
        let is_open = main.read(cx).model().palette.is_some();
        if is_open && self.palette.is_none() {
            self.palette = Some(cx.new(|cx| PaletteView::new(main, window, cx)));
        } else if !is_open {
            if let Some(palette) = self.palette.take() {
                let before = palette.read(cx).before();
                if let Some(before) = before {
                    before.focus(window, cx);
                }
            }
        }
        cx.notify();
    }
}

impl Render for Overlays {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let card = about::card(&self.updates, window, cx);
        let dialog = cluster_manager::draw(&self.main, window, cx);
        let about = about::dialog(&self.updates, window, cx);
        div()
            .children(card.map(|card| div().absolute().inset_0().child(card)))
            .children(self.palette.clone())
            .children(dialog)
            .children(about)
    }
}
