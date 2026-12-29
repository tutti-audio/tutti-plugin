//! What the contract does with an Audio Unit that the host's own API does not: registering the test plugin, waiting
//! for an answer that comes later, and reaching the binding's state call.

use std::ptr::NonNull;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, sync_channel};
use std::time::{Duration, Instant};

use core_foundation_sys::runloop::{CFRunLoopRunInMode, kCFRunLoopDefaultMode};
use libloading::{Library, Symbol};
use objc2::rc::{Retained, autoreleasepool};
use objc2::{MainThreadMarker, MainThreadOnly};
use objc2_app_kit::NSView;
use objc2_foundation::{NSPoint, NSRect, NSSize};
use raw_window_handle::{AppKitWindowHandle, HandleError, RawWindowHandle, WindowHandle};
use tutti_plugin_host::{Reply, TryWaitError};
use tutti_plugin_types::Error;
use tutti_shared_plugin::transcript::{self, Saved};

/// Only a hang runs this out.
const LIMIT: Duration = Duration::from_secs(60);

pub(crate) fn register() {
    tutti_shared_plugin::register_au();
}

/// Registers the ARA test plugin's Audio Unit in this process, from the library it is in, which stays loaded.
pub(crate) fn register_ara() {
    // SAFETY: the ARA test plugin, whose loading runs no code that asks anything of its loader.
    let library =
        unsafe { Library::new(crate::plugin_files::ara_library()) }.expect("the library opens");
    let library = Box::leak(Box::new(library));
    // SAFETY: the library's own function, with its signature.
    let register: Symbol<'_, extern "C" fn()> =
        unsafe { library.get(b"ara_shell_register_au\0") }.expect("the function");
    register();
}

/// Has the Audio Unit `plugin` keep `value`, or says why it does not.
pub(crate) fn keep(
    plugin: &mut tutti_plugin_host::Plugin,
    value: Box<dyn std::any::Any + Send>,
) -> Result<(), String> {
    let unit = plugin.as_au_mut().expect("an Audio Unit");
    unit.keep_until_destroyed(value).map_err(|e| e.to_string())
}

/// A wake that a waiting [`answer`] hears.
pub(crate) fn waker() -> (Receiver<()>, Arc<dyn Fn() + Send + Sync>) {
    let (wake, woken) = sync_channel(1);
    let waker = move || {
        let _ = wake.try_send(());
    };
    (woken, Arc::new(waker))
}

/// The answer of `reply`, waited for on the wake while this thread's run loop turns.
pub(crate) fn answer<T>(reply: &mut Reply<T>, woken: &Receiver<()>) -> Result<T, Error> {
    #[allow(clippy::disallowed_types, reason = "a bound against a hang")]
    let deadline = Instant::now() + LIMIT;
    loop {
        match reply.try_wait() {
            Ok(answer) => return Ok(answer),
            Err(TryWaitError::Failed(error)) => return Err(error),
            Err(TryWaitError::Pending) => {
                assert!(Instant::now() < deadline, "no answer");
                pump();
                let _ = woken.recv_timeout(Duration::from_millis(5));
            }
        }
    }
}

/// Runs this thread's run loop until `ready`.
pub(crate) fn pump_until(ready: impl Fn() -> bool) {
    #[allow(clippy::disallowed_types, reason = "a bound against a hang")]
    let deadline = Instant::now() + LIMIT;
    while !ready() {
        assert!(Instant::now() < deadline, "nothing happened");
        pump();
    }
}

/// The answer of `reply`, which no wake is heard for.
pub(crate) fn settle<T>(reply: &mut Reply<T>) -> Result<T, Error> {
    let (woken, _waker) = waker();
    answer(reply, &woken)
}

/// Runs what this thread's run loop has ready.
pub(crate) fn pump() {
    // SAFETY: the default mode of the calling thread's own run loop.
    unsafe { CFRunLoopRunInMode(kCFRunLoopDefaultMode, 0.001, 0) };
}

