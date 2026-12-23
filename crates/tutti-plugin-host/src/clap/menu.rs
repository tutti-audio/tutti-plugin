//! CLAP's context menus (`context-menu.h`): the host's side, which keeps what the plugin asks for, and the plugin's
//! items and actions.

use tutti_clap::{
    ContextMenuBuilder, ContextMenuItem, ContextMenuItemKind, ContextMenuTarget, HostContextMenu,
    Id, InstanceId, Main, Plugin,
};
use tutti_plugin_types::{Error, ErrorKind, MenuAction, MenuItem, ParamId, Wake};

use crate::clap::error_map;
use crate::menu::{MAX_ITEMS, Menus, Tree};

/// The host's side of `clap.context-menu`. The app shows the menus, so this adds no items to one, and `popup` only
/// records what was asked.
pub(crate) struct Requests {
    pub(crate) menus: Menus,
    pub(crate) wake: Option<Wake>,
}

impl HostContextMenu for Requests {
    /// A success with nothing added: the host has no items of its own.
    fn populate(
        &mut self,
        _: InstanceId,
        _: Option<ContextMenuTarget>,
        _: &mut dyn ContextMenuBuilder,
    ) -> bool {
        true
    }

    fn perform(&mut self, _: InstanceId, _: Option<ContextMenuTarget>, _: Id) -> bool {
        false
    }

    /// The app draws the menu, which it can at a window's position and at a screen's, whatever the window system.
    fn can_popup(&self, _: InstanceId) -> bool {
        true
    }

    fn popup(
        &mut self,
        _: InstanceId,
        target: Option<ContextMenuTarget>,
        screen: i32,
        x: i32,
        y: i32,
    ) -> bool {
        let param = match target {
            Some(ContextMenuTarget::Param(id)) => Some(id),
            _ => None,
        };
        self.menus.ask(param, screen, x, y);
        if let Some(wake) = &self.wake {
            wake();
        }
        true
    }
}

fn target(param: Option<ParamId>) -> Option<ContextMenuTarget> {
    Some(param.map_or(ContextMenuTarget::Global, ContextMenuTarget::Param))
}

/// The items a plugin adds, as a tree. Their actions are of the menu `number`.
struct Builder {
    tree: Tree,
    param: Option<ParamId>,
    number: u64,
    added: usize,
}

impl ContextMenuBuilder for Builder {
    fn add_item(&mut self, item: ContextMenuItem<'_>) -> bool {
        // An end adds nothing, and is taken also when the menu is full.
        if item == ContextMenuItem::EndSubmenu {
            self.tree.end();
            return true;
        }
        if self.added == MAX_ITEMS {
            return false;
        }
        self.added += 1;
        let enabled_around = self.tree.enabled();
        let action =
            |id: Id, enabled: bool| MenuAction::new(self.number, self.param, id.get(), enabled);
        match item {
            ContextMenuItem::Entry {
                label,
                is_enabled,
                action_id,
            } => self.tree.push(MenuItem::Entry {
                label: label.to_owned(),
                enabled: is_enabled && enabled_around,
                checked: None,
                action: action(action_id, is_enabled && enabled_around),
            }),
            ContextMenuItem::CheckEntry {
                label,
                is_enabled,
                is_checked,
                action_id,
            } => self.tree.push(MenuItem::Entry {
                label: label.to_owned(),
                enabled: is_enabled && enabled_around,
                checked: Some(is_checked),
                action: action(action_id, is_enabled && enabled_around),
            }),
            ContextMenuItem::Separator => self.tree.push(MenuItem::Separator),
            ContextMenuItem::Title { title, is_enabled } => self.tree.push(MenuItem::Title {
                label: title.to_owned(),
                enabled: is_enabled,
            }),
            ContextMenuItem::BeginSubmenu { label, is_enabled } => {
                self.tree.begin(label.to_owned(), is_enabled);
            }
            _ => return false,
        }
        true
    }

    fn supports(&self, _: ContextMenuItemKind) -> bool {
        true
    }
}

/// The plugin's items for `param` (`populate`), none for a plugin without the extension.
pub(crate) fn items<S: Main>(
    plugin: &mut Plugin<S>,
    param: Option<ParamId>,
    number: u64,
) -> Result<Vec<MenuItem>, Error> {
    let Some(mut menu) = plugin.context_menu() else {
        return Ok(Vec::new());
    };
    let mut builder = Builder {
        tree: Tree::default(),
        param,
        number,
        added: 0,
    };
    menu.populate(target(param), &mut builder)
        .map_err(|e| error_map::clap("menu_items: the plugin did not list its items", e))?;
    Ok(builder.tree.finish())
}

/// `perform`. The menu it is of, when the plugin asked for it, is used up first, so that one the plugin asks for from
/// inside stays.
pub(crate) fn run<S: Main>(
    plugin: &mut Plugin<S>,
    action: MenuAction,
    menus: &Menus,
) -> Result<(), Error> {
    let none = || {
        Error::new(
            ErrorKind::NotFound,
            "run_menu_item: the plugin has no such item",
        )
    };
    let id = Id::new(action.item()).ok_or_else(none)?;
    let mut menu = plugin.context_menu().ok_or_else(none)?;
    menus.forget(action.menu());
    menu.perform(target(action.param()), id)
        .map_err(|e| error_map::clap("run_menu_item: the plugin did not do it", e))
}
