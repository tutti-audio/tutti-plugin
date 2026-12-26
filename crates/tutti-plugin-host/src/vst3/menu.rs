//! VST 3's context menus (`ivstcontextmenu.h`): the menu the plugin fills and pops up is kept by
//! the binding until the app chooses ([`Popup::Later`]).

use tutti_plugin_types::{Error, MenuAction, MenuItem, Notify, ParamId};
use tutti_vst3::{
    ContextMenuItem, HostContextMenu, HostMenu, InstanceId, ItemFlags, Main, Plugin, Popup,
};

use crate::menu::{Menus, Tree};
use crate::vst3::error_map;

/// The host's side of `IComponentHandler3`.
pub(crate) struct Requests {
    pub(crate) menus: Menus,
    pub(crate) notify: Option<Notify>,
}

impl HostContextMenu for Requests {
    fn create_menu(&mut self, _: InstanceId, param: Option<ParamId>) -> Option<Box<dyn HostMenu>> {
        Some(Box::new(Menu {
            menus: self.menus.clone(),
            notify: self.notify.clone(),
            param,
            number: None,
        }))
    }
}

/// One menu the plugin asked for. The binding drops it when the menu ends, with the view among
/// other things.
struct Menu {
    menus: Menus,
    notify: Option<Notify>,
    param: Option<ParamId>,
    /// The number of the request its last popup made.
    number: Option<u64>,
}

impl HostMenu for Menu {
    /// The host adds no items.
    fn run_host_item(&mut self, _: i32) -> bool {
        false
    }

    fn popup(&mut self, items: &[ContextMenuItem], x: i32, y: i32) -> Popup {
        let number = self
            .menus
            .request(self.param, x, y, |number| tree(items, number));
        self.number = Some(number);
        if let Some(notify) = &self.notify {
            notify();
        }
        Popup::Later
    }
}

impl Drop for Menu {
    fn drop(&mut self) {
        if let Some(number) = self.number {
            self.menus.forget(number);
        }
    }
}

/// The binding's flat list as a tree. An action's item is its index in the list, which
/// `run_menu_item` takes.
fn tree(items: &[ContextMenuItem], number: u64) -> Vec<MenuItem> {
    let mut tree = Tree::default();
    // The binding's list is at most `MAX_ITEMS` long.
    for (index, item) in (0..).zip(items) {
        let flags = item.flags;
        // A group's start and end hold the bits of `DISABLED` and `SEPARATOR`, so they are looked for first.
        if flags.contains(ItemFlags::GROUP_START) {
            tree.begin(item.name.clone(), true);
        } else if flags.contains(ItemFlags::GROUP_END) {
            tree.end();
        } else if flags.contains(ItemFlags::SEPARATOR) {
            tree.push(MenuItem::Separator);
        } else {
            let enabled = !flags.contains(ItemFlags::DISABLED) && tree.enabled();
            tree.push(MenuItem::Entry {
                label: item.name.clone(),
                enabled,
                checked: flags.contains(ItemFlags::CHECKED).then_some(true),
                action: MenuAction::new(number, None, index, enabled),
            });
        }
    }
    tree.finish()
}

/// Runs the item of the waiting menu, which the binding then ends.
pub(crate) fn run<S: Main>(plugin: &mut Plugin<S>, action: MenuAction) -> Result<(), Error> {
    plugin
        .run_menu_item(action.item() as usize)
        .map_err(|e| error_map::vst3("run_menu_item: the plugin did not do it", e))
}
