//! What an Audio Unit told the host, as notices and edits.

use tutti_au::{Notices, ParameterEdit, ParameterEditKind, State};
use tutti_plugin_types::{EditKind, Notice, RestartReasons};

use crate::au::AuPlugin;
use crate::au::params::Table;
use crate::edits::Edits;
use crate::notices::PendingNotices;

pub(crate) fn take_raised<S: State>(plugin: &mut AuPlugin<S>) -> PendingNotices {
    let notices = plugin.unit.take_notices();
    let mut reasons = RestartReasons::empty();
    reasons.set(RestartReasons::LATENCY, notices.contains(Notices::LATENCY));
    reasons.set(RestartReasons::PORTS, notices.contains(Notices::BUSES));
    // The unit's own process ended. A block that fails says so at once and the system some ten
    // seconds after the end, so it is told the once.
    let has_ended = notices.contains(Notices::INVALIDATED)
        && !std::mem::replace(&mut plugin.about.has_told_of_end, true);
    reasons.set(RestartReasons::RELOAD, has_ended);
    let has_new_values = notices.intersects(Notices::PARAMETER_VALUES | Notices::CURRENT_PRESET);
    let has_loaded = plugin.take_load();
    let info = notices.contains(Notices::PARAMETERS);
    // The unit made new objects for its parameters: what was given is read on other scales.
    if info {
        plugin.about.given.forget_all();
    }
    if has_new_values {
        plugin.note_new_values();
    }
    PendingNotices {
        reasons,
        values: has_new_values || has_loaded,
        info,
        tail: notices.contains(Notices::TAIL_TIME),
        // The view has the size, or asks for it: the app resizes its window and sets it.
        editor_resize: notices
            .contains(Notices::VIEW_SIZE)
            .then(|| plugin.about.editor.size())
            .flatten(),
        ..PendingNotices::default()
    }
}

/// The edits of the plugin's user. The unit has the values already, so none is owed to it.
pub(crate) fn edits(edits: Vec<ParameterEdit>, table: &Table) -> Edits {
    let notice = |edit: ParameterEdit| {
        let param = table.at_address(edit.address)?;
        let kind = match edit.kind {
            ParameterEditKind::Touch => EditKind::Begin,
            ParameterEditKind::Release => EditKind::End,
            ParameterEditKind::Value => EditKind::Value(param.clamped(edit.value)?.value),
            _ => return None,
        };
        Some(Notice::Edit { id: param.id, kind })
    };
    Edits {
        notices: edits.into_iter().filter_map(notice).collect(),
        ..Edits::default()
    }
}
