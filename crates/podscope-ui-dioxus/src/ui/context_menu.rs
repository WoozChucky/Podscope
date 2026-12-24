//! Shared right-click context-menu system.
//!
//! [`MenuState`] lives in dioxus context (provided by `App`), so any row can
//! open it with [`ctx_menu_event`]. The [`ContextMenu`] overlay (rendered once
//! at the app root) shows the items at the click position, flipping near the
//! viewport edges, and closes on outside click / Escape / scroll.

use dioxus::prelude::*;
use serde_json::Value;

/// One line of a context menu. Non-empty `items` makes it a submenu parent
/// (one level deep, opened on hover).
#[derive(Clone)]
pub struct MenuItem {
    pub label: String,
    /// `None` for separators and submenu parents (they carry no action).
    pub on_select: Option<Callback>,
    /// Separator line (label is ignored).
    pub sep: bool,
    /// One-level submenu.
    pub items: Vec<MenuItem>,
}

impl MenuItem {
    pub fn action(label: impl Into<String>, on_select: Callback) -> Self {
        Self {
            label: label.into(),
            on_select: Some(on_select),
            sep: false,
            items: Vec::new(),
        }
    }

    pub fn separator() -> Self {
        Self {
            label: String::new(),
            on_select: None,
            sep: true,
            items: Vec::new(),
        }
    }

    pub fn submenu(label: impl Into<String>, items: Vec<MenuItem>) -> Self {
        Self {
            label: label.into(),
            on_select: None,
            sep: false,
            items,
        }
    }
}

/// Menu state shared through dioxus context. All fields are signals, so the
/// struct itself is `Copy` + `Send + Sync` and cheap to clone into closures.
/// Methods take `&self` (signals are interior-mutable handles), so a cloned
/// `MenuState` can be moved into any event handler.
#[derive(Clone, Copy, PartialEq)]
pub struct MenuState {
    open: Signal<bool>,
    x: Signal<f64>,
    y: Signal<f64>,
    items: Signal<Vec<MenuItem>>,
    /// Index of the hovered submenu row (one level deep).
    sub_open: Signal<Option<usize>>,
}

impl MenuState {
    /// Creates the signals for the menu state. Must be called as top-level
    /// hooks in a component (NOT inside a `use_context_provider`
    /// initializer — that runs while the hook list is already borrowed).
    pub fn new() -> Self {
        Self {
            open: use_signal(|| false),
            x: use_signal(|| 0.0),
            y: use_signal(|| 0.0),
            items: use_signal(Vec::<MenuItem>::new),
            sub_open: use_signal(|| None),
        }
    }

    /// Open the menu at the given viewport coordinates.
    pub fn open_menu(&self, x: f64, y: f64, items: Vec<MenuItem>) {
        *self.x.write_unchecked() = x;
        *self.y.write_unchecked() = y;
        *self.items.write_unchecked() = items;
        *self.sub_open.write_unchecked() = None;
        *self.open.write_unchecked() = true;
    }

    pub fn close(&self) {
        *self.open.write_unchecked() = false;
        *self.sub_open.write_unchecked() = None;
    }

    pub fn is_open(&self) -> bool {
        *self.open.read_unchecked()
    }

    pub fn position(&self) -> (f64, f64) {
        (*self.x.read_unchecked(), *self.y.read_unchecked())
    }

    pub fn entries(&self) -> Vec<MenuItem> {
        (*self.items.read_unchecked()).clone()
    }

    pub fn sub_open(&self) -> Option<usize> {
        *self.sub_open.read_unchecked()
    }

    pub fn set_sub_open(&self, i: Option<usize>) {
        *self.sub_open.write_unchecked() = i;
    }
}

/// Fetch the shared [`MenuState`] (provided by `App`).
pub fn use_menu_ctx() -> MenuState {
    use_context::<MenuState>()
}

/// Wire an element's `oncontextmenu`: prevent the native menu and open the
/// shared overlay menu with the given items at the pointer position.
pub fn ctx_menu_event(ev: MouseEvent, menu: MenuState, items: Vec<MenuItem>) {
    ev.prevent_default();
    ev.stop_propagation();
    let pt = ev.data().client_coordinates();
    menu.open_menu(pt.x, pt.y, items);
}

