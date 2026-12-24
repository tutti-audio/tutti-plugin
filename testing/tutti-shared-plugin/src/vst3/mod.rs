//! The VST 3 shell over `tutti-vst3-sys`: the module's exports, a factory listing the effect class and its separate
//! controller class, the component and audio processor, the edit controller, and the stream a state travels in.
//!
//! The two classes are two objects with a [`crate::core::Core`] each, as the SDK's two-component shape has them:
//! the component holds what `process` and `setState` write, the controller what `setParamNormalized`,
//! `setComponentState` and its own `setState` write, and each saves its own state (the same blob of
//! [`crate::transcript`]), so a test reads each object's transcript through that object's `getState`. The objects
//! share no memory; a host connects them through `IConnectionPoint`, which the plugin records and keeps nothing of.

#![allow(
    clippy::unnecessary_cast,
    reason = "an SDK enum constant is `c_uint` on unix and `c_int` on Windows, so a cast to the `int32` the interface takes is a no-op on one of them"
)]

mod bus;
mod component;
mod controller;
mod factory;
mod menu;
mod notices;
mod representation;
mod run_loop;
mod state;
mod view;

pub use factory::GetPluginFactory;

use std::ffi::c_char;

/// The effect class id, as sixteen bytes in the order a `TUID` holds them in memory on every OS.
pub(crate) const COMPONENT_CID: [u8; 16] = *b"tutti-shared-cmp";
/// The controller class id.
pub(crate) const CONTROLLER_CID: [u8; 16] = *b"tutti-shared-ctl";

/// Writes `text` and a terminator to `dst`, cut at its capacity.
fn fill(dst: &mut [c_char], text: &str) {
    dst.fill(0);
    let room = dst.len().saturating_sub(1);
    for (dst, byte) in dst.iter_mut().zip(text.bytes().take(room)) {
        *dst = byte as c_char;
    }
}

/// Writes `text` as UTF-16 and a terminator to `dst`, cut at its capacity.
fn fill_wide(dst: &mut [u16], text: &str) {
    dst.fill(0);
    let room = dst.len().saturating_sub(1);
    for (dst, unit) in dst.iter_mut().zip(text.encode_utf16().take(room)) {
        *dst = unit;
    }
}
