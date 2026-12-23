//! A text area for texts of any length.
//!
//! Dioxus puts what an `oninput` handler receives into the header of a request,
//! and events of texts above about 120 KB get lost. The text takes another way
//! here, and so does Enter, or it could arrive before the text it is meant for.

use std::sync::atomic::{AtomicUsize, Ordering};

use dioxus::prelude::*;

/// Sends the text whenever it changes, and whether Enter was pressed.
///
/// Page Up and Page Down are only handled for a text area that is as high as
/// its text, inside a box that scrolls: a page would be the whole text.
const LINK: &str = r#"
    const [id, hasEnter] = await dioxus.recv();
    const area = document.getElementById(id);
    area.addEventListener("input", () => dioxus.send([area.value, false]));
    area.addEventListener("keydown", (event) => {
        if (hasEnter && event.key === "Enter" && !event.shiftKey && !event.isComposing) {
            event.preventDefault();
            dioxus.send([area.value, true]);
            return;
        }
        const direction = { PageDown: 1, PageUp: -1 }[event.key];
        const box = area.closest("[data-scrolls-text]");
        if (!direction || !box || event.ctrlKey || event.altKey) return;
        event.preventDefault();
        const text = area.value;
        const lineHeight = parseFloat(getComputedStyle(area).lineHeight);
        const count = Math.max(1, Math.floor(box.clientHeight / lineHeight) - 1);
        const isBackward = area.selectionDirection === "backward";
        const from = isBackward ? area.selectionStart : area.selectionEnd;
        const anchor = isBackward ? area.selectionEnd : area.selectionStart;
        let start = text.lastIndexOf("\n", from - 1) + 1;
        if (from === 0) start = 0;
        const column = from - start;
        let moved = 0;
        for (; moved < count; moved++) {
            if (direction > 0) {
                const end = text.indexOf("\n", start);
                if (end < 0) break;
                start = end + 1;
            } else {
                if (start === 0) break;
                start = start === 1 ? 0 : text.lastIndexOf("\n", start - 2) + 1;
            }
        }
        const end = text.indexOf("\n", start);
        const to = Math.min(start + column, end < 0 ? text.length : end);
        if (event.shiftKey) {
            area.setSelectionRange(Math.min(anchor, to), Math.max(anchor, to), to < anchor ? "backward" : "forward");
        } else {
            area.setSelectionRange(to, to);
        }
        box.scrollTop += direction * moved * lineHeight;
    });
    while (true) area.value = await dioxus.recv();
"#;

#[component]
pub fn TextBox(
    text: Signal<String>,
    /// What the text is, for screen readers.
    label: String,
    #[props(default)] class: String,
    #[props(default)] placeholder: String,
    #[props(default)] disabled: bool,
    #[props(default = 2)] rows: i64,
    #[props(default = true)] spellcheck: bool,
    /// Called after the user changed the text.
    on_input: Option<EventHandler<String>>,
    /// Called for Enter without Shift, which then adds no line.
    on_enter: Option<EventHandler<()>>,
) -> Element {
    let id = use_hook(|| {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        format!("text-box-{}", NEXT.fetch_add(1, Ordering::Relaxed))
    });
    // These always call the handlers of the last render.
    let typed = use_callback(move |text: String| {
        if let Some(on_input) = on_input {
            on_input.call(text);
        }
    });
    let entered = use_callback(move |()| {
        if let Some(on_enter) = on_enter {
            on_enter.call(());
        }
    });
    let has_enter = on_enter.is_some();
    let mut link = use_signal(|| None::<document::Eval>);
    // What the text area holds, as far as the app knows.
    let mut shown = use_signal(String::new);
    use_effect(move || {
        let Some(link) = link() else { return };
        let text = text.read();
        if *shown.peek() != *text {
            shown.set(text.clone());
            let _ = link.send(&*text);
        }
    });
    let on_mounted = {
        let id = id.clone();
        move |_| {
            let mut eval = document::eval(LINK);
            let _ = eval.send((&id, has_enter));
            link.set(Some(eval));
            spawn(async move {
                let mut text = text;
                while let Ok((new, is_enter)) = eval.recv::<(String, bool)>().await {
                    if *text.peek() != new {
                        shown.set(new.clone());
                        text.set(new.clone());
                        typed.call(new);
                    }
                    if is_enter {
                        entered.call(());
                    }
                }
            });
        }
    };
    rsx! {
        textarea {
            id,
            class,
            "aria-label": label,
            placeholder,
            rows,
            spellcheck,
            autocomplete: "off",
            disabled,
            onmounted: on_mounted,
        }
    }
}
