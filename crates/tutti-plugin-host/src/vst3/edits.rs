//! VST 3's edits: the component handler's `beginEdit`, `performEdit` and `endEdit`, its group edits
//! and its request for the editor (`ivsteditcontroller.h`). The binding queues every call but
//! `performEdit`, whose values it keeps the latest of per parameter, apart from the queue.

use tutti_plugin_types::{EditKind, Notice, ParamId};
use tutti_units::Normalized;
use tutti_vst3::{HostEvent, Main, Plugin};

use crate::edits::Edits;

/// Takes the plugin's edits. The commands are read before the values, so a gesture's `beginEdit` is
/// read before what it performed.
pub(crate) fn take<S: Main>(plugin: &mut Plugin<S>) -> Edits {
    let commands = plugin.host_events().collect();
    let values = plugin.take_edits().collect();
    merge(commands, values)
}

/// The notices of the queued `commands` and the edited `values`, the latest per parameter.
///
/// An `endEdit` carries the value at it, which stands before its `End`. A value no `End` gave
/// stands after its parameter's `Begin` while that gesture is open, and else at the end of the
/// list, inside a group that ends there.
fn merge(commands: Vec<HostEvent>, values: Vec<(ParamId, Normalized)>) -> Edits {
    let mut notices = Vec::new();
    let mut editor = false;
    for command in commands {
        match command {
            HostEvent::BeginEdit(id) => notices.push(edit(id, EditKind::Begin)),
            HostEvent::EndEdit { id, last } => {
                notices.extend(last.map(|value| edit(id, EditKind::Value(value))));
                notices.push(edit(id, EditKind::End));
            }
            HostEvent::StartGroupEdit => notices.push(Notice::EditGroupBegin),
            HostEvent::FinishGroupEdit => notices.push(Notice::EditGroupEnd),
            HostEvent::OpenEditor { .. } => editor = true,
            // A program list's change is a flag of the notices too.
            _ => {}
        }
    }
    for &(id, value) in &values {
        place(&mut notices, id, value);
    }
    Edits {
        notices,
        values,
        editor,
        ..Edits::default()
    }
}

fn edit(id: ParamId, kind: EditKind) -> Notice {
    Notice::Edit { id, kind }
}

/// Puts `id`'s latest `value` among the notices, unless the last `End` of it gave that value
/// already.
fn place(notices: &mut Vec<Notice>, id: ParamId, value: Normalized) {
    let of_id = |notice: &Notice| match *notice {
        Notice::Edit { id: of, kind } if of == id => Some(kind),
        _ => None,
    };
    // The last `Begin` of it with no `End` after.
    let open = notices
        .iter()
        .enumerate()
        .rev()
        .find_map(|(at, notice)| match of_id(notice)? {
            EditKind::Begin => Some(Some(at)),
            EditKind::End => Some(None),
            EditKind::Value(_) => None,
        })
        .flatten();
    let notice = edit(id, EditKind::Value(value));
    if let Some(begin) = open {
        notices.insert(begin + 1, notice);
        return;
    }
    let given = notices
        .iter()
        .rev()
        .find_map(|notice| match of_id(notice)? {
            EditKind::Value(value) => Some(value),
            _ => None,
        });
    if given == Some(value) {
        return;
    }
    let end = match notices.last() {
        Some(Notice::EditGroupEnd) => notices.len() - 1,
        _ => notices.len(),
    };
    notices.insert(end, notice);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(raw: u32) -> ParamId {
        ParamId::new(raw)
    }

    fn n(value: f64) -> Normalized {
        Normalized::new(value).expect("a normalized value")
    }

    fn begin(raw: u32) -> Notice {
        edit(id(raw), EditKind::Begin)
    }

    fn value(raw: u32, at: f64) -> Notice {
        edit(id(raw), EditKind::Value(n(at)))
    }

    fn done(raw: u32) -> Notice {
        edit(id(raw), EditKind::End)
    }

    fn started(raw: u32) -> HostEvent {
        HostEvent::BeginEdit(id(raw))
    }

    fn ended(raw: u32, last: Option<f64>) -> HostEvent {
        HostEvent::EndEdit {
            id: id(raw),
            last: last.map(n),
        }
    }

    fn merged(commands: Vec<HostEvent>, values: &[(u32, f64)]) -> Vec<Notice> {
        let values = values.iter().map(|&(raw, at)| (id(raw), n(at))).collect();
        merge(commands, values).notices
    }

    #[test]
    fn a_value_stands_between_its_begin_and_end() {
        assert_eq!(
            merged(vec![started(1), ended(1, Some(0.5))], &[(1, 0.5)]),
            [begin(1), value(1, 0.5), done(1)]
        );
        // Each end has the value at it.
        let twice = vec![
            started(1),
            ended(1, Some(0.25)),
            started(1),
            ended(1, Some(0.5)),
        ];
        assert_eq!(
            merged(twice, &[(1, 0.5)]),
            [
                begin(1),
                value(1, 0.25),
                done(1),
                begin(1),
                value(1, 0.5),
                done(1)
            ]
        );
        // No value was performed.
        assert_eq!(
            merged(vec![started(1), ended(1, None)], &[]),
            [begin(1), done(1)]
        );
    }

    #[test]
    fn an_open_gesture_has_its_value_after_its_begin() {
        assert_eq!(
            merged(vec![started(1), started(2)], &[(1, 0.25)]),
            [begin(1), value(1, 0.25), begin(2)]
        );
        assert_eq!(
            merged(
                vec![started(1), ended(1, Some(0.25)), started(1)],
                &[(1, 0.5)]
            ),
            [begin(1), value(1, 0.25), done(1), begin(1), value(1, 0.5)]
        );
    }

    #[test]
    fn a_value_with_no_gesture_stands_at_the_end() {
        assert_eq!(merged(vec![], &[(1, 0.25)]), [value(1, 0.25)]);
        // Performed after the gesture ended.
        assert_eq!(
            merged(vec![started(1), ended(1, Some(0.25))], &[(1, 0.5)]),
            [begin(1), value(1, 0.25), done(1), value(1, 0.5)]
        );
        // Of a gesture begun in an earlier read, which ends here.
        assert_eq!(
            merged(vec![ended(1, Some(0.5))], &[(1, 0.5)]),
            [value(1, 0.5), done(1)]
        );
    }

    /// A plugin that groups each mouse move calls `performEdit` alone between the group's ends.
    #[test]
    fn a_lone_value_stays_in_an_unfinished_group() {
        let commands = vec![HostEvent::StartGroupEdit, HostEvent::FinishGroupEdit];
        assert_eq!(
            merged(commands, &[(1, 0.25), (3, 0.5)]),
            [
                Notice::EditGroupBegin,
                value(1, 0.25),
                value(3, 0.5),
                Notice::EditGroupEnd
            ]
        );
    }

    #[test]
    fn a_request_for_the_editor_is_no_edit() {
        let commands = vec![HostEvent::OpenEditor {
            name: "editor".to_owned(),
        }];
        let edits = merge(commands, Vec::new());
        assert!(edits.editor);
        assert_eq!(edits.notices, []);
    }
}