fn parsed(state: Result<Vec<u8>, tutti_plugin_host::tutti_au::Error>) -> Vec<Saved> {
    let state = state.unwrap_or_else(|e| panic!("the test plugin does not save: {e}"));
    let blob = tutti_shared_plugin::transcript_blob(&state).expect("a state with a transcript");
    vec![transcript::parse(&blob).expect("the test plugin saves a transcript")]
}

/// The transcript of `plugin`, when it is an Audio Unit, read through the binding's state call.
pub(crate) fn transcripts(plugin: &mut tutti_plugin_host::Plugin) -> Option<Vec<Saved>> {
    plugin.as_au_mut().map(|unit| parsed(unit.full_state()))
}

pub(crate) fn controller_transcripts(
    controller: &mut tutti_plugin_host::Controller,
) -> Option<Vec<Saved>> {
    controller.as_au_mut().map(|unit| parsed(unit.full_state()))
}

/// Gives `plugin` the state `blob`, when it is an Audio Unit.
pub(crate) fn configure(plugin: &mut tutti_plugin_host::Plugin, blob: &[u8]) -> bool {
    let Some(unit) = plugin.as_au_mut() else {
        return false;
    };
    unit.set_full_state(&tutti_shared_plugin::state_property_list(blob))
        .expect("the test plugin takes its script");
    true
}

pub(crate) fn configure_controller(
    controller: &mut tutti_plugin_host::Controller,
    blob: &[u8],
) -> bool {
    let Some(unit) = controller.as_au_mut() else {
        return false;
    };
    unit.set_full_state(&tutti_shared_plugin::state_property_list(blob))
        .expect("the test plugin takes its script");
    true
}

/// A real view for an editor to go in: an Audio Unit's view is added to it, so a made-up handle would not do.
pub(crate) struct View(Retained<NSView>);

impl View {
    pub(crate) fn new() -> View {
        let main = MainThreadMarker::new().expect("a trial runs on the main thread");
        let size = NSSize::new(800.0, 600.0);
        let view = NSView::initWithFrame(NSView::alloc(main), NSRect::new(NSPoint::ZERO, size));
        View(view)
    }

    /// The number the test plugin records a parent by.
    pub(crate) fn number(&self) -> u64 {
        Retained::as_ptr(&self.0) as u64
    }

    pub(crate) fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        let view = NonNull::from(&*self.0).cast();
        let raw = RawWindowHandle::AppKit(AppKitWindowHandle::new(view));
        // SAFETY: the view is retained by `self`, which the handle borrows.
        Ok(unsafe { WindowHandle::borrow_raw(raw) })
    }
}

/// The state of an Audio Unit whose transcript is `blob`.
pub(crate) fn property_list(blob: &[u8]) -> Vec<u8> {
    tutti_shared_plugin::state_property_list(blob)
}

/// The transcript in the state `bytes` of an Audio Unit.
pub(crate) fn blob_of(bytes: &[u8]) -> Vec<u8> {
    tutti_shared_plugin::transcript_blob(bytes).expect("a state with a transcript")
}

/// Sets `Script` on an inactive unit to `value`, which tells its host what it names, as a control of the unit's view
/// would. `false` for a plugin that is no Audio Unit.
pub(crate) fn script(plugin: &mut tutti_plugin_host::Plugin, value: f64) -> bool {
    let Some(unit) = plugin.as_au_mut() else {
        return false;
    };
    set_script(unit.parameters(), value);
    true
}

/// [`script`] of an active unit.
pub(crate) fn script_controller(
    controller: &mut tutti_plugin_host::Controller,
    value: f64,
) -> bool {
    let Some(unit) = controller.as_au_mut() else {
        return false;
    };
    set_script(unit.parameters(), value);
    true
}

fn set_script(parameters: Vec<tutti_plugin_host::tutti_au::Parameter>, value: f64) {
    let script = parameters
        .into_iter()
        .find(|parameter| parameter.key_path() == "script")
        .expect("the test plugin has `Script`");
    // The parameter's plain range is 0..=255.
    script.set_value((value * 255.0) as f32);
}

/// Runs `body` in an autorelease pool, as a turn of an app's event loop is: a trial's thread has none, and what AppKit
/// releases later would never go.
pub(crate) fn pool<R>(body: impl FnOnce() -> R) -> R {
    autoreleasepool(|_| body())
}
