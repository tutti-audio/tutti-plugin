//! CLAP's notices as the layer's flags.

use tutti_clap::{
    AudioPortsRescan, Changed, Main, NotePortsRescan, Notices, ParamRescan, Plugin, Requests,
};
use tutti_plugin_types::{ControlPageId, Notices as Kept, RestartReasons};

use crate::clap::events;
use crate::editor::{destroy_is_deferred, editor_size};
use crate::notices::PendingNotices;

/// Takes the plugin's notices, and destroys a gui it says is destroyed, as `gui.h` asks, but inside
/// [`Editor::defer_destroy`](crate::Editor::defer_destroy), which leaves that to the gui's close.
pub(crate) fn take_raised<S: Main>(plugin: &mut Plugin<S>) -> PendingNotices {
    let notices = plugin.take_notices();
    if notices
        .gui
        .closed
        .is_some_and(|closed| closed.was_destroyed)
        && !destroy_is_deferred()
        && let Some(mut gui) = plugin.gui()
    {
        gui.destroy();
    }
    let mut raised = raised(notices);
    events::read(plugin, &mut raised);
    raised
}

/// Takes the plugin's `params.rescan` alone.
pub(crate) fn take_param_rescan<S: Main>(plugin: &Plugin<S>) -> PendingNotices {
    let mut notices = Notices::default();
    notices.params = plugin.take_params_rescan();
    raised(notices)
}

fn raised(notices: Notices) -> PendingNotices {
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
    PendingNotices {
        restart: notices.requests.contains(Requests::RESTART),
        reasons,
        ports_renamed: notices.audio_ports.contains(AudioPortsRescan::NAMES)
            || notices.note_ports.contains(NotePortsRescan::NAMES),
        note_names: notices.changed.contains(Changed::NOTE_NAME),
        programs: false,
        control_pages: notices.changed.contains(Changed::REMOTE_CONTROLS),
        control_page: notices
            .suggest_page
            .map(|page| ControlPageId::new(page.get())),
        param_clears: Kept::default(),
        preset_loaded: None,
        preset_failed: None,
        menu: None,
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
