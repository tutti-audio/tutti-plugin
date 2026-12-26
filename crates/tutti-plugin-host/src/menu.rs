//! The plugin's context menus: the one it asks the app to show, and its items for a menu the app
//! opens.

use std::cell::{RefCell, RefMut};
use std::collections::hash_map::RandomState;
use std::hash::BuildHasher;
use std::mem;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};

use tutti_plugin_types::{
    Error, ErrorKind, MenuAction, MenuItem, MenuPosition, MenuRequest, ParamId,
};

use crate::format::{FormatPlugin, Loaded, each_format};
use crate::{Controller, Plugin};

/// A number for a menu, which no menu of this or another process has: a random key hashes a count.
fn number() -> u64 {
    static COUNT: AtomicU64 = AtomicU64::new(0);
    RandomState::new().hash_one(COUNT.fetch_add(1, Ordering::Relaxed))
}

/// One plugin's menus, shared by its binding's host, which hears the plugin ask, and the handles
/// the app calls.
#[derive(Clone)]
pub(crate) struct Menus(Rc<RefCell<State>>);

struct State {
    /// The menu number of the actions the plugin's `menu_items` gives, which last as long as the
    /// plugin.
    listed: u64,
    /// The number of the requested menu whose actions can run.
    current: Option<u64>,
    /// Whether the plugin's editor is inside the app's window.
    in_window: bool,
    /// A request whose items are not read yet: CLAP's `popup`, after which the plugin is asked for
    /// them.
    asked: Option<(Option<ParamId>, MenuPosition)>,
    /// A request that came with its items, not yet taken: VST 3's.
    ready: Option<MenuRequest>,
}

impl Default for Menus {
    fn default() -> Menus {
        Menus(Rc::new(RefCell::new(State {
            listed: number(),
            current: None,
            in_window: false,
            asked: None,
            ready: None,
        })))
    }
}

impl Menus {
    fn state(&self) -> RefMut<'_, State> {
        self.0.borrow_mut()
    }

    pub(crate) fn set_in_window(&self, in_window: bool) {
        self.state().in_window = in_window;
    }

    /// CLAP's `popup`: the plugin asks for a menu, whose items are read by the next
    /// [`take`](Self::take).
    #[cfg(feature = "clap")]
    pub(crate) fn ask(&self, param: Option<ParamId>, screen: i32, x: i32, y: i32) {
        let mut state = self.state();
        let position = if state.in_window {
            MenuPosition::Window { x, y }
        } else {
            MenuPosition::Screen { screen, x, y }
        };
        state.current = None;
        state.ready = None;
        state.asked = Some((param, position));
    }

    /// VST 3's `popup`: the plugin asks for a menu with these items. Returns its number.
    #[cfg(feature = "vst3")]
    pub(crate) fn request(
        &self,
        param: Option<ParamId>,
        x: i32,
        y: i32,
        items: impl FnOnce(u64) -> Vec<MenuItem>,
    ) -> u64 {
        let number = number();
        let request = MenuRequest {
            param,
            position: MenuPosition::Window { x, y },
            items: items(number),
        };
        let mut state = self.state();
        state.current = Some(number);
        state.ready = Some(request);
        number
    }

    /// The menu `number` has ended: its actions run nothing from now.
    pub(crate) fn forget(&self, number: u64) {
        let mut state = self.state();
        if state.current == Some(number) {
            state.current = None;
            state.ready = None;
        }
    }

    /// The editor has closed, and with it the menu the plugin asked for.
    pub(crate) fn editor_closed(&self) {
        let mut state = self.state();
        state.in_window = false;
        state.current = None;
        state.asked = None;
        state.ready = None;
    }

    /// The request not yet taken. `list` reads the items of one that came without them.
    pub(crate) fn take(
        &self,
        list: impl FnOnce(Option<ParamId>, u64) -> Vec<MenuItem>,
    ) -> Option<MenuRequest> {
        let asked = self.state().asked.take();
        let Some((param, position)) = asked else {
            return self.state().ready.take();
        };
        let number = number();
        self.state().current = Some(number);
        // Not borrowed: the plugin may ask for another menu from inside.
        let items = list(param, number);
        // One asked for meanwhile has replaced this one, and is taken next.
        (self.state().current == Some(number)).then_some(MenuRequest {
            param,
            position,
            items,
        })
    }

    /// The number the plugin's `menu_items` gives its actions.
    fn listed(&self) -> u64 {
        self.state().listed
    }

    /// Refuses an action that is not of one of the plugin's menus of now, or is of a disabled
    /// entry.
    fn check(&self, action: MenuAction) -> Result<(), Error> {
        let state = self.state();
        if state.current != Some(action.menu()) && state.listed != action.menu() {
            return Err(Error::new(
                ErrorKind::NotFound,
                "run_menu_item: the plugin has no such menu: it has gone, or is another plugin's",
            ));
        }
        if !action.is_enabled() {
            return Err(Error::new(
                ErrorKind::InvalidInput,
                "run_menu_item: the entry is disabled",
            ));
        }
        Ok(())
    }
}

