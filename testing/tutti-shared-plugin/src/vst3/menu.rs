//! The plugin's side of `ivstcontextmenu.h`: the menus it asks `IComponentHandler3` for, and the target of their items.

use std::sync::Arc;
use std::sync::atomic::{AtomicPtr, Ordering};

use tutti_vst3_sys::Steinberg::Vst::{
    IComponentHandler, IComponentHandler3, IComponentHandler3Trait, IContextMenuItem,
    IContextMenuTarget, IContextMenuTargetTrait, IContextMenuTrait,
};
use tutti_vst3_sys::Steinberg::{kResultOk, tresult};
use tutti_vst3_sys::{Class, ComRef, ComWrapper};

use crate::core::Core;
use crate::core::menu::{self, AGAIN, ITEMS, Item};
use crate::transcript::Kind;

/// The flags of `IContextMenuItem`.
const SEPARATOR: i32 = 1;
const DISABLED: i32 = 2;
const CHECKED: i32 = 4;
const GROUP_START: i32 = 8 | DISABLED;
const GROUP_END: i32 = 16 | SEPARATOR;

/// What runs the items of one menu.
struct Target {
    core: Arc<Core>,
    /// The handler the menu came from, which the host keeps alive as long as the controller.
    handler: AtomicPtr<IComponentHandler>,
    /// The parameter the menu is about, `u32::MAX` for none.
    param: u32,
}

impl Class for Target {
    type Interfaces = (IContextMenuTarget,);
}

impl IContextMenuTargetTrait for Target {
    unsafe fn executeMenuItem(&self, tag: i32) -> tresult {
        let action = tag as u32;
        self.core.note(Kind::MenuRun, action, f64::from(self.param));
        if action == AGAIN {
            // SAFETY: the host runs an item on its main thread, with the handler live.
            unsafe { popup(&self.core, self.handler.load(Ordering::Acquire), None) };
        }
        kResultOk
    }
}

fn item(name: &str, tag: u32, flags: i32) -> IContextMenuItem {
    // SAFETY: a plain C struct, for which zeroes are a value.
    let mut item: IContextMenuItem = unsafe { std::mem::zeroed() };
    super::fill_wide(&mut item.name, name);
    item.tag = tag as i32;
    item.flags = flags;
    item
}

/// Makes a menu about `param`, adds the items and pops it up, and records the host's answer.
///
/// # Safety
///
/// `handler` is null or the live one the host set, on its main thread.
unsafe fn popup(core: &Arc<Core>, handler: *mut IComponentHandler, param: Option<u32>) {
    // SAFETY: the caller's contract.
    let Some(menus) =
        unsafe { ComRef::from_raw(handler) }.and_then(|h| h.cast::<IComponentHandler3>())
    else {
        return;
    };
    let id = param.unwrap_or(u32::MAX);
    let at = param.as_ref().map_or(std::ptr::null(), std::ptr::from_ref);
    // SAFETY: a null view, and null or a live parameter id; the menu returned is the plugin's to release.
    let Some(made) = (unsafe {
        tutti_vst3_sys::ComPtr::from_raw(menus.createContextMenu(std::ptr::null_mut(), at))
    }) else {
        return;
    };
    let Some(target) = ComWrapper::new(Target {
        core: Arc::clone(core),
        handler: AtomicPtr::new(handler),
        param: id,
    })
    .to_com_ptr::<IContextMenuTarget>() else {
        return;
    };
    for each in &ITEMS {
        let (item, runs) = match *each {
            Item::Entry {
                label,
                action,
                enabled,
                checked,
            } => {
                let flags = if enabled { 0 } else { DISABLED } | if checked { CHECKED } else { 0 };
                (item(label, action, flags), true)
            }
            Item::Unchecked { label, action } => (item(label, action, 0), true),
            Item::Separator => (item("", 0, SEPARATOR), false),
            Item::Title => continue,
            // A group's flags disable it, so a submenu cannot be said to be.
            Item::Begin { label, .. } => (item(label, 0, GROUP_START), false),
            Item::End => (item("", 0, GROUP_END), false),
        };
        let target = if runs {
            target.as_ptr()
        } else {
            std::ptr::null_mut()
        };
        // SAFETY: a live item, and the live target or none.
        unsafe { made.addItem(&item, target) };
    }
    let (x, y) = menu::AT;
    // SAFETY: the live menu.
    let popped = unsafe { made.popup(x, y) } == kResultOk;
    core.note(Kind::MenuPopup, id, f64::from(u8::from(popped)));
}

/// Asks for the menus `told` names.
///
/// # Safety
///
/// As [`popup`].
pub(super) unsafe fn ask(core: &Arc<Core>, handler: *mut IComponentHandler, told: u8) {
    for &param in menu::asked(told) {
        // SAFETY: the caller's contract.
        unsafe { popup(core, handler, param) };
    }
}
