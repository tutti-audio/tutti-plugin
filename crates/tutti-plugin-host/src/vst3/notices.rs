//! VST 3's notices as the layer's flags. The tail has no notice: it is read at each take.

use tutti_plugin_types::RestartReasons;
use tutti_vst3::{Changed, Notices, RestartFlags};

use crate::editor::editor_size;
use crate::notices::PendingNotices;

pub(crate) fn raised(notices: Notices) -> PendingNotices {
    let flags = notices.restart;
    let mut reasons = RestartReasons::empty();
    for (flag, reason) in [
        (RestartFlags::RELOAD_COMPONENT, RestartReasons::RELOAD),
        (RestartFlags::IO_CHANGED, RestartReasons::PORTS),
        (RestartFlags::LATENCY_CHANGED, RestartReasons::LATENCY),
    ] {
        reasons.set(reason, flags.contains(flag));
    }
    PendingNotices {
        restart: flags.contains(RestartFlags::PREFETCHABLE_SUPPORT_CHANGED),
        reasons,
        ports_renamed: flags.contains(RestartFlags::IO_TITLES_CHANGED),
        // A program list's change says its pitch names may have changed.
        note_names: notices
            .changed
            .intersects(Changed::PROGRAM_LIST | Changed::UNIT_BY_BUS),
        programs: notices.changed.contains(Changed::PROGRAM_LIST),
        values: flags.contains(RestartFlags::PARAM_VALUES_CHANGED),
        // A changed MIDI mapping also says that a program change parameter's steps or unit may have changed.
        info: flags.intersects(
            RestartFlags::PARAM_TITLES_CHANGED
                | RestartFlags::PARAM_ID_MAPPING_CHANGED
                | RestartFlags::MIDI_CC_ASSIGNMENT_CHANGED,
        ),
        state_dirty: notices.changed.contains(Changed::STATE_DIRTY),
        editor_resize: notices
            .view_resize
            .and_then(|rect| editor_size(rect.width(), rect.height())),
        run_loop: notices.changed.intersects(Changed::TIMERS | Changed::FDS),
        ..PendingNotices::default()
    }
}
