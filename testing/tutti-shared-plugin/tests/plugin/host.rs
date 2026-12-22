//! A bare CLAP host: loads the entry, creates the plugin, drives it through its function tables.

use std::ffi::{CStr, c_char, c_void};
use std::ptr;

use clap_sys::events::{
    CLAP_CORE_EVENT_SPACE_ID, CLAP_EVENT_PARAM_VALUE, clap_event_header, clap_event_param_value,
    clap_input_events,
};
use clap_sys::factory::plugin_factory::{CLAP_PLUGIN_FACTORY_ID, clap_plugin_factory};
use clap_sys::host::clap_host;
use clap_sys::plugin::clap_plugin;
use clap_sys::process::clap_process;
use clap_sys::stream::{clap_istream, clap_ostream};
use clap_sys::version::CLAP_VERSION;
use tutti_shared_plugin::transcript::{self, Saved};

pub(crate) const ID: &CStr = c"tutti.shared";

unsafe extern "C" fn no_extension(_host: *const clap_host, _id: *const c_char) -> *const c_void {
    ptr::null()
}
unsafe extern "C" fn nothing(_host: *const clap_host) {}

pub(crate) fn host() -> clap_host {
    clap_host {
        clap_version: CLAP_VERSION,
        host_data: ptr::null_mut(),
        name: c"test host".as_ptr(),
        vendor: c"tutti".as_ptr(),
        url: ptr::null(),
        version: c"1".as_ptr(),
        get_extension: Some(no_extension),
        request_restart: Some(nothing),
        request_process: Some(nothing),
        request_callback: Some(nothing),
    }
}

/// The factory the entry hands out.
pub(crate) fn factory() -> &'static clap_plugin_factory {
    let entry = &tutti_shared_plugin::clap_entry;
    // SAFETY: the entry's function pointers are the plugin's own, called as a host calls them.
    unsafe {
        assert!(entry.init.expect("init")(c"test plugin".as_ptr()));
        &*entry.get_factory.expect("get_factory")(CLAP_PLUGIN_FACTORY_ID.as_ptr())
            .cast::<clap_plugin_factory>()
    }
}

/// A created plugin, destroyed on drop.
pub(crate) struct Plugin {
    raw: *const clap_plugin,
    _host: Box<clap_host>,
}

impl Plugin {
    /// Creates an instance and calls `init`.
    pub(crate) fn new() -> Plugin {
        let host = Box::new(host());
        let create = factory().create_plugin.expect("create_plugin");
        // SAFETY: a valid factory, host and id.
        let raw = unsafe { create(factory(), &*host, ID.as_ptr()) };
        assert!(!raw.is_null(), "the factory creates tutti.shared");
        let plugin = Plugin { raw, _host: host };
        // SAFETY: the instance the factory created.
        assert!(unsafe { (plugin.get().init.expect("init"))(raw) });
        plugin
    }

    fn get(&self) -> &clap_plugin {
        // SAFETY: the instance lives until `drop`.
        unsafe { &*self.raw }
    }

    /// An extension's table, or `None` when the plugin does not answer the id.
    pub(crate) fn ext<T>(&self, id: &CStr) -> Option<&T> {
        // SAFETY: the instance is live, and a table the plugin returns for `id` is a `T`.
        unsafe {
            (self.get().get_extension.expect("get_extension")(self.raw, id.as_ptr()).cast::<T>())
                .as_ref()
        }
    }

    pub(crate) fn raw(&self) -> *const clap_plugin {
        self.raw
    }

    pub(crate) fn activate(&self, rate: f64, min: u32, max: u32) -> bool {
        // SAFETY: the instance is live.
        unsafe { (self.get().activate.expect("activate"))(self.raw, rate, min, max) }
    }

    pub(crate) fn deactivate(&self) {
        // SAFETY: the instance is live.
        unsafe { (self.get().deactivate.expect("deactivate"))(self.raw) }
    }

    pub(crate) fn start_processing(&self) -> bool {
        // SAFETY: the instance is live.
        unsafe { (self.get().start_processing.expect("start_processing"))(self.raw) }
    }

    /// Writes parameter values through `clap.params` `flush`, as a host does for a plugin that is not processing.
    pub(crate) fn flush(&self, values: &[(u32, f64)]) {
        let events = param_events(values);
        let list = event_list(&events);
        let params: &clap_sys::ext::params::clap_plugin_params = self
            .ext(clap_sys::ext::params::CLAP_EXT_PARAMS)
            .expect("params");
        // SAFETY: the instance is live; the list outlives the call; a flush takes no output list in this plugin.
        unsafe { params.flush.expect("flush")(self.raw, &list, ptr::null()) };
    }

