//! The context menu the plugin asks for ([`trigger::MENU`](super::trigger::MENU)) and lists for the host's own
//! (CLAP's `populate`): the same items in both formats.

use super::spec::GAIN;
use super::trigger;

/// The action of an entry that asks for another menu, a global one, when it runs.
pub(crate) const AGAIN: u32 = 15;
/// The action of an entry that, in CLAP, says the plugin's window has closed when it runs.
pub(crate) const CLOSE: u32 = 16;

/// Where the plugin asks for its menus.
pub(crate) const AT: (i32, i32) = (30, 40);

/// One item, in the order the plugin adds them.
pub(crate) enum Item {
    Entry {
        label: &'static str,
        action: u32,
        enabled: bool,
        checked: bool,
    },
    /// CLAP's check entry, unchecked; in VST 3 a plain entry.
    Unchecked {
        label: &'static str,
        action: u32,
    },
    Separator,
    /// CLAP alone has titles. Its text names what the menu is about.
    Title,
    Begin {
        label: &'static str,
        enabled: bool,
    },
    End,
}

const fn entry(label: &'static str, action: u32) -> Item {
    Item::Entry {
        label,
        action,
        enabled: true,
        checked: false,
    }
}

/// An end with no submenu to end comes first, and the last submenu has no end.
pub(crate) const ITEMS: [Item; 20] = [
    Item::End,
    Item::Title,
    entry("First", 10),
    Item::Entry {
        label: "On",
        action: 11,
        enabled: true,
        checked: true,
    },
    Item::Unchecked {
        label: "Off",
        action: 12,
    },
    Item::Entry {
        label: "Disabled",
        action: 13,
        enabled: false,
        checked: false,
    },
    Item::Separator,
    Item::Begin {
        label: "More",
        enabled: true,
    },
    entry("Inner", 14),
    Item::Begin {
        label: "Deeper",
        enabled: true,
    },
    entry("Again", AGAIN),
    Item::End,
    Item::End,
    Item::Begin {
        label: "Locked",
        enabled: false,
    },
    entry("Inside", 17),
    Item::End,
    entry("Close", CLOSE),
    Item::Begin {
        label: "Open",
        enabled: true,
    },
    entry("Last", 18),
    Item::Separator,
];

/// The parameters of the menus `told` asks for, in order; `None` for a menu about the whole plugin.
pub(crate) fn asked(told: u8) -> &'static [Option<u32>] {
    match told {
        trigger::MENU => &[Some(GAIN)],
        trigger::MENU_GLOBAL => &[None],
        trigger::MENU_TWICE => &[None, Some(GAIN)],
        _ => &[],
    }
}