/// The overlay menu. Rendered once at the app root; renders nothing while
/// closed. Backdrop clicks, wheel scrolls and Escape close it.
#[component]
pub fn ContextMenu() -> Element {
    let menu = use_menu_ctx();

    // Viewport size for edge flipping + backdrop focus (so Escape lands on
    // the menu). Measured asynchronously whenever the menu is open; the first
    // frame may use a stale size, corrected before the next paint.
    let viewport = use_signal(|| (1920.0f64, 1200.0f64));
    let is_open = menu.is_open();
    use_effect(move || {
        if !is_open {
            return;
        }
        let mut viewport = viewport;
        spawn(async move {
            let script = "(()=>{const e=document.getElementById('ctx-backdrop');\
                if(e)e.focus();return [innerWidth,innerHeight];})()";
            if let Ok(v) = document::eval(script).await {
                if let Some(a) = v.as_array() {
                    if let (Some(w), Some(h)) = (
                        a.first().and_then(Value::as_f64),
                        a.get(1).and_then(Value::as_f64),
                    ) {
                        viewport.set((w, h));
                    }
                }
            }
        });
    });

    // Escape closes the menu (the backdrop holds focus while open).
    let on_key = {
        move |ev: KeyboardEvent| {
            use keyboard_types::Key;
            if ev.key() == Key::Escape {
                ev.prevent_default();
                ev.stop_propagation();
                menu.close();
            }
        }
    };

    if !is_open {
        return rsx! {};
    }

    let (x, y) = menu.position();
    let entries = menu.entries();
    let sub_open = menu.sub_open();

    // Rough size estimate for edge flipping: rows are ~30px, a submenu level
    // adds its own rows. Menus are ~230px wide.
    let est_w = 230.0f64;
    let est_h = 30.0 * entries.len() as f64 + 10.0;
    let sub_h = match sub_open {
        Some(i) => {
            let n = entries.get(i).map(|e| e.items.len()).unwrap_or(0);
            30.0 * n as f64 + 8.0
        }
        None => 0.0,
    };
    let total_h = est_h + sub_h;
    let (vw, vh) = viewport();
    let left = if x + est_w > vw - 8.0 {
        (x - est_w).max(8.0)
    } else {
        x
    };
    let top = if y + total_h > vh - 8.0 {
        (y - total_h).max(8.0)
    } else {
        y
    };

    rsx! {
        div {
            id: "ctx-backdrop",
            class: "ctx-backdrop",
            tabindex: "-1",
            onmousedown: move |_| menu.close(),
            onwheel: move |ev: WheelEvent| {
                ev.prevent_default();
                menu.close();
            },
            onkeydown: on_key,
        }
        div {
            class: "ctx-menu",
            style: "left: {left}px; top: {top}px;",
            onmousedown: move |ev: MouseEvent| ev.stop_propagation(),
            onwheel: move |ev: WheelEvent| {
                ev.prevent_default();
                menu.close();
            },
            for (i, item) in entries.iter().enumerate() {
                if item.sep {
                    div { key: "sep-{i}", class: "ctx-sep" }
                } else if !item.items.is_empty() {
                    div {
                        key: "sub-{i}",
                        class: "ctx-item ctx-submenu-parent",
                        onmouseenter: {
                            move |_| menu.set_sub_open(Some(i))
                        },
                        onmouseleave: {
                            move |_| {
                                if menu.sub_open() == Some(i) {
                                    menu.set_sub_open(None);
                                }
                            }
                        },
                        "{item.label}"
                        span { class: "ctx-caret", "▸" }
                        if menu.sub_open() == Some(i) {
                            div {
                                class: "ctx-submenu",
                                for (j, sub) in item.items.iter().enumerate() {
                                    button {
                                        key: "sub-{i}-{j}",
                                        class: "ctx-item",
                                        onclick: {
                                            let item = item.clone();
                                            move |_| {
                                                menu.close();
                                                if let Some(cb) = item
                                                    .items
                                                    .get(j)
                                                    .and_then(|s| s.on_select)
                                                {
                                                    cb.call(());
                                                }
                                            }
                                        },
                                        "{sub.label}"
                                    }
                                }
                            }
                        }
                    }
                } else {
                    button {
                        key: "item-{i}",
                        class: "ctx-item",
                        onclick: {
                            let item = item.clone();
                            move |_| {
                                menu.close();
                                if let Some(cb) = item.on_select {
                                    cb.call(());
                                }
                            }
                        },
                        "{item.label}"
                    }
                }
            }
        }
    }
}
