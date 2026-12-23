//! `clap.gui`: an editor that makes no window, records each call and asks its host what a trigger names.

use std::ffi::{c_char, c_void};

use clap_sys::ext::gui::{
    CLAP_EXT_GUI, CLAP_WINDOW_API_COCOA, CLAP_WINDOW_API_WIN32, CLAP_WINDOW_API_X11,
    clap_gui_resize_hints, clap_host_gui, clap_plugin_gui, clap_window,
};
use clap_sys::host::clap_host;
use clap_sys::plugin::clap_plugin;

use super::is_id;
use super::plugin::Instance;
use crate::core::editor::{self, system};
use crate::core::{Core, trigger};
use crate::transcript::Kind;

static TABLE: clap_plugin_gui = clap_plugin_gui {
    is_api_supported: Some(is_api_supported),
    get_preferred_api: None,
    create: Some(create),
    destroy: Some(destroy),
    set_scale: Some(set_scale),
    get_size: Some(get_size),
    can_resize: Some(can_resize),
    get_resize_hints: Some(get_resize_hints),
    adjust_size: Some(adjust_size),
    set_size: Some(set_size),
    set_parent: Some(set_parent),
    set_transient: Some(set_transient),
    suggest_title: None,
    show: Some(show),
    hide: Some(hide),
};

pub(super) fn table() -> *const c_void {
    (&raw const TABLE).cast()
}

/// The window system CLAP names `api`, 0 for one the test plugin does not know.
///
/// # Safety
///
/// `api` is null or a NUL-terminated string.
unsafe fn system_of(api: *const c_char) -> u32 {
    [
        (CLAP_WINDOW_API_WIN32, system::WIN32),
        (CLAP_WINDOW_API_COCOA, system::COCOA),
        (CLAP_WINDOW_API_X11, system::X11),
    ]
    .into_iter()
    // SAFETY: the caller's contract.
    .find(|&(name, _)| unsafe { is_id(api, name) })
    .map_or(0, |(_, code)| code)
}

/// # Safety
///
/// `plugin` is a pointer `create_plugin` returned that `destroy` has not consumed.
unsafe fn core<'a>(plugin: *const clap_plugin) -> &'a Core {
    // SAFETY: the caller's contract.
    unsafe { &Instance::of(plugin).core }
}

unsafe extern "C" fn is_api_supported(
    plugin: *const clap_plugin,
    api: *const c_char,
    is_floating: bool,
) -> bool {
    // SAFETY: the host passes its own plugin and a NUL-terminated name.
    let (core, code) = unsafe { (core(plugin), system_of(api)) };
    !is_floating && code == system::NATIVE && core.trigger() != trigger::EDITOR_OTHER_SYSTEM
}

unsafe extern "C" fn create(
    plugin: *const clap_plugin,
    api: *const c_char,
    is_floating: bool,
) -> bool {
    // SAFETY: the host passes its own plugin and a name or null.
    let (core, code) = unsafe { (core(plugin), system_of(api)) };
    core.note(Kind::EditorCreate, code, f64::from(u8::from(is_floating)));
    core.set_editor_size(editor::SIZE);
    true
}

unsafe extern "C" fn destroy(plugin: *const clap_plugin) {
    // SAFETY: the host passes its own plugin.
    let core = unsafe { core(plugin) };
    core.note(Kind::EditorDestroy, 0, 0.0);
    core.leave_window();
}

unsafe extern "C" fn set_scale(plugin: *const clap_plugin, scale: f64) -> bool {
    // SAFETY: the host passes its own plugin.
    let core = unsafe { core(plugin) };
    core.note(Kind::EditorScale, 0, scale);
    core.scaled(scale);
    core.trigger() != trigger::EDITOR_REFUSE_SCALE
}

unsafe extern "C" fn get_size(
    plugin: *const clap_plugin,
    width: *mut u32,
    height: *mut u32,
) -> bool {
    // SAFETY: the host passes its own plugin and two writable sides.
    let (core, width, height) = unsafe { (core(plugin), width.as_mut(), height.as_mut()) };
    let (Some(width), Some(height)) = (width, height) else {
        return false;
    };
    core.note(Kind::EditorSize, 0, 0.0);
    (*width, *height) = core.editor_size();
    if core.trigger() == trigger::EDITOR_OVERFLOW {
        *width = 1 << 31;
    }
    true
}

unsafe extern "C" fn can_resize(plugin: *const clap_plugin) -> bool {
    // SAFETY: the host passes its own plugin.
    unsafe { core(plugin) }.note(Kind::EditorCanResize, 0, 0.0);
    true
}

unsafe extern "C" fn get_resize_hints(
    _plugin: *const clap_plugin,
    _hints: *mut clap_gui_resize_hints,
) -> bool {
    false
}

