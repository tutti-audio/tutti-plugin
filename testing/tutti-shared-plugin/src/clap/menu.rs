//! `clap.context-menu`: the plugin's items and what they do, and the menus it asks its host to pop up.

use std::ffi::{CString, c_void};

use clap_sys::ext::context_menu::{
    CLAP_CONTEXT_MENU_ITEM_BEGIN_SUBMENU, CLAP_CONTEXT_MENU_ITEM_CHECK_ENTRY,
    CLAP_CONTEXT_MENU_ITEM_END_SUBMENU, CLAP_CONTEXT_MENU_ITEM_ENTRY,
    CLAP_CONTEXT_MENU_ITEM_SEPARATOR, CLAP_CONTEXT_MENU_ITEM_TITLE,
    CLAP_CONTEXT_MENU_TARGET_KIND_GLOBAL, CLAP_CONTEXT_MENU_TARGET_KIND_PARAM,
    CLAP_EXT_CONTEXT_MENU, clap_context_menu_builder, clap_context_menu_check_entry,
    clap_context_menu_entry, clap_context_menu_item_title, clap_context_menu_submenu,
    clap_context_menu_target, clap_host_context_menu, clap_plugin_context_menu,
};
use clap_sys::ext::gui::{CLAP_EXT_GUI, clap_host_gui};
use clap_sys::host::clap_host;
use clap_sys::id::clap_id;
use clap_sys::plugin::clap_plugin;

use super::notices::extension;
use super::plugin::Instance;
use crate::core::Core;
use crate::core::menu::{self, AGAIN, CLOSE, ITEMS, Item};
use crate::transcript::Kind;

pub(super) static TABLE: clap_plugin_context_menu = clap_plugin_context_menu {
    populate: Some(populate),
    perform: Some(perform),
};

/// The parameter a target names, as the transcript has it: `u32::MAX` for none.
///
/// # Safety
///
/// `target` is null or a live target.
unsafe fn about(target: *const clap_context_menu_target) -> u32 {
    // SAFETY: the caller's contract.
    match unsafe { target.as_ref() } {
        Some(t) if t.kind == CLAP_CONTEXT_MENU_TARGET_KIND_PARAM => t.id,
        _ => u32::MAX,
    }
}

unsafe extern "C" fn populate(
    plugin: *const clap_plugin,
    target: *const clap_context_menu_target,
    builder: *const clap_context_menu_builder,
) -> bool {
    // SAFETY: the host calls with its live plugin, target and builder.
    let (core, param, builder) =
        unsafe { (&Instance::of(plugin).core, about(target), builder.as_ref()) };
    core.note(Kind::MenuPopulate, param, 0.0);
    let Some((builder, add)) = builder.and_then(|b| b.add_item.map(|add| (b, add))) else {
        return false;
    };
    let send = |kind, data: *const c_void| {
        // SAFETY: the builder's own function, with the data of the kind, live for the call.
        unsafe { add(builder, kind, data) };
    };
    for item in &ITEMS {
        let text = |label: &str| CString::new(label).unwrap_or_default();
        match *item {
            Item::Entry {
                label,
                action,
                enabled,
                checked,
            } => {
                let label = text(label);
                if checked {
                    let data = clap_context_menu_check_entry {
                        label: label.as_ptr(),
                        is_enabled: enabled,
                        is_checked: true,
                        action_id: action,
                    };
                    send(CLAP_CONTEXT_MENU_ITEM_CHECK_ENTRY, (&raw const data).cast());
                } else {
                    let data = clap_context_menu_entry {
                        label: label.as_ptr(),
                        is_enabled: enabled,
                        action_id: action,
                    };
                    send(CLAP_CONTEXT_MENU_ITEM_ENTRY, (&raw const data).cast());
                }
            }
            Item::Unchecked { label, action } => {
                let label = text(label);
                let data = clap_context_menu_check_entry {
                    label: label.as_ptr(),
                    is_enabled: true,
                    is_checked: false,
                    action_id: action,
                };
                send(CLAP_CONTEXT_MENU_ITEM_CHECK_ENTRY, (&raw const data).cast());
            }
            Item::Separator => send(CLAP_CONTEXT_MENU_ITEM_SEPARATOR, std::ptr::null()),
            Item::Title => {
                let title = text(if param == u32::MAX { "Plugin" } else { "Param" });
                let data = clap_context_menu_item_title {
                    title: title.as_ptr(),
                    is_enabled: true,
                };
                send(CLAP_CONTEXT_MENU_ITEM_TITLE, (&raw const data).cast());
            }
            Item::Begin { label, enabled } => {
                let label = text(label);
                let data = clap_context_menu_submenu {
                    label: label.as_ptr(),
                    is_enabled: enabled,
                };
                send(
                    CLAP_CONTEXT_MENU_ITEM_BEGIN_SUBMENU,
                    (&raw const data).cast(),
                );
            }
            Item::End => send(CLAP_CONTEXT_MENU_ITEM_END_SUBMENU, std::ptr::null()),
        }
    }
    true
}

unsafe extern "C" fn perform(
    plugin: *const clap_plugin,
    target: *const clap_context_menu_target,
    action: clap_id,
) -> bool {
    // SAFETY: the host calls with its live plugin and target.
    let (instance, param) = unsafe { (Instance::of(plugin), about(target)) };
    instance.core.note(Kind::MenuRun, action, f64::from(param));
    let host = instance.host;
    match action {
        AGAIN => {
            // SAFETY: the host passed at creation is live, and `perform` is a main-thread call.
            unsafe { popup(&instance.core, host, None) };
        }
        CLOSE => {
            // SAFETY: as above; the pointer is the host's table, or null.
            let gui = unsafe { extension::<clap_host_gui>(host, CLAP_EXT_GUI) };
            if let Some(closed) = gui.and_then(|t| t.closed) {
                // SAFETY: the host's own function with its own pointer.
                unsafe { closed(host, true) };
            }
        }
        _ => {}
    }
    true
}

/// Asks the host to pop up a menu about `param`, and records its answer.
///
/// # Safety
///
/// `host` is the live host the plugin was created with, on its main thread.
unsafe fn popup(core: &Core, host: *const clap_host, param: Option<u32>) {
    // SAFETY: the caller's contract; the pointer is the host's table, or null.
    let table = unsafe { extension::<clap_host_context_menu>(host, CLAP_EXT_CONTEXT_MENU) };
    let Some((can, popup)) = table.and_then(|t| Some((t.can_popup?, t.popup?))) else {
        return;
    };
    let target = clap_context_menu_target {
        kind: match param {
            Some(_) => CLAP_CONTEXT_MENU_TARGET_KIND_PARAM,
            None => CLAP_CONTEXT_MENU_TARGET_KIND_GLOBAL,
        },
        id: param.unwrap_or(0),
    };
    let (x, y) = menu::AT;
    // SAFETY: the host's own functions with its own pointer and a live target.
    let popped = unsafe { can(host) && popup(host, &target, 0, x, y) };
    core.note(
        Kind::MenuPopup,
        param.unwrap_or(u32::MAX),
        f64::from(u8::from(popped)),
    );
}

/// Asks for the menus `told` names.
///
/// # Safety
///
/// As [`popup`].
pub(super) unsafe fn ask(core: &Core, host: *const clap_host, told: u8) {
    for &param in menu::asked(told) {
        // SAFETY: the caller's contract.
        unsafe { popup(core, host, param) };
    }
}
