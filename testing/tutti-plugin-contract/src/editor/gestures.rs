//! An editor's end ends the gestures it left open: the app is told their ends, and
//! `Processor::in_gesture` is false. The cases are the same in process and in a server, over how
//! each opens and closes an editor.

use tutti_plugin_types::{EditKind, Notice, ParamId};
use tutti_units::Losses;

use crate::Format;
use crate::cases::{CaseContext, close, load, trigger_controller, trigger_plugin};
use crate::edits::{clap, done, edit, run, value as value_of};
use crate::events::start;
use crate::hosting::{Controller, Plugin, Processor};
use crate::process::end;
use crate::spec::{id, trigger};

/// How a case opens and closes an editor: the app's own calls, in process or in a server.
pub(crate) struct EditorCalls {
    pub(crate) open: fn(&CaseContext<'_>, &mut Controller),
    pub(crate) shut: fn(&mut Controller),
    pub(crate) open_inactive: fn(&CaseContext<'_>, &mut Plugin),
    pub(crate) shut_inactive: fn(&mut Plugin),
}

/// The edits among what a take returns.
fn edits(notices: Vec<Notice>) -> Vec<Notice> {
    notices
        .into_iter()
        .filter(|notice| matches!(notice, Notice::Edit { .. }))
        .collect()
}

fn gain() -> ParamId {
    ParamId::new(id::GAIN)
}

fn begun() -> Vec<Notice> {
    let gain = id::GAIN;
    vec![
        Notice::Edit {
            id: ParamId::new(gain),
            kind: EditKind::Begin,
        },
        value_of(gain, 0.75),
    ]
}

/// A block, so that what a CLAP plugin's processor answers is as of one.
fn block(context: &CaseContext<'_>, processor: &mut Processor<f32>) {
    if clap(context.format) {
        let _ = run(processor);
    }
}

pub(crate) fn ends_with_the_editor(context: &CaseContext<'_>, calls: &EditorCalls) {
    let (mut controller, mut processor) = start(context, 0);
    (calls.open)(context, &mut controller);
    edit(context, &mut controller, &mut processor, trigger::EDIT_OPEN);
    assert_eq!(edits(controller.take_notices()), begun());
    assert!(processor.in_gesture(gain()));

    (calls.shut)(&mut controller);
    assert!(!processor.in_gesture(gain()));
    block(context, &mut processor);
    assert!(!processor.in_gesture(gain()));
    assert_eq!(edits(controller.take_notices()), [done(id::GAIN)]);

    // The plugin goes on writing in it, and the app hears of the value.
    edit(context, &mut controller, &mut processor, trigger::EDIT_LONE);
    assert_eq!(
        edits(controller.take_notices()),
        [value_of(id::GAIN, 0.125)]
    );
    assert!(!processor.in_gesture(gain()));

    // The plugin ends it afterwards, which is not told again.
    if let Some(out) = edit(context, &mut controller, &mut processor, trigger::EDIT_END) {
        assert_eq!(out.losses(), Losses::ZERO);
    }
    assert_eq!(edits(controller.take_notices()), []);
    assert!(!processor.in_gesture(gain()));

    // The next gesture is as any.
    edit(context, &mut controller, &mut processor, trigger::EDIT_OPEN);
    assert_eq!(edits(controller.take_notices()), begun());
    assert!(processor.in_gesture(gain()));
    edit(context, &mut controller, &mut processor, trigger::EDIT_END);
    assert_eq!(edits(controller.take_notices()), [done(id::GAIN)]);
    assert!(!processor.in_gesture(gain()));
    end(controller, processor);
}

/// The app has not read the gesture when it closes the editor.
pub(crate) fn ends_one_not_read_yet(context: &CaseContext<'_>, calls: &EditorCalls) {
    let (mut controller, mut processor) = start(context, 0);
    (calls.open)(context, &mut controller);
    edit(context, &mut controller, &mut processor, trigger::EDIT_OPEN);
    (calls.shut)(&mut controller);
    assert!(!processor.in_gesture(gain()));
    let mut expected = begun();
    expected.push(done(id::GAIN));
    assert_eq!(edits(controller.take_notices()), expected);
    end(controller, processor);
}

/// A gesture that was open before the editor is not the editor's.
pub(crate) fn leaves_one_begun_before_it(context: &CaseContext<'_>, calls: &EditorCalls) {
    let (mut controller, mut processor) = start(context, 0);
    edit(context, &mut controller, &mut processor, trigger::EDIT_OPEN);
    assert_eq!(edits(controller.take_notices()), begun());
    (calls.open)(context, &mut controller);
    (calls.shut)(&mut controller);
    assert_eq!(edits(controller.take_notices()), []);
    block(context, &mut processor);
    assert!(processor.in_gesture(gain()));
    edit(context, &mut controller, &mut processor, trigger::EDIT_END);
    assert_eq!(edits(controller.take_notices()), [done(id::GAIN)]);
    assert!(!processor.in_gesture(gain()));
    end(controller, processor);
}

/// A VST 3 plugin or an Audio Unit edits while it is inactive; the test plugin has no CLAP call
/// that begins a gesture then and leaves it open.
pub(crate) fn ends_one_of_an_inactive_plugin(context: &CaseContext<'_>, calls: &EditorCalls) {
    let mut plugin = load(context);
    (calls.open_inactive)(context, &mut plugin);
    trigger_plugin(&mut plugin, 0, trigger::EDIT_OPEN);
    (calls.shut_inactive)(&mut plugin);
    let mut expected = begun();
    expected.push(done(id::GAIN));
    assert_eq!(edits(plugin.take_notices()), expected);
    close(plugin);
}

/// The plugin says its window is destroyed, and the host ends the editor on a take.
pub(crate) fn ends_with_a_destroyed_editor(context: &CaseContext<'_>, calls: &EditorCalls) {
    let (mut controller, mut processor) = start(context, 0);
    (calls.open)(context, &mut controller);
    edit(context, &mut controller, &mut processor, trigger::EDIT_OPEN);
    assert_eq!(edits(controller.take_notices()), begun());
    trigger_controller(&mut controller, 0, trigger::EDITOR_CLOSED, None);
    let notices = controller.take_notices();
    assert!(notices.contains(&Notice::EditorClosed), "{notices:?}");
    assert_eq!(edits(notices), [done(id::GAIN)]);
    assert!(!processor.in_gesture(gain()));
    end(controller, processor);
}

/// The cases every format runs, by name.
pub(crate) const NAMES: [&str; 3] = [
    "closing_the_editor_ends_its_open_gestures",
    "an_editor_ends_a_gesture_not_read_yet",
    "an_editor_leaves_a_gesture_begun_before_it",
];

/// The name of [`ends_one_of_an_inactive_plugin`], which a CLAP plugin has no way to run.
pub(crate) fn inactive_name(format: Format) -> Option<&'static str> {
    (!clap(format)).then_some("closing_an_inactive_plugins_editor_ends_its_gestures")
}

/// The name of [`ends_with_a_destroyed_editor`], which only CLAP can say.
pub(crate) fn destroyed_name(format: Format) -> Option<&'static str> {
    clap(format).then_some("a_destroyed_editor_ends_its_gestures")
}