unsafe extern "C" fn adjust_size(
    plugin: *const clap_plugin,
    width: *mut u32,
    height: *mut u32,
) -> bool {
    // SAFETY: the host passes its own plugin and two writable sides.
    let (core, width, height) = unsafe { (core(plugin), width.as_mut(), height.as_mut()) };
    let (Some(width), Some(height)) = (width, height) else {
        return false;
    };
    core.note(Kind::EditorAdjust, *width, f64::from(*height));
    (*width, *height) = editor::adjusted(*width, *height);
    true
}

unsafe extern "C" fn set_size(plugin: *const clap_plugin, width: u32, height: u32) -> bool {
    // SAFETY: the host passes its own plugin.
    let core = unsafe { core(plugin) };
    core.note(Kind::EditorSetSize, width, f64::from(height));
    core.set_editor_size((width, height));
    true
}

unsafe extern "C" fn set_parent(plugin: *const clap_plugin, window: *const clap_window) -> bool {
    // SAFETY: the host passes its own plugin and a window or null.
    let (core, window) = unsafe { (core(plugin), window.as_ref()) };
    let Some(window) = window else {
        return false;
    };
    #[allow(
        clippy::unnecessary_cast,
        reason = "an X window id is a C `unsigned long`: 32 bits on Windows"
    )]
    // SAFETY: the api names the field of the union that is set.
    let (code, handle) = unsafe {
        let code = system_of(window.api);
        let handle = match code {
            system::X11 => window.specific.x11 as u64,
            _ => window.specific.ptr as u64,
        };
        (code, handle)
    };
    core.note(Kind::EditorParent, code, handle as f64);
    if core.trigger() == trigger::EDITOR_REFUSE_PARENT {
        return false;
    }
    core.take_window(handle);
    true
}

unsafe extern "C" fn set_transient(
    _plugin: *const clap_plugin,
    _window: *const clap_window,
) -> bool {
    false
}

unsafe extern "C" fn show(plugin: *const clap_plugin) -> bool {
    // SAFETY: the host passes its own plugin.
    let core = unsafe { core(plugin) };
    core.note(Kind::EditorShow, 0, 0.0);
    core.trigger() != trigger::EDITOR_REFUSE_SHOW
}

unsafe extern "C" fn hide(_plugin: *const clap_plugin) -> bool {
    true
}

/// Asks the host what the trigger `told` names of the editor, recording the answer. A host without `clap.gui` is not
/// asked.
///
/// # Safety
///
/// `host` is the live host the plugin was created with, on its main thread.
pub(super) unsafe fn ask(core: &Core, host: *const clap_host, told: u8) {
    // SAFETY: the caller's contract; a `clap.gui` pointer is a `clap_host_gui` of the host's, or null.
    let table = unsafe {
        host.as_ref().and_then(|h| h.get_extension).and_then(|get| {
            get(host, CLAP_EXT_GUI.as_ptr())
                .cast::<clap_host_gui>()
                .as_ref()
        })
    };
    let Some(table) = table else {
        return;
    };
    let (width, height) = editor::ASKED;
    let address = host as usize;
    let request = |call: Option<unsafe extern "C" fn(*const clap_host) -> bool>,
                   host: *const clap_host| {
        // SAFETY: the host's own function with its own pointer.
        call.is_some_and(|call| unsafe { call(host) })
    };
    let (id, answer) = match told {
        trigger::EDITOR_RESIZE => (
            0,
            table
                .request_resize
                // SAFETY: the host's own function with its own pointer.
                .is_some_and(|call| unsafe { call(host, width, height) }),
        ),
        trigger::EDITOR_RESIZE_THREAD => {
            let call = table.request_resize;
            let asked = std::thread::spawn(move || {
                // SAFETY: the host outlives this thread, joined below, and the call is `[thread-safe]`.
                call.is_some_and(|call| unsafe { call(address as *const clap_host, width, height) })
            });
            (0, asked.join().unwrap_or(false))
        }
        trigger::OPEN_EDITOR => (1, request(table.request_show, host)),
        trigger::EDITOR_SHOW_THREAD => {
            let call = table.request_show;
            let asked = std::thread::spawn(move || request(call, address as *const clap_host));
            (1, asked.join().unwrap_or(false))
        }
        trigger::EDITOR_HIDE => (2, request(table.request_hide, host)),
        trigger::EDITOR_CLOSED | trigger::EDITOR_LOST => {
            if let Some(closed) = table.closed {
                // SAFETY: as above.
                unsafe { closed(host, told == trigger::EDITOR_CLOSED) };
            }
            return;
        }
        _ => return,
    };
    core.note(Kind::EditorAnswer, id, f64::from(u8::from(answer)));
}
