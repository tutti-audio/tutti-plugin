//! A context menu a plugin asks for while the app shows it: nothing waits for the app's choice, neither in the server
//! nor in the client. The contract's cases check what the menu holds and what its items do.

use tutti_plugin_client::{
    ErrorKind, MenuItem, MenuRequest, Notice, Plugin, Reports, StatePurpose,
};

use crate::script::telling;
use crate::support::*;

/// The test plugin's script values that ask for a menu for `Gain`, and for one about the plugin.
const MENU: u8 = 96;
const MENU_GLOBAL: u8 = 97;

/// Has the plugin ask for a menu from inside a restore, whose reply arrives with the menu not yet looked at.
fn ask(plugin: &mut Plugin, reports: &mut Reports, told: u8) -> MenuRequest {
    get(plugin.restore(&telling(told), StatePurpose::Project));
    taken(reports)
        .into_iter()
        .find_map(|notice| match notice {
            Notice::MenuRequested(menu) => Some(menu),
            _ => None,
        })
        .expect("a menu")
}

#[test]
fn calls_are_answered_and_the_plugin_closes_with_its_menu_open() {
    let (plugin_files, server) = (PluginFiles::new(), server());
    for format in FORMATS {
        let file = plugin_files.shared(format);
        let (mut plugin, mut reports) = reported(&server, &file, &host());
        let old = ask(&mut plugin, &mut reports, MENU);
        // The app may call the plugin while its menu is open, which may ask for another.
        get(plugin.save(StatePurpose::Project));
        let new = ask(&mut plugin, &mut reports, MENU_GLOBAL);
        let entry = |menu: &MenuRequest| {
            menu.items.iter().find_map(|item| match item {
                MenuItem::Entry { action, .. } => Some(*action),
                _ => None,
            })
        };
        let gone = answer(plugin.run_menu_item(entry(&old).expect("an entry")))
            .expect_err("the old menu's");
        assert_eq!(gone.kind(), ErrorKind::NotFound, "{format}: {gone}");
        get(plugin.run_menu_item(entry(&new).expect("an entry")));

        ask(&mut plugin, &mut reports, MENU);
        get(plugin.close());
        // The server has survived, and hosts the next.
        let (mut next, mut next_reports) = reported(&server, &file, &host());
        ask(&mut next, &mut next_reports, MENU);
        drop(next);
        get(load(&server, &file).close());
    }
    assert_eq!(server.exit_status(), None);
}
