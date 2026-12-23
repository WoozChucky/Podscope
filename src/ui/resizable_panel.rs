//! Shared horizontal panel resizing, with per-panel persisted widths.

use std::rc::Rc;

use dioxus::html::events::MountedEvent;
use dioxus::prelude::*;

use crate::settings::{self, PanelKind};

#[derive(Clone, Copy)]
struct Drag {
    id: u64,
    start_x: f64,
    last_x: f64,
    start_width: f64,
    measured: bool,
}

fn resized_width(kind: PanelKind, start_width: f64, start_x: f64, current_x: f64) -> u16 {
    let direction = if kind == PanelKind::Sidebar {
        1.0
    } else {
        -1.0
    };
    let (min, max) = kind.bounds();
    (start_width + direction * (current_x - start_x))
        .round()
        .clamp(f64::from(min), f64::from(max)) as u16
}

/// Renders the existing panel class without an extra layout wrapper. The
/// overlay captures mouse movement outside the narrow resize handle.
#[component]
pub fn ResizablePanel(kind: PanelKind, class: String, children: Element) -> Element {
    let mut width = use_signal(|| settings::load_panel_width(kind));
    let mut drag = use_signal(|| None::<Drag>);
    let mut drag_id = use_signal(|| 0u64);
    let mut element = use_signal(|| None::<Rc<MountedData>>);
    let on_mount = move |ev: MountedEvent| element.set(Some(ev.data()));
    let on_start = move |ev: MouseEvent| {
        if ev.trigger_button() != Some(dioxus::html::input_data::MouseButton::Primary) {
            return;
        }
        ev.prevent_default();
        ev.stop_propagation();
        let id = drag_id().wrapping_add(1);
        drag_id.set(id);
        let x = ev.client_coordinates().x;
        let mounted = element.read().clone();
        drag.set(Some(Drag {
            id,
            start_x: x,
            last_x: x,
            start_width: f64::from(width()),
            measured: mounted.is_none(),
        }));
        // CSS may constrain a saved width in a smaller window. Measure the
        // actual width before applying movement, rather than jumping from the
        // saved value or measuring an already-resized panel.
        if let Some(element) = mounted {
            spawn(async move {
                let measured = element
                    .get_client_rect()
                    .await
                    .ok()
                    .map(|rect| rect.size.width);
                let Some(mut current) = drag() else { return };
                if current.id == id {
                    if let Some(actual) = measured.filter(|w| *w > 0.0) {
                        current.start_width = actual;
                    }
                    current.measured = true;
                    width.set(resized_width(
                        kind,
                        current.start_width,
                        current.start_x,
                        current.last_x,
                    ));
                    drag.set(Some(current));
                }
            });
        }
    };
    let on_move = move |ev: MouseEvent| {
        let Some(mut current) = drag() else { return };
        current.last_x = ev.client_coordinates().x;
        if current.measured {
            width.set(resized_width(
                kind,
                current.start_width,
                current.start_x,
                current.last_x,
            ));
        }
        drag.set(Some(current));
    };
    let on_finish = move |_: MouseEvent| {
        if let Some(current) = drag() {
            if !current.measured {
                width.set(resized_width(
                    kind,
                    current.start_width,
                    current.start_x,
                    current.last_x,
                ));
            }
            drag.set(None);
            settings::save_panel_width(kind, width());
        }
    };
    let on_key = move |ev: KeyboardEvent| {
        let delta = match ev.key() {
            Key::ArrowLeft => -16.0,
            Key::ArrowRight => 16.0,
            _ => return,
        };
        ev.prevent_default();
        ev.stop_propagation();
        let next = resized_width(kind, f64::from(width()), 0.0, delta);
        width.set(next);
        settings::save_panel_width(kind, next);
    };
    let value = width();
    let (min, max) = kind.bounds();
    let style = if kind == PanelKind::Sidebar {
        format!("width: {value}px; flex-basis: {value}px;")
    } else {
        format!("width: {value}px;")
    };
    let label = match kind {
        PanelKind::Sidebar => "Resize navigator",
        PanelKind::Details => "Resize resource details",
        PanelKind::Ai => "Resize AI panel",
    };
    let handle_class = if kind == PanelKind::Sidebar {
        "panel-resize-handle panel-resize-right"
    } else {
        "panel-resize-handle panel-resize-left"
    };
    rsx! {
        div { class: "{class}", style: "{style}", onmounted: on_mount,
            {children}
            div {
                class: "{handle_class}",
                role: "separator",
                aria_label: "{label}",
                aria_orientation: "vertical",
                aria_valuemin: "{min}",
                aria_valuemax: "{max}",
                aria_valuenow: "{value}",
                tabindex: "0",
                title: "{label}: drag or use the arrow keys",
                onmousedown: on_start,
                onkeydown: on_key,
            }
            if drag().is_some() {
                div {
                    class: "panel-resize-overlay",
                    onmousemove: on_move,
                    onmouseup: on_finish,
                    onmouseleave: on_finish,
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drag_uses_measured_width_when_window_constrains_saved_size() {
        // If CSS limits an 800px drawer to 400px, moving its edge 30px
        // right must shrink from the visible 400px, not from 800px.
        assert_eq!(resized_width(PanelKind::Details, 400.0, 100.0, 130.0), 370);
    }

    #[test]
    fn resizing_respects_panel_direction_and_bounds() {
        assert_eq!(resized_width(PanelKind::Sidebar, 236.0, 100.0, 150.0), 286);
        assert_eq!(resized_width(PanelKind::Details, 520.0, 100.0, 150.0), 470);
        assert_eq!(resized_width(PanelKind::Ai, 400.0, 100.0, 150.0), 350);
        assert_eq!(
            resized_width(PanelKind::Sidebar, 236.0, 100.0, -1000.0),
            160
        );
        assert_eq!(
            resized_width(PanelKind::Details, 520.0, 100.0, -2000.0),
            1200
        );
    }
}
