//! `clap.state` and `clap.state-context`: one stream, the blob of [`crate::transcript`].

use std::ffi::c_void;

use clap_sys::ext::state::clap_plugin_state;
use clap_sys::ext::state_context::{
    CLAP_STATE_CONTEXT_FOR_PRESET, CLAP_STATE_CONTEXT_FOR_PROJECT, clap_plugin_state_context,
};
use clap_sys::plugin::clap_plugin;
use clap_sys::stream::{clap_istream, clap_ostream};

use super::plugin::Instance;
use super::{gui, menu, notices, run_loop};
use crate::core::{modal, trigger};
use crate::transcript::Saved;

/// The largest state a load reads; a stream that goes on past it is refused.
const LIMIT: usize = 1 << 20;

static TABLE: clap_plugin_state = clap_plugin_state {
    save: Some(save),
    load: Some(load),
};

static CONTEXT: clap_plugin_state_context = clap_plugin_state_context {
    save: Some(save_for),
    load: Some(load_for),
};

pub(super) fn context_table() -> *const c_void {
    (&raw const CONTEXT).cast()
}

/// The transcript's code of a `clap_plugin_state_context_type`.
fn purpose(context: u32) -> u32 {
    match context {
        CLAP_STATE_CONTEXT_FOR_PROJECT => Saved::PROJECT,
        CLAP_STATE_CONTEXT_FOR_PRESET => Saved::PRESET,
        _ => 0,
    }
}

pub(super) fn table() -> *const c_void {
    (&raw const TABLE).cast()
}

unsafe extern "C" fn save(plugin: *const clap_plugin, stream: *const clap_ostream) -> bool {
    // SAFETY: the caller's contract is this call's.
    unsafe { write_state(plugin, stream, 0) }
}

unsafe extern "C" fn save_for(
    plugin: *const clap_plugin,
    stream: *const clap_ostream,
    context: u32,
) -> bool {
    // SAFETY: as above.
    unsafe { write_state(plugin, stream, purpose(context)) }
}

unsafe extern "C" fn load(plugin: *const clap_plugin, stream: *const clap_istream) -> bool {
    // SAFETY: as above.
    unsafe { read_state(plugin, stream, 0) }
}

unsafe extern "C" fn load_for(
    plugin: *const clap_plugin,
    stream: *const clap_istream,
    context: u32,
) -> bool {
    // SAFETY: as above.
    unsafe { read_state(plugin, stream, purpose(context)) }
}

/// # Safety
///
/// The host's own plugin pointer and stream, on the main thread.
unsafe fn write_state(
    plugin: *const clap_plugin,
    stream: *const clap_ostream,
    saved_for: u32,
) -> bool {
    // SAFETY: the host calls with the pointer `create_plugin` returned and its own stream.
    let (core, stream) = unsafe { (&Instance::of(plugin).core, &*stream) };
    let Some(write) = stream.write else {
        return false;
    };
    if core.trigger() == trigger::REFUSE_SAVE {
        return false;
    }
    let bytes = core.save(saved_for);
    let mut done = 0;
    while done < bytes.len() {
        let rest = &bytes[done..];
        // SAFETY: `rest` is `rest.len()` readable bytes.
        let n = unsafe { write(stream, rest.as_ptr().cast(), rest.len() as u64) };
        match usize::try_from(n) {
            Ok(n) if n > 0 && n <= rest.len() => done += n,
            _ => return false,
        }
    }
    true
}

/// # Safety
///
/// The host's own plugin pointer and stream, on the main thread.
unsafe fn read_state(
    plugin: *const clap_plugin,
    stream: *const clap_istream,
    loaded_for: u32,
) -> bool {
    // SAFETY: the host calls with the pointer `create_plugin` returned and its own stream.
    let (core, stream) = unsafe { (&Instance::of(plugin).core, &*stream) };
    let Some(read) = stream.read else {
        return false;
    };
    if core.trigger() == trigger::REFUSE_LOAD {
        return false;
    }
    let mut bytes = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        // SAFETY: `chunk` is `chunk.len()` writable bytes.
        let n = unsafe { read(stream, chunk.as_mut_ptr().cast(), chunk.len() as u64) };
        match usize::try_from(n) {
            Ok(0) => break,
            Ok(n) if n <= chunk.len() && bytes.len() + n <= LIMIT => {
                bytes.extend_from_slice(&chunk[..n])
            }
            _ => return false,
        }
    }
    if core.restore(&bytes).is_err() {
        return false;
    }
    core.loaded(loaded_for);
    let told = core.trigger();
    if !trigger::at_activation(told) {
        // SAFETY: the host passed at creation is live, and a state is loaded on its main thread.
        unsafe { notices::tell(Instance::of(plugin).host, told) };
        // SAFETY: as above.
        unsafe { gui::ask(core, Instance::of(plugin).host, told) };
        // SAFETY: as above.
        unsafe { menu::ask(core, Instance::of(plugin).host, told) };
        // SAFETY: as above.
        unsafe { run_loop::ask(core, Instance::of(plugin).host, told) };
        if told == trigger::EDITOR_MODAL {
            // SAFETY: the host's own plugin pointer.
            let host = unsafe { Instance::of(plugin) }.host;
            // SAFETY: the host passed at creation is live for as long as the plugin, whose end while the loop runs ends
            // the process.
            modal::start(move || unsafe { notices::tell(host, trigger::DIRTY) });
        }
    }
    true
}
