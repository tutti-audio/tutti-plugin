//! CLAP's notices as the layer's levels.

use tutti_clap::{
    AudioPortsRescan, Changed, Main, NotePortsRescan, Notices, ParamRescan, Plugin, Requests,
};
use tutti_plugin_types::RestartReasons;

use crate::editor::{editor_size, editors_kept};
use crate::notices::Levels;

/// Takes the plugin's notices, and destroys a gui it says is destroyed, as `gui.h` asks, but inside
/// [`Editor::defer_destroy`](crate::Editor::defer_destroy), which leaves that to the gui's close.
pub(crate) fn take_levels<S: Main>(plugin: &mut Plugin<S>) -> Levels {
    let notices = plugin.take_notices();
    if notices
        .gui
        .closed
        .is_some_and(|closed| closed.was_destroyed)
        && !editors_kept()
        && let Some(mut gui) = plugin.gui()
    {
        gui.destroy();
    }
    levels(notices)
}

fn levels(notices: Notices) -> Levels {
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
        editor: notices.gui.visible == Some(true),
        editor_resize: notices
            .gui
            .resize
            .and_then(|size| editor_size(size.width.into(), size.height.into())),
        editor_closed: notices.gui.closed.is_some(),
        run_loop: notices.changed.intersects(Changed::TIMERS | Changed::FDS),
        callback: notices.requests.contains(Requests::CALLBACK),
    }
}
