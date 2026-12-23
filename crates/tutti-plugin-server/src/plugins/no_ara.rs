//! A server built without ARA: every ARA request with an answer is told so.

use tutti_plugin_client::{Error, ErrorKind, InstanceId};

use crate::plugins::Plugins;

/// What of ARA a plugin has: nothing.
pub(crate) type Side = ();

#[derive(Clone, Copy, Default)]
pub(crate) struct Ara;

impl Plugins {
    pub(super) fn ara_request(&mut self, target: InstanceId, call: u64, _: &[u8]) -> bool {
        let refused = Error::new(
            ErrorKind::Unsupported,
            "ara: the server was built without ARA",
        );
        // A request with no answer waits for none: the client drops what comes for it.
        self.send("ara", call, target, Err(refused));
        true
    }

    pub(super) fn ara_attend(&mut self) -> bool {
        let Ara = self.ara;
        false
    }
}