/// The most items a menu listed by the plugin holds, its submenus' with them.
#[cfg(feature = "clap")]
pub(crate) const MAX_ITEMS: usize = 1024;

/// A menu as its items arrive, submenus by their start and their end. A missing end is made at
/// [`finish`](Tree::finish) and an end without a start is dropped.
#[derive(Default)]
pub(crate) struct Tree {
    /// The items of the menu, or of the innermost open submenu.
    items: Vec<MenuItem>,
    /// Each open submenu, with what was around it.
    open: Vec<(String, bool, Vec<MenuItem>)>,
    /// Whether each submenu past [`MenuItem::MAX_DEPTH`] is enabled; its items are in the one
    /// around it.
    flat: Vec<bool>,
}

impl Tree {
    /// Whether every submenu around the next item is enabled.
    pub(crate) fn enabled(&self) -> bool {
        self.open.iter().all(|(_, enabled, _)| *enabled) && self.flat.iter().all(|&e| e)
    }

    pub(crate) fn push(&mut self, item: MenuItem) {
        self.items.push(item);
    }

    pub(crate) fn begin(&mut self, label: String, enabled: bool) {
        if self.open.len() == MenuItem::MAX_DEPTH {
            self.push(MenuItem::Title { label, enabled });
            self.flat.push(enabled);
        } else {
            self.open.push((label, enabled, mem::take(&mut self.items)));
        }
    }

    pub(crate) fn end(&mut self) {
        if self.flat.pop().is_some() {
            return;
        }
        if let Some((label, enabled, around)) = self.open.pop() {
            let items = mem::replace(&mut self.items, around);
            self.items.push(MenuItem::Submenu {
                label,
                enabled,
                items,
            });
        }
    }

    pub(crate) fn finish(mut self) -> Vec<MenuItem> {
        self.flat.clear();
        while !self.open.is_empty() {
            self.end();
        }
        self.items
    }
}

impl Plugin {
    /// Returns the plugin's own entries for a menu your app opens on one of its parameters, or,
    /// with `None`, on the plugin as a whole. Show them among your own, and give the action of the
    /// one your user picks to [`run_menu_item`](Self::run_menu_item).
    ///
    /// The list is empty for a plugin that has none, always for a VST 3 plugin, which cannot be
    /// asked, and always for an [Audio Unit](crate::limits). The actions work as long as the plugin
    /// is loaded. Ask each time you open a menu: the entries can change.
    ///
    /// This is for a menu your app opens. A menu the plugin asks for comes in
    /// [`Notice::MenuRequested`](crate::Notice::MenuRequested).
    ///
    /// # Errors
    ///
    /// [`Refused`](crate::ErrorKind::Refused) if the plugin could not list them.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// # fn example(plugin: &mut tutti_plugin_host::Plugin) -> Result<(), Box<dyn std::error::Error>> {
    /// use tutti_plugin_host::{MenuItem, ParamId};
    ///
    /// for item in plugin.menu_items(Some(ParamId::new(0)))? {
    ///     if let MenuItem::Entry { label, .. } = item {
    ///         println!("{label}");
    ///     }
    /// }
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// # Format details
    ///
    /// CLAP: `context_menu.populate`.
    pub fn menu_items(&mut self, param: Option<ParamId>) -> Result<Vec<MenuItem>, Error> {
        let number = self.menus.listed();
        each_format!(&mut self.loaded, Loaded(plugin) => {
            FormatPlugin::menu_items(plugin, param, number)
        })
    }

