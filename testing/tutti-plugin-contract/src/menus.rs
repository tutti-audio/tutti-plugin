//! The plugin's context menus: the one it asks for, which arrives as a notice after its call has returned, and its
//! items for a menu of the app's (CLAP).

use tutti_plugin_types::{
    ErrorKind, MenuAction, MenuItem, MenuPosition, MenuRequest, Notice, ParamId,
};
use tutti_shared_plugin::transcript::{Kind, Record, Saved};

use crate::Format;
use crate::cases::{
    Case, CaseContext, close, controller_transcripts, load, transcripts, trigger_controller,
    trigger_plugin,
};
use crate::events::start;
use crate::hosting::Plugin;
use crate::process::end;
use crate::spec::menu::{AT, items, outline};
use crate::spec::{id, trigger};

pub(crate) fn cases(format: Format) -> Vec<(&'static str, Case)> {
    // Apple's interface has no menus.
    if format == Format::Au {
        return Vec::new();
    }
    let mut list: Vec<(&'static str, Case)> = vec![
        ("a_menu_the_plugin_asks_for_is_a_notice", requested),
        ("the_chosen_item_runs_and_no_other", chosen),
        ("an_action_of_a_replaced_menu_runs_nothing", replaced),
        ("of_two_menus_asked_for_the_app_gets_the_last", twice),
        ("a_disabled_item_is_not_run", disabled),
        ("an_action_of_another_plugin_runs_nothing", another_plugin),
        ("an_item_may_ask_for_another_menu", again),
        ("an_active_plugins_menu_runs", active),
    ];
    match format {
        Format::Clap => list.extend([
            (
                "a_clap_plugin_lists_its_items_for_a_menu_of_the_apps",
                listed as Case,
            ),
            ("listed_and_asked_for_items_live_side_by_side", side_by_side),
        ]),
        Format::Vst3 => list.push(("a_vst3_plugin_is_not_asked_for_items", not_listed)),
        Format::Au => {}
    }
    list
}

/// The parameter of a record of a menu about the whole plugin.
const GLOBAL: u32 = u32::MAX;

fn gain() -> ParamId {
    ParamId::new(id::GAIN)
}

/// The menus asked for among `notices`.
pub(crate) fn menus(notices: Vec<Notice>) -> Vec<MenuRequest> {
    notices
        .into_iter()
        .filter_map(|n| match n {
            Notice::MenuRequested(menu) => Some(menu),
            _ => None,
        })
        .collect()
}

/// The one menu asked for since the last take.
fn menu(plugin: &mut Plugin) -> MenuRequest {
    let mut found = menus(plugin.take_notices());
    assert_eq!(found.len(), 1, "one menu: {found:?}");
    found.remove(0)
}

/// Has the plugin ask for the menu `told` names.
pub(crate) fn ask(plugin: &mut Plugin, told: u8) -> MenuRequest {
    trigger_plugin(plugin, 0, told);
    menu(plugin)
}

/// The action of the entry `label`, at any depth.
pub(crate) fn action(items: &[MenuItem], label: &str) -> MenuAction {
    fn find(items: &[MenuItem], label: &str) -> Option<MenuAction> {
        items.iter().find_map(|item| match item {
            MenuItem::Entry {
                label: found,
                action,
                ..
            } if found == label => Some(*action),
            MenuItem::Submenu { items, .. } => find(items, label),
            _ => None,
        })
    }
    find(items, label).unwrap_or_else(|| panic!("no entry {label}: {items:?}"))
}

fn records(saved: &[Saved]) -> impl Iterator<Item = &Record> {
    saved.iter().flat_map(|saved| &saved.records)
}

/// The entries the plugin ran, as `(action, parameter)`.
fn runs(saved: &[Saved]) -> Vec<(u32, u32)> {
    records(saved)
        .filter(|r| r.kind == Kind::MenuRun)
        .map(|r| (r.id, r.value as u32))
        .collect()
}

pub(crate) fn ran(plugin: &mut Plugin) -> Vec<(u32, u32)> {
    runs(&transcripts(plugin))
}

pub(crate) fn refused(plugin: &mut Plugin, action: MenuAction, kind: ErrorKind) {
    let error = plugin.run_menu_item(action).expect_err("refused");
    assert_eq!(error.kind(), kind, "{error}");
}

