//! The keyboard shortcuts of the whole window.

use gpui_kit::{App, InputPreference, Modifiers, Subscription, Window};
use keyboard_types::{Code, Key, Modifiers as Held};
use podscope_core::main_window::WindowMessage as W;
use podscope_core::palette::{shortcut_from_key, PaletteMessage};

use crate::frame::Main;

/// The key in the way the core knows it.
fn key_of(key: &str) -> Key {
    match key {
        "up" => Key::ArrowUp,
        "down" => Key::ArrowDown,
        "left" => Key::ArrowLeft,
        "right" => Key::ArrowRight,
        "enter" => Key::Enter,
        "escape" => Key::Escape,
        "tab" => Key::Tab,
        "space" => Key::Character(" ".into()),
        _ if key.chars().count() == 1 => Key::Character(key.into()),
        _ => Key::Unidentified,
    }
}

/// The position of the key, for the shortcuts that go by it. `left_of_one` is
/// what the layout has left of the 1.
fn code_of(key: &str, left_of_one: Option<&str>) -> Code {
    if key == "`" || left_of_one == Some(key) {
        Code::Backquote
    } else if key == "p" {
        Code::KeyP
    } else {
        Code::Unidentified
    }
}

/// What the layout of the keyboard has left of the 1. GPUI does not tell the
/// position of a key.
#[cfg(windows)]
fn left_of_one() -> Option<String> {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        MapVirtualKeyW, MAPVK_VK_TO_CHAR, MAPVK_VSC_TO_VK,
    };
    const SCAN_CODE: u32 = 0x29;
    // SAFETY: these only look something up.
    let found = unsafe {
        let key = MapVirtualKeyW(SCAN_CODE, MAPVK_VSC_TO_VK);
        MapVirtualKeyW(key, MAPVK_VK_TO_CHAR)
    };
    // The high half says whether it waits for another key, like an accent.
    let char = char::from_u32(found & 0xffff).filter(|char| *char != '\0')?;
    Some(char.to_ascii_lowercase().to_string())
}

#[cfg(not(windows))]
fn left_of_one() -> Option<String> {
    None
}

/// `shift` can be missing in `held`: GPUI takes it for a part of the key in
/// something like Shift+1.
fn held(held: Modifiers, shift: bool) -> Held {
    let mut all = Held::empty();
    all.set(Held::CONTROL, held.control);
    all.set(Held::ALT, held.alt);
    all.set(Held::SHIFT, held.shift || shift);
    all.set(Held::META, held.platform);
    all
}

/// Runs the shortcuts of `main` in this window for as long as the subscription
/// is kept. They work wherever the focus is.
pub fn listen(main: &Main, window: &Window, cx: &mut App) -> Subscription {
    let main = main.downgrade();
    let own = window.window_handle();
    cx.intercept_keystrokes(move |event, window, cx| {
        // With AltGr a key types a character.
        if window.window_handle() != own
            || event.input_preference == InputPreference::CharacterInput
        {
            return;
        }
        let Some(main) = main.upgrade() else {
            return;
        };
        let stroke = &event.keystroke;
        let held = held(stroke.modifiers, window.modifiers().shift);
        let key = key_of(&stroke.key);
        let model = main.read(cx).model();
        let palette = model.palette.as_ref();
        let is_asked = palette.is_some_and(|palette| palette.editing.is_some());
        let chord = shortcut_from_key(key.clone(), held).filter(|_| is_asked);
        let message = match chord {
            Some(chord) => Some(W::InPalette(PaletteMessage::PressShortcut(chord))),
            None => {
                let code = code_of(&stroke.key, left_of_one().as_deref());
                model.shortcut(code, key, held)
            }
        };
        if let Some(message) = message {
            cx.stop_propagation();
            main.update(cx, |main, cx| main.send(message, cx));
        }
    })
}

#[cfg(test)]
mod tests {
    use gpui_kit::Keystroke;
    use podscope_core::palette::{built_in_shortcut, BuiltInShortcut};

    use super::*;

    #[test]
    fn keys_make_the_chords_of_the_core() {
        let chord = |stroke: &'static str, shift: bool| {
            let stroke = Keystroke::parse(stroke).unwrap();
            shortcut_from_key(key_of(&stroke.key), held(stroke.modifiers, shift))
        };
        assert_eq!(chord("ctrl-alt-k", false).as_deref(), Some("Ctrl+Alt+K"));
        assert_eq!(chord("ctrl-up", false).as_deref(), Some("Ctrl+Up"));
        assert_eq!(chord("ctrl-!", true).as_deref(), Some("Ctrl+Shift+!"));
        assert_eq!(chord("k", false), None);
        assert_eq!(chord("ctrl-f5", false), None);
    }

    #[test]
    fn the_palette_goes_by_the_position_of_its_key() {
        let opens = |key: &str, left_of_one: Option<&str>| {
            built_in_shortcut(code_of(key, left_of_one), Held::CONTROL)
                == Some(BuiltInShortcut::Palette)
        };
        assert!(opens("`", None));
        assert!(opens("^", Some("^")));
        assert!(!opens("^", Some("`")));
        assert!(!opens("k", Some("^")));
    }
}