    /// Does what an entry of one of the plugin's menus says: a menu it asked for
    /// ([`Notice::MenuRequested`](crate::Notice::MenuRequested)), or the entries of
    /// [`menu_items`](Self::menu_items).
    ///
    /// A menu the plugin asked for takes one choice: after an item of it runs, its other actions
    /// fail too.
    ///
    /// The plugin may do anything here, such as change its values, open a dialog of its own or ask
    /// for another menu, so take its notices afterwards.
    ///
    /// # Errors
    ///
    /// Nothing is run in the first two cases.
    ///
    /// - [`NotFound`](crate::ErrorKind::NotFound): the menu has gone, or the action is another
    ///   plugin's. A menu the plugin asked for is gone once one of its items has run, the plugin
    ///   asks for another, or its editor closes.
    /// - [`InvalidInput`](crate::ErrorKind::InvalidInput): the entry is disabled.
    /// - [`Refused`](crate::ErrorKind::Refused): the plugin said it did not do it.
    ///
    /// A plugin can also fail with another kind.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// # fn example(plugin: &mut tutti_plugin_host::Plugin) -> Result<(), Box<dyn std::error::Error>> {
    /// use tutti_plugin_host::{MenuItem, Notice};
    ///
    /// for notice in plugin.take_notices() {
    ///     if let Notice::MenuRequested(menu) = notice {
    ///         // Show the menu. Here the first entry is picked.
    ///         if let Some(MenuItem::Entry { action, .. }) = menu.items.first() {
    ///             plugin.run_menu_item(*action)?;
    ///         }
    ///     }
    /// }
    /// # Ok(())
    /// # }
    /// ```
    pub fn run_menu_item(&mut self, action: MenuAction) -> Result<(), Error> {
        self.menus.check(action)?;
        let menus = &self.menus;
        each_format!(&mut self.loaded, Loaded(plugin) => {
            FormatPlugin::run_menu_item(plugin, action, menus)
        })
    }
}

impl Controller {
    /// Returns the plugin's entries for a menu your app opens, like [`Plugin::menu_items`].
    ///
    /// # Errors
    ///
    /// The same as [`Plugin::menu_items`].
    ///
    /// # Examples
    ///
    /// ```no_run
    /// # fn example(controller: &mut tutti_plugin_host::Controller) -> Result<(), Box<dyn std::error::Error>> {
    /// let entries = controller.menu_items(None)?;
    /// # Ok(())
    /// # }
    /// ```
    pub fn menu_items(&mut self, param: Option<ParamId>) -> Result<Vec<MenuItem>, Error> {
        let number = self.inner.menus.listed();
        self.binding.menu_items(param, number)
    }

    /// Does what an entry of one of the plugin's menus says, like [`Plugin::run_menu_item`].
    ///
    /// # Errors
    ///
    /// The same as [`Plugin::run_menu_item`].
    ///
    /// # Examples
    ///
    /// ```no_run
    /// # use tutti_plugin_host::{Controller, MenuAction};
    /// # fn example(
    /// #     controller: &mut Controller,
    /// #     picked: MenuAction,
    /// # ) -> Result<(), tutti_plugin_host::Error> {
    /// // `picked` is the action of the entry your user picked in your menu.
    /// controller.run_menu_item(picked)?;
    /// # Ok(())
    /// # }
    /// ```
    pub fn run_menu_item(&mut self, action: MenuAction) -> Result<(), Error> {
        self.inner.menus.check(action)?;
        self.binding.run_menu_item(action, &self.inner.menus)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn submenu(label: &str, items: Vec<MenuItem>) -> MenuItem {
        MenuItem::Submenu {
            label: label.to_owned(),
            enabled: true,
            items,
        }
    }

    #[test]
    fn a_missing_or_extra_end_loses_no_item() {
        let mut tree = Tree::default();
        tree.end();
        tree.push(MenuItem::Separator);
        tree.begin("a".to_owned(), true);
        tree.begin("b".to_owned(), true);
        tree.push(MenuItem::Separator);
        let inner = submenu("b", vec![MenuItem::Separator]);
        assert_eq!(
            tree.finish(),
            [MenuItem::Separator, submenu("a", vec![inner])]
        );
    }

    #[test]
    fn a_submenu_past_the_depth_is_a_title_and_its_items() {
        let deep = MenuItem::MAX_DEPTH + 2;
        let mut tree = Tree::default();
        for level in 0..deep {
            tree.begin(level.to_string(), level != MenuItem::MAX_DEPTH);
        }
        assert!(!tree.enabled(), "a disabled submenu past the depth counts");
        tree.push(MenuItem::Separator);
        for _ in 0..deep {
            tree.end();
        }
        tree.push(MenuItem::Separator);
        let items = tree.finish();
        assert_eq!(items.last(), Some(&MenuItem::Separator), "no end too few");
        let mut level = &items;
        for _ in 0..MenuItem::MAX_DEPTH {
            let MenuItem::Submenu { items, .. } = &level[0] else {
                panic!("a submenu: {level:?}");
            };
            level = items;
        }
        let title = |level: usize, enabled| MenuItem::Title {
            label: level.to_string(),
            enabled,
        };
        assert_eq!(
            *level,
            [
                title(MenuItem::MAX_DEPTH, false),
                title(MenuItem::MAX_DEPTH + 1, true),
                MenuItem::Separator
            ]
        );
    }
}