/// The plugin's `popup` has returned, accepted, before the app has seen the menu, and nothing in it has run.
fn requested(context: &CaseContext<'_>) {
    let mut plugin = load(context);
    plugin.take_notices();
    trigger_plugin(&mut plugin, 0, trigger::MENU);
    let saved = transcripts(&mut plugin);
    let calls: Vec<(Kind, u32, f64)> = records(&saved)
        .filter(|r| matches!(r.kind, Kind::MenuPopup | Kind::MenuPopulate | Kind::MenuRun))
        .map(|r| (r.kind, r.id, r.value))
        .collect();
    assert_eq!(
        calls.first(),
        Some(&(Kind::MenuPopup, id::GAIN, 1.0)),
        "{calls:?}"
    );
    assert_eq!(runs(&saved), [], "nothing is chosen");

    let request = menu(&mut plugin);
    assert_eq!(request.param, Some(gain()));
    // With no editor in the app's window, what a CLAP plugin gives is a position on a screen.
    let (x, y) = AT;
    let position = match context.format {
        Format::Clap => MenuPosition::Screen { screen: 0, x, y },
        Format::Vst3 => MenuPosition::Window { x, y },
        Format::Au => unreachable!("an Audio Unit has no menus"),
    };
    assert_eq!(request.position, position);
    assert_eq!(outline(&request.items), items(context.format, false));
    assert_eq!(menus(plugin.take_notices()), [], "told once");
    // CLAP's items are read after the plugin's `popup` has returned.
    let after: Vec<Kind> = records(&transcripts(&mut plugin))
        .map(|r| r.kind)
        .filter(|k| matches!(k, Kind::MenuPopup | Kind::MenuPopulate))
        .collect();
    let popups = after.iter().take_while(|&&k| k == Kind::MenuPopup).count();
    assert!(popups > 0, "{after:?}");
    assert_eq!(
        after[popups..].contains(&Kind::MenuPopulate),
        context.format == Format::Clap,
        "{after:?}"
    );
    close(plugin);
}

fn chosen(context: &CaseContext<'_>) {
    let mut plugin = load(context);
    let request = ask(&mut plugin, trigger::MENU);
    plugin
        .run_menu_item(action(&request.items, "Inner"))
        .expect("run");
    assert_eq!(ran(&mut plugin), [(14, id::GAIN)]);
    // A menu takes one choice.
    refused(
        &mut plugin,
        action(&request.items, "First"),
        ErrorKind::NotFound,
    );
    assert_eq!(ran(&mut plugin), [(14, id::GAIN)]);
    close(plugin);
}

fn replaced(context: &CaseContext<'_>) {
    let mut plugin = load(context);
    let old = ask(&mut plugin, trigger::MENU);
    let new = ask(&mut plugin, trigger::MENU_GLOBAL);
    assert_eq!(new.param, None);
    assert_eq!(outline(&new.items), items(context.format, true));
    refused(
        &mut plugin,
        action(&old.items, "First"),
        ErrorKind::NotFound,
    );
    assert_eq!(ran(&mut plugin), []);
    plugin
        .run_menu_item(action(&new.items, "First"))
        .expect("the new menu's");
    assert_eq!(ran(&mut plugin), [(10, GLOBAL)]);
    close(plugin);
}

fn twice(context: &CaseContext<'_>) {
    let mut plugin = load(context);
    let request = ask(&mut plugin, trigger::MENU_TWICE);
    assert_eq!(request.param, Some(gain()));
    plugin
        .run_menu_item(action(&request.items, "First"))
        .expect("run");
    assert_eq!(ran(&mut plugin), [(10, id::GAIN)]);
    close(plugin);
}

fn disabled(context: &CaseContext<'_>) {
    let mut plugin = load(context);
    let request = ask(&mut plugin, trigger::MENU);
    refused(
        &mut plugin,
        action(&request.items, "Disabled"),
        ErrorKind::InvalidInput,
    );
    // An entry of a disabled submenu, which VST 3 cannot say one is.
    if context.format == Format::Clap {
        refused(
            &mut plugin,
            action(&request.items, "Inside"),
            ErrorKind::InvalidInput,
        );
    }
    assert_eq!(ran(&mut plugin), []);
    plugin
        .run_menu_item(action(&request.items, "First"))
        .expect("a refused choice leaves the menu");
    assert_eq!(ran(&mut plugin), [(10, id::GAIN)]);
    close(plugin);
}