    /// One block with no audio buffers and these parameter values as its input events; the plugin's answer.
    pub(crate) fn process(&self, values: &[(u32, f64)]) -> i32 {
        let events = param_events(values);
        let list = event_list(&events);
        let block = clap_process {
            steady_time: -1,
            frames_count: 32,
            transport: ptr::null(),
            audio_inputs: ptr::null(),
            audio_outputs: ptr::null_mut(),
            audio_inputs_count: 0,
            audio_outputs_count: 0,
            in_events: &list,
            out_events: ptr::null(),
        };
        // SAFETY: the instance is live; the block and its list outlive the call.
        unsafe { (self.get().process.expect("process"))(self.raw, &block) }
    }

    /// `state.save`, as the bytes the plugin wrote.
    pub(crate) fn save(&self) -> Vec<u8> {
        let state: &clap_sys::ext::state::clap_plugin_state = self
            .ext(clap_sys::ext::state::CLAP_EXT_STATE)
            .expect("state");
        unsafe extern "C" fn write(
            stream: *const clap_ostream,
            buffer: *const c_void,
            size: u64,
        ) -> i64 {
            // SAFETY: `ctx` is the vector below; `buffer` is `size` readable bytes.
            unsafe {
                (*(*stream).ctx.cast::<Vec<u8>>())
                    .extend_from_slice(std::slice::from_raw_parts(buffer.cast(), size as usize));
            }
            size as i64
        }
        let mut out = Vec::new();
        let stream = clap_ostream {
            ctx: (&raw mut out).cast(),
            write: Some(write),
        };
        // SAFETY: the instance is live and the stream outlives the call.
        assert!(unsafe { state.save.expect("save")(self.raw, &stream) });
        out
    }

    /// `state.restore`: whether the plugin took the blob. The stream hands out at most 7 bytes a read, as a host's may.
    pub(crate) fn restore(&self, bytes: &[u8]) -> bool {
        let state: &clap_sys::ext::state::clap_plugin_state = self
            .ext(clap_sys::ext::state::CLAP_EXT_STATE)
            .expect("state");
        unsafe extern "C" fn read(
            stream: *const clap_istream,
            buffer: *mut c_void,
            size: u64,
        ) -> i64 {
            // SAFETY: `ctx` is the slice below; `buffer` is `size` writable bytes.
            unsafe {
                let rest = &mut *(*stream).ctx.cast::<&[u8]>();
                let n = rest.len().min(size as usize).min(7);
                ptr::copy_nonoverlapping(rest.as_ptr(), buffer.cast(), n);
                *rest = &rest[n..];
                n as i64
            }
        }
        let mut rest = bytes;
        let stream = clap_istream {
            ctx: (&raw mut rest).cast(),
            read: Some(read),
        };
        // SAFETY: the instance is live and the stream outlives the call.
        unsafe { state.load.expect("load")(self.raw, &stream) }
    }

    /// The saved state, parsed.
    pub(crate) fn saved(&self) -> Saved {
        transcript::parse(&self.save()).expect("the plugin saves a state it can parse")
    }
}

impl Drop for Plugin {
    fn drop(&mut self) {
        // SAFETY: the instance is live, and destroyed once.
        unsafe { (self.get().destroy.expect("destroy"))(self.raw) }
    }
}

/// A C name array as text.
pub(crate) fn text(chars: &[c_char]) -> String {
    // SAFETY: the plugin NUL-terminates what it fills.
    unsafe { CStr::from_ptr(chars.as_ptr()) }
        .to_str()
        .expect("utf-8")
        .to_owned()
}

fn param_events(values: &[(u32, f64)]) -> Vec<clap_event_param_value> {
    values
        .iter()
        .map(|&(param_id, value)| clap_event_param_value {
            header: clap_event_header {
                size: size_of::<clap_event_param_value>() as u32,
                time: 0,
                space_id: CLAP_CORE_EVENT_SPACE_ID,
                type_: CLAP_EVENT_PARAM_VALUE,
                flags: 0,
            },
            param_id,
            cookie: ptr::null_mut(),
            note_id: -1,
            port_index: -1,
            channel: -1,
            key: -1,
            value,
        })
        .collect()
}

/// An input event list over `events`, which must outlive it.
fn event_list(events: &Vec<clap_event_param_value>) -> clap_input_events {
    unsafe extern "C" fn size(list: *const clap_input_events) -> u32 {
        // SAFETY: `ctx` is the event vector `event_list` was given, alive for the call.
        unsafe { (&*(*list).ctx.cast::<Vec<clap_event_param_value>>()).len() as u32 }
    }
    unsafe extern "C" fn get(list: *const clap_input_events, i: u32) -> *const clap_event_header {
        // SAFETY: `ctx` is the event vector `event_list` was given, alive for the call.
        unsafe { &(&*(*list).ctx.cast::<Vec<clap_event_param_value>>())[i as usize].header }
    }
    clap_input_events {
        ctx: ptr::from_ref(events).cast_mut().cast(),
        size: Some(size),
        get: Some(get),
    }
}
