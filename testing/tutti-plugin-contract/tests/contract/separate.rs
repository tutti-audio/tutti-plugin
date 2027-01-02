//! The test plugin's Audio Unit is registered by the process that loads it, so no other process can
//! render it: asked for a separate one, the system loads it here all the same.

use std::time::{Duration, Instant};

use objc2_foundation::{NSDate, NSRunLoop};
use tutti_plugin_contract::{Format, register_audio_units, spec};
use tutti_plugin_host::{AudioUnitProcess, ErrorKind, Host, Plugin, TryWaitError};

use crate::main_thread;

pub(crate) fn a_unit_of_this_process_is_refused() {
    register_audio_units();
    let id = spec::plugin_id(Format::Au);
    let host = Host::new("host", "1");
    let mut reply = Plugin::load_in(id, &host, AudioUnitProcess::Separate, main_thread());
    let start = Instant::now();
    let error = loop {
        match reply.try_wait() {
            Ok(plugin) => panic!("loaded: {plugin:?}"),
            Err(TryWaitError::Failed(error)) => break error,
            Err(TryWaitError::Pending) => {
                assert!(start.elapsed() < Duration::from_secs(60), "no answer");
                let soon = NSDate::dateWithTimeIntervalSinceNow(0.01);
                NSRunLoop::mainRunLoop().runUntilDate(&soon);
            }
        }
    };
    assert_eq!(error.kind(), ErrorKind::LoadedInProcess, "{error}");
}
