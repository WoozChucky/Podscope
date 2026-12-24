//! Keeps the main window open while a cluster is being changed.
//!
//! Dioxus tells about a window that is to close, but it closes in any case. So
//! the message from Windows is held back before Dioxus gets it.

/// Asks `may_close` whenever this window is to close: with Alt+F4 and from the
/// taskbar. The button in the window does not go this way.
#[cfg(windows)]
pub fn guard_this_window(may_close: fn() -> bool) {
    use dioxus::desktop::tao::platform::windows::WindowExtWindows;

    guard(dioxus::desktop::window().hwnd(), may_close);
}

#[cfg(not(windows))]
pub fn guard_this_window(_: fn() -> bool) {}

#[cfg(windows)]
fn guard(window: isize, may_close: fn() -> bool) {
    use windows_sys::Win32::UI::Shell::SetWindowSubclass;

    let answer = Box::into_raw(Box::new(Guard { may_close }));
    // SAFETY: Windows checks the handle. `answer` lives until the window is
    // gone, and the window belongs to this thread.
    unsafe {
        if SetWindowSubclass(window as _, Some(on_message), ID, answer as usize) == 0 {
            drop(Box::from_raw(answer));
        }
    }
}

#[cfg(windows)]
struct Guard {
    may_close: fn() -> bool,
}

/// Tells this from what others hang on the window.
#[cfg(windows)]
const ID: usize = 0x706f_6473;

#[cfg(windows)]
unsafe extern "system" fn on_message(
    window: windows_sys::Win32::Foundation::HWND,
    message: u32,
    wparam: windows_sys::Win32::Foundation::WPARAM,
    lparam: windows_sys::Win32::Foundation::LPARAM,
    _: usize,
    answer: usize,
) -> windows_sys::Win32::Foundation::LRESULT {
    use windows_sys::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass};
    use windows_sys::Win32::UI::WindowsAndMessaging::{WM_CLOSE, WM_NCDESTROY};

    let answer = answer as *mut Guard;
    // SAFETY: `answer` comes from `guard` and is dropped with the last message
    // that a window gets.
    unsafe {
        match message {
            WM_CLOSE if !((*answer).may_close)() => return 0,
            WM_NCDESTROY => {
                RemoveWindowSubclass(window, Some(on_message), ID);
                drop(Box::from_raw(answer));
            }
            _ => {}
        }
        DefSubclassProc(window, message, wparam, lparam)
    }
}

#[cfg(all(test, windows))]
mod tests {
    use std::ptr::null;
    use std::sync::atomic::{AtomicBool, Ordering};

    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, IsWindow, SendMessageW, HWND_MESSAGE, WM_CLOSE,
    };

    use super::*;

    static MAY_CLOSE: AtomicBool = AtomicBool::new(false);

    #[test]
    fn a_window_closes_only_when_it_may() {
        let class: Vec<u16> = "STATIC\0".encode_utf16().collect();
        // SAFETY: a window of a class that Windows brings along. This kind is
        // never to be seen.
        unsafe {
            let window = CreateWindowExW(
                0,
                class.as_ptr(),
                null(),
                0,
                0,
                0,
                0,
                0,
                HWND_MESSAGE,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                null(),
            );
            assert!(!window.is_null());
            guard(window as isize, || MAY_CLOSE.load(Ordering::Relaxed));
            SendMessageW(window, WM_CLOSE, 0, 0);
            assert_ne!(IsWindow(window), 0);
            MAY_CLOSE.store(true, Ordering::Relaxed);
            SendMessageW(window, WM_CLOSE, 0, 0);
            assert_eq!(IsWindow(window), 0);
        }
    }
}
