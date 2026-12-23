//! A server built without ARA: every ARA request with an answer is told so.

use tutti_ipc_channel::OwnedHandle;
use tutti_plugin_host::{MainThreadMarker, Plugin};
use tutti_plugin_types::{Error, ErrorKind, InstanceId};
use tutti_plugin_wire::ara;

use crate::plugins::Plugins;

/// Without ARA no plugin is bound, so asking for an editor costs none.
pub(crate) fn editor_ends_binding(_: &Plugin, _: MainThreadMarker) -> bool {
    false
}

/// What of ARA a plugin has: nothing.
pub(crate) type Side = ();

#[derive(Clone, Copy, Default)]
pub(crate) struct Ara;

impl Ara {
    pub(crate) fn ends(self) -> Ends {
        Ends
    }
}

/// What ends the waits for the client's audio: there are none.
pub(crate) struct Ends;

impl Ends {
    pub(crate) fn end(&self) {
        let Ends = self;
    }
}

impl Plugins {
    pub(super) fn ara_request(
        &mut self,
        target: InstanceId,
        call: u64,
        _: ara::Ask<'_>,
        _: Vec<OwnedHandle>,
    ) -> bool {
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
