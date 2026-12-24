//! ARA in both hostings, the host's own API and a server's, against the ARA test plugin (`tutti-ara-test-shell`) in each format that is on:
//! its factory, the bind and its refusals, and a playback renderer's regions across an activation. What the binding
//! sends the plugin is `tutti-ara`'s own tests'.
//!
//! Which calls pass the bind point is the contract's (`bind_point`), over the test plugin, which has ports and an
//! editor.

#![allow(
    unsafe_code,
    reason = "the tests open the ARA test plugin's library to call its doors"
)]

mod audio;
mod bind;
mod calls;
#[path = "../../examples/doors/mod.rs"]
mod doors;
mod head_tail;
mod hosting;
mod reads;
mod server;
mod support;
mod wire;

fn main() {
    let trials = [
        audio::trials(),
        bind::trials(),
        calls::trials(),
        head_tail::trials(),
        reads::both(),
        reads::trials(),
        server::trials(),
        wire::trials(),
    ];
    let mut arguments = libtest_mimic::Arguments::from_args();
    // On the main thread, which an Audio Unit in this process wants.
    arguments.test_threads = Some(1);
    libtest_mimic::run(&arguments, trials.into_iter().flatten().collect()).exit();
}
