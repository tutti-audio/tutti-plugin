//! Context menus: what a plugin asks its host to show, and what it offers for the host's own menus.

use tutti_param::ParamId;

/// A plugin's request that your app show a context menu, in
/// [`Notice::MenuRequested`](crate::Notice::MenuRequested).
///
/// The plugin does not wait for the menu: its call has returned before you get this. Show the menu
/// when you like, and give the [`action`](MenuItem::Entry::action) of the entry your user picks to
/// `run_menu_item`. There is nothing to call if your user picks none. You may add entries of your
/// own, such as ones about [`param`](Self::param).
///
/// A plugin has one such menu at a time. Its actions work until the first of these: an item of it
/// is run, the plugin asks for another menu, its editor closes, or the plugin is closed. After that
/// they fail with [`ErrorKind::NotFound`](crate::ErrorKind::NotFound) and run nothing.
///
/// A plugin's window is a native window, which covers what your app draws at the same place. Show
/// the menu in a window of its own, or as a native menu.
///
/// # Examples
///
/// ```
/// use tutti_plugin_types::{MenuItem, MenuRequest, Notice};
///
/// /// The text of each top-level entry of the menu `notice` asks for.
/// fn labels(notice: &Notice) -> Vec<&str> {
///     let Notice::MenuRequested(MenuRequest { items, .. }) = notice else {
///         return Vec::new();
///     };
///     items
///         .iter()
///         .filter_map(|item| match item {
///             MenuItem::Entry { label, .. } => Some(label.as_str()),
///             _ => None,
///         })
///         .collect()
/// }
/// assert!(labels(&Notice::StateDirty).is_empty());
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct MenuRequest {
    /// The parameter the menu is about, or `None` for one about the plugin as a whole.
    pub param: Option<ParamId>,
    /// Where the plugin wants the menu.
    pub position: MenuPosition,
    /// The plugin's own entries. It can be empty: the plugin then wants only what your app puts in
    /// such a menu.
    pub items: Vec<MenuItem>,
}

/// Where a plugin wants its context menu.
///
/// # Examples
///
/// ```
/// use tutti_plugin_types::MenuPosition;
///
/// /// The position on the screen, given where the plugin's window is on it.
/// fn on_screen(position: MenuPosition, window: (i32, i32)) -> (i32, i32) {
///     match position {
///         MenuPosition::Window { x, y } => (window.0 + x, window.1 + y),
///         MenuPosition::Screen { x, y, .. } => (x, y),
///     }
/// }
/// assert_eq!(on_screen(MenuPosition::Window { x: 4, y: 8 }, (100, 100)), (104, 108));
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum MenuPosition {
    /// Relative to the top left of the plugin's window.
    Window {
        /// To the right.
        x: i32,
        /// Down.
        y: i32,
    },
    /// On a screen. Only a CLAP plugin asks for this, when its editor is not open: its menu comes
    /// from a window of its own.
    Screen {
        /// The index of the screen, as the plugin gives it.
        screen: i32,
        /// The column on that screen.
        x: i32,
        /// The row on that screen.
        y: i32,
    },
}

/// One item of a plugin's context menu.
///
/// # Examples
///
/// Printing a menu as text:
///
/// ```
/// use tutti_plugin_types::MenuItem;
///
/// fn print(items: &[MenuItem], indent: usize) {
///     for item in items {
///         match item {
///             MenuItem::Entry { label, enabled, checked, .. } => {
///                 let mark = if *checked == Some(true) { "x" } else { " " };
///                 let greyed = if *enabled { "" } else { " (disabled)" };
///                 println!("{:indent$}[{mark}] {label}{greyed}", "");
///             }
///             MenuItem::Separator => println!("{:indent$}---", ""),
///             MenuItem::Title { label, .. } => println!("{:indent$}{label}:", ""),
///             MenuItem::Submenu { label, items, .. } => {
///                 println!("{:indent$}{label} >", "");
///                 print(items, indent + 2);
///             }
///             _ => {}
///         }
///     }
/// }
/// print(&[MenuItem::Separator], 0);
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[non_exhaustive]
pub enum MenuItem {
    /// An entry your user can pick.
    Entry {
        /// Its text.
        label: String,
        /// Whether your user can pick it: false also inside a disabled submenu. Show a disabled one
        /// greyed out.
        enabled: bool,
        /// `Some` for an entry that shows whether something is on, with whether it is. VST 3 marks
        /// only what is on, so its entries are `Some(true)` or `None`.
        checked: Option<bool>,
        /// What `run_menu_item` takes to do what the entry says.
        action: MenuAction,
    },
    /// A line between groups of entries.
    Separator,
    /// A heading, which cannot be picked. Only CLAP has these.
    Title {
        /// Its text.
        label: String,
        /// Whether to show it as enabled.
        enabled: bool,
    },
    /// A menu inside the menu.
    Submenu {
        /// Its text.
        label: String,
        /// Whether your user can open it. The entries of a disabled one cannot be run.
        enabled: bool,
        /// Its items. Submenus are at most [`MAX_DEPTH`](Self::MAX_DEPTH) deep.
        items: Vec<MenuItem>,
    },
}

impl MenuItem {
    /// How deep submenus go. A plugin's submenu that would be deeper is given as a
    /// [`Title`](Self::Title) followed by its items.
    pub const MAX_DEPTH: usize = 8;
}

/// What picking a [`MenuItem::Entry`] does. Give it to `run_menu_item` of the plugin it came from.
///
/// It names that plugin and the menu it is from, so it can do nothing but what its entry says:
/// given to another plugin, or once its menu has gone, it fails.
///
/// # Examples
///
/// ```
/// use tutti_plugin_types::{MenuAction, MenuItem};
///
/// /// What picking the entry `label` does.
/// fn action(items: &[MenuItem], label: &str) -> Option<MenuAction> {
///     items.iter().find_map(|item| match item {
///         MenuItem::Entry { label: found, action, .. } if found == label => Some(*action),
///         _ => None,
///     })
/// }
/// assert!(action(&[MenuItem::Separator], "Reset").is_none());
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct MenuAction {
    menu: u64,
    param: Option<ParamId>,
    item: u32,
    enabled: bool,
}

impl MenuAction {
    /// Creates an action. A host uses this; your app gets actions from a plugin's menus.
    ///
    /// `menu` is a number no other menu of any plugin has, `param` is what the menu is about,
    /// `item` is the number the format picks the entry by, and `enabled` is whether it can be run.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_plugin_types::{MenuAction, ParamId};
    ///
    /// let action = MenuAction::new(41, Some(ParamId::new(7)), 2, true);
    /// assert_eq!(action.item(), 2);
    /// assert!(action.is_enabled());
    /// ```
    #[must_use]
    pub fn new(menu: u64, param: Option<ParamId>, item: u32, enabled: bool) -> MenuAction {
        MenuAction {
            menu,
            param,
            item,
            enabled,
        }
    }

    /// The number of the menu it is from. A host uses this.
    #[must_use]
    pub fn menu(&self) -> u64 {
        self.menu
    }

    /// What its menu is about. A host uses this.
    #[must_use]
    pub fn param(&self) -> Option<ParamId> {
        self.param
    }

    /// The number the format picks the entry by. A host uses this.
    #[must_use]
    pub fn item(&self) -> u32 {
        self.item
    }

    /// Whether it can be run: false for a disabled entry, and one in a disabled submenu. A host
    /// uses this.
    #[must_use]
    pub fn is_enabled(&self) -> bool {
        self.enabled
    }
}
