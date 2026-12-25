//! The menus of a cluster and of its tab, and the one that adds a kubeconfig.

use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
use gpui_kit::*;
use podscope_core::clusters::{cluster_menu, AddKubeconfig, ClusterCommand, ClusterEntry};
use podscope_core::main_window::WindowMessage as W;

use crate::frame::Main;

/// An entry that sends a message to the window.
pub fn item(
    menu: PopupMenu,
    main: &Main,
    label: &'static str,
    message: impl Fn() -> W + 'static,
) -> PopupMenu {
    let main = main.clone();
    menu.item(PopupMenuItem::new(label).on_click(move |_, _, cx| {
        main.update(cx, |main, cx| main.send(message(), cx));
    }))
}

fn command(
    menu: PopupMenu,
    main: &Main,
    context: &str,
    (label, command): (&'static str, ClusterCommand),
) -> PopupMenu {
    let context = context.to_string();
    item(menu, main, label, move || {
        W::Cluster(context.clone(), command)
    })
}

/// Fills the menu of a cluster, or of its tab if `tab` is the id of that.
pub fn fill(
    main: &Main,
    context: &str,
    tab: Option<u64>,
    menu: PopupMenu,
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    let lock = main.read(cx).model().lock(context);
    let entries = cluster_menu(tab, lock).into_iter();
    entries.fold(menu.min_w(px(200.0)), |menu, entry| match entry {
        ClusterEntry::Item(label, what) => command(menu, main, context, (label, what)),
        ClusterEntry::Separator => menu.separator(),
        ClusterEntry::Submenu(label, items) => {
            let (main, context) = (main.clone(), context.to_string());
            menu.submenu(label, window, cx, move |menu, _, _| {
                let items = items.iter().copied();
                items.fold(menu, |menu, item| command(menu, &main, &context, item))
            })
        }
    })
}

/// Fills the menu with the ways to add a kubeconfig.
pub fn fill_add(main: &Main, menu: PopupMenu) -> PopupMenu {
    let ways = AddKubeconfig::ALL.into_iter();
    ways.fold(menu, |menu, way| {
        item(menu, main, way.label(), move || W::AddKubeconfig(way))
    })
}
