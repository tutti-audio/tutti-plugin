//! CLAP's notices as the layer's levels.

use tutti_clap::{AudioPortsRescan, Changed, NotePortsRescan, Notices, ParamRescan, Requests};
use tutti_plugin_types::RestartReasons;

use crate::notices::Levels;

pub(crate) fn levels(notices: Notices) -> Levels {
    let mut reasons = RestartReasons::empty();
    reasons.set(
        RestartReasons::LATENCY,
        notices.changed.contains(Changed::LATENCY),
    );
    reasons.set(
        RestartReasons::PORTS,
        !(notices.audio_ports - AudioPortsRescan::NAMES).is_empty()
            || !(notices.note_ports - NotePortsRescan::NAMES).is_empty(),
    );
    let params = notices.params;
    Levels {
        restart: notices.requests.contains(Requests::RESTART),
        reasons,
        ports_renamed: notices.audio_ports.contains(AudioPortsRescan::NAMES)
            || notices.note_ports.contains(NotePortsRescan::NAMES),
        values: params.contains(ParamRescan::VALUES),
        info: params.intersects(ParamRescan::TEXT | ParamRescan::INFO | ParamRescan::ALL),
        tail: notices.changed.contains(Changed::TAIL),
        state_dirty: notices.changed.contains(Changed::STATE_DIRTY),
        process: notices.requests.contains(Requests::PROCESS),
        flush: notices.requests.contains(Requests::PARAMS_FLUSH),
        // CLAP's request for its editor is a command, which the layer does not take.
        editor: false,
        callback: notices.requests.contains(Requests::CALLBACK),
    }
}
