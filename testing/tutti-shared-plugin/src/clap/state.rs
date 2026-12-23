//! `clap.state`: one stream, the blob of [`crate::transcript`].

use std::ffi::c_void;

use clap_sys::ext::state::clap_plugin_state;
use clap_sys::plugin::clap_plugin;
use clap_sys::stream::{clap_istream, clap_ostream};

use super::plugin::Instance;
use super::{gui, notices, run_loop};
use crate::core::{modal, trigger};

/// The largest state a load reads; a stream that goes on past it is refused.
const LIMIT: usize = 1 << 20;

static TABLE: clap_plugin_state = clap_plugin_state {
    save: Some(save),
    load: Some(load),
};

pub(super) fn table() -> *const c_void {
    (&raw const TABLE).cast()
}

unsafe extern "C" fn save(plugin: *const clap_plugin, stream: *const clap_ostream) -> bool {
    // SAFETY: the host calls with the pointer `create_plugin` returned and its own stream.
    let (core, stream) = unsafe { (&Instance::of(plugin).core, &*stream) };
    let Some(write) = stream.write else {
        return false;
    };
    if core.trigger() == trigger::REFUSE_SAVE {
        return false;
    }
    let bytes = core.save();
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

unsafe extern "C" fn load(plugin: *const clap_plugin, stream: *const clap_istream) -> bool {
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
    let told = core.trigger();
    if !trigger::at_activation(told) {
        // SAFETY: the host passed at creation is live, and a state is loaded on its main thread.
        unsafe { notices::tell(Instance::of(plugin).host, told) };
        // SAFETY: as above.
        unsafe { gui::ask(core, Instance::of(plugin).host, told) };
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