fn another_plugin(context: &CaseContext<'_>) {
    let mut first = load(context);
    let mut second = load(context);
    let of_first = ask(&mut first, trigger::MENU);
    let of_second = ask(&mut second, trigger::MENU);
    refused(
        &mut second,
        action(&of_first.items, "First"),
        ErrorKind::NotFound,
    );
    assert_eq!(ran(&mut second), []);
    second
        .run_menu_item(action(&of_second.items, "First"))
        .expect("its own");
    assert_eq!(ran(&mut first), []);
    close(first);
    close(second);
}

fn again(context: &CaseContext<'_>) {
    let mut plugin = load(context);
    let request = ask(&mut plugin, trigger::MENU);
    plugin
        .run_menu_item(action(&request.items, "Again"))
        .expect("run");
    let next = menu(&mut plugin);
    assert_eq!(next.param, None);
    plugin
        .run_menu_item(action(&next.items, "Last"))
        .expect("the menu asked for from inside");
    assert_eq!(ran(&mut plugin), [(15, id::GAIN), (18, GLOBAL)]);
    close(plugin);
}

fn active(context: &CaseContext<'_>) {
    let (mut controller, processor) = start(context, 0);
    controller.take_notices();
    trigger_controller(&mut controller, 0, trigger::MENU, None);
    let found = menus(controller.take_notices());
    let [request] = &found[..] else {
        panic!("one menu: {found:?}");
    };
    assert_eq!(outline(&request.items), items(context.format, false));
    controller
        .run_menu_item(action(&request.items, "First"))
        .expect("run");
    assert_eq!(
        runs(&controller_transcripts(&mut controller)),
        [(10, id::GAIN)]
    );
    let listed = controller.menu_items(Some(gain())).expect("listed");
    assert_eq!(listed.is_empty(), context.format == Format::Vst3);
    end(controller, processor);
}

fn listed(context: &CaseContext<'_>) {
    let mut plugin = load(context);
    let of_gain = plugin.menu_items(Some(gain())).expect("listed");
    assert_eq!(outline(&of_gain), items(context.format, false));
    let of_plugin = plugin.menu_items(None).expect("listed");
    assert_eq!(outline(&of_plugin), items(context.format, true));
    // Listed actions run as often as the app likes, each about what it was listed for.
    for _ in 0..2 {
        plugin
            .run_menu_item(action(&of_gain, "First"))
            .expect("run");
    }
    plugin
        .run_menu_item(action(&of_plugin, "Inner"))
        .expect("run");
    refused(
        &mut plugin,
        action(&of_gain, "Disabled"),
        ErrorKind::InvalidInput,
    );
    assert_eq!(
        ran(&mut plugin),
        [(10, id::GAIN), (10, id::GAIN), (14, GLOBAL)]
    );
    let mut other = load(context);
    refused(&mut other, action(&of_gain, "First"), ErrorKind::NotFound);
    assert_eq!(ran(&mut other), []);
    close(other);
    close(plugin);
}

fn side_by_side(context: &CaseContext<'_>) {
    let mut plugin = load(context);
    let before = plugin.menu_items(None).expect("listed");
    let request = ask(&mut plugin, trigger::MENU);
    plugin
        .run_menu_item(action(&before, "First"))
        .expect("a listed item, with a menu asked for");
    plugin.menu_items(None).expect("listed");
    plugin
        .run_menu_item(action(&request.items, "Inner"))
        .expect("the menu asked for is still there");
    plugin
        .run_menu_item(action(&before, "Last"))
        .expect("and the listed one");
    assert_eq!(
        ran(&mut plugin),
        [(10, GLOBAL), (14, id::GAIN), (18, GLOBAL)]
    );
    close(plugin);
}

fn not_listed(context: &CaseContext<'_>) {
    let mut plugin = load(context);
    assert_eq!(plugin.menu_items(Some(gain())).expect("an answer"), []);
    assert_eq!(plugin.menu_items(None).expect("an answer"), []);
    close(plugin);
}
