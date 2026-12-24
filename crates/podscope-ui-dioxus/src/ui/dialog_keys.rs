//! The keyboard in dialogs. It is the same for all of them, so it is done in one
//! place, for everything that has the class `modal`.

use dioxus::prelude::*;

/// A dialog follows its `modal-backdrop`, and a click on that cancels it.
///
/// - A dialog that opens gets the focus: its first field, or else the dialog
///   itself, so that Enter confirms nothing by accident.
/// - The focus stays in the dialog, and goes back to where it was afterwards.
/// - Escape cancels, unless something in the dialog has a use for it.
const SCRIPT: &str = r#"
const FIELD = 'input:not([type=checkbox], [type=radio], [type=color], [disabled]), textarea:not([disabled])';
const top = () => {
    const all = document.querySelectorAll('.modal');
    return document.querySelector('.modal.top') ?? all[all.length - 1] ?? null;
};
let open = null;
let before = null;
let last = null;

const enter = (dialog) => {
    if (!dialog.hasAttribute('tabindex')) dialog.tabIndex = -1;
    (dialog.querySelector(FIELD) ?? dialog).focus({ preventScroll: true });
};
new MutationObserver(() => {
    const dialog = top();
    if (dialog === open) return;
    if (!open) before = last;
    open = dialog;
    if (dialog) {
        if (!dialog.contains(document.activeElement)) enter(dialog);
    } else if (document.activeElement === document.body && before?.isConnected) {
        before.focus({ preventScroll: true });
    }
}).observe(document.body, { childList: true, subtree: true });

document.addEventListener('focusin', (event) => {
    const dialog = top();
    if (!dialog) last = event.target;
    // The search can be opened above a dialog.
    else if (!dialog.contains(event.target) && !event.target.closest('.palette')) enter(dialog);
});
document.addEventListener('keydown', (event) => {
    if (event.key !== 'Escape' || event.defaultPrevented) return;
    let backdrop = top();
    while (backdrop && !backdrop.classList.contains('modal-backdrop')) {
        backdrop = backdrop.previousElementSibling;
    }
    if (!backdrop) return;
    event.preventDefault();
    backdrop.click();
});
"#;

/// Once per window.
pub(crate) fn use_dialog_keys() {
    use_hook(|| {
        document::eval(SCRIPT);
    });
}
