//! The gestures the app has seen begin and not end, which the end of an editor ends.
//!
//! No format says whether a gesture came from the plugin's window or from elsewhere, such as a
//! hardware controller. Only one that was open before the editor opened is known not to be the
//! window's, and it is left. Every other is ended: a gesture left open for good keeps an app
//! writing automation over what it has, and one ended while a knob is still held loses no value.

#[cfg(any(feature = "vst3", all(feature = "au", target_os = "macos")))]
use std::sync::Arc;
#[cfg(any(feature = "vst3", all(feature = "au", target_os = "macos")))]
use std::sync::atomic::{AtomicBool, Ordering};

use tutti_plugin_types::{EditKind, Notice, ParamId};

/// What stays with the plugin from one activation to the next.
#[derive(Debug, Default)]
pub(crate) struct OpenGestures {
    /// Open, as the app has been told.
    open: Vec<ParamId>,
    /// Of those, the ones that were open when the editor was opened.
    before_editor: Vec<ParamId>,
    /// Ended here, whose end by the plugin is not told again.
    ended: Vec<ParamId>,
}

impl OpenGestures {
    /// Follows what a binding reported, and takes out the end of a gesture ended already. Once for
    /// each report.
    pub(crate) fn follow(&mut self, notices: &mut Vec<Notice>) {
        notices.retain(|notice| {
            let &Notice::Edit { id, kind } = notice else {
                return true;
            };
            match kind {
                EditKind::Begin => {
                    self.ended.retain(|&other| other != id);
                    if !self.open.contains(&id) {
                        self.open.push(id);
                    }
                }
                EditKind::End => {
                    self.open.retain(|&other| other != id);
                    self.before_editor.retain(|&other| other != id);
                    if let Some(at) = self.ended.iter().position(|&other| other == id) {
                        self.ended.swap_remove(at);
                        return false;
                    }
                }
                EditKind::Value(_) => {}
            }
            true
        });
    }

    /// An editor is about to be opened: what is open now is not its.
    pub(crate) fn editor_opens(&mut self) {
        self.before_editor.clone_from(&self.open);
    }

    /// An editor has ended. Returns the gestures this ends, in the order they began.
    pub(crate) fn end_editor(&mut self) -> Vec<ParamId> {
        let (left, ends): (Vec<_>, Vec<_>) = std::mem::take(&mut self.open)
            .into_iter()
            .partition(|id| self.before_editor.contains(id));
        self.open = left;
        self.ended.extend(&ends);
        ends
    }
}

/// The `End` notice of each of `ids`.
pub(crate) fn end_notices(ids: &[ParamId]) -> impl Iterator<Item = Notice> + '_ {
    ids.iter().map(|&id| Notice::Edit {
        id,
        kind: EditKind::End,
    })
}

/// The controller's end of the flags a VST 3 plugin's or an Audio Unit's processor answers
/// `in_gesture` from, one for each parameter. Dropping it ends every gesture.
#[cfg(any(feature = "vst3", all(feature = "au", target_os = "macos")))]
pub(crate) struct HeldFlags(Arc<[AtomicBool]>);

#[cfg(any(feature = "vst3", all(feature = "au", target_os = "macos")))]
impl HeldFlags {
    /// The controller's end and the processor's.
    pub(crate) fn new(params: usize) -> (HeldFlags, Arc<[AtomicBool]>) {
        let flags: Arc<[AtomicBool]> = (0..params).map(|_| AtomicBool::new(false)).collect();
        (HeldFlags(Arc::clone(&flags)), flags)
    }

    pub(crate) fn set(&self, slot: usize, is_held: bool) {
        self.0[slot].store(is_held, Ordering::Release);
    }

    #[cfg(all(feature = "au", target_os = "macos"))]
    pub(crate) fn get(&self, slot: usize) -> bool {
        self.0[slot].load(Ordering::Acquire)
    }
}

#[cfg(any(feature = "vst3", all(feature = "au", target_os = "macos")))]
impl Drop for HeldFlags {
    fn drop(&mut self) {
        for flag in &*self.0 {
            flag.store(false, Ordering::Release);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn edit(id: u32, kind: EditKind) -> Notice {
        Notice::Edit {
            id: ParamId::new(id),
            kind,
        }
    }

    fn follow(gestures: &mut OpenGestures, mut notices: Vec<Notice>) -> Vec<Notice> {
        gestures.follow(&mut notices);
        notices
    }

    #[test]
    fn an_editors_end_ends_what_began_in_it() {
        use EditKind::{Begin, End};
        let mut gestures = OpenGestures::default();
        follow(&mut gestures, vec![edit(1, Begin)]);
        gestures.editor_opens();
        follow(
            &mut gestures,
            vec![edit(3, Begin), edit(2, Begin), edit(4, Begin), edit(4, End)],
        );
        assert_eq!(gestures.end_editor(), [ParamId::new(3), ParamId::new(2)]);
        assert_eq!(gestures.end_editor(), []);
        // The plugin's own end of one ended here is not told again; that of the one left is.
        assert_eq!(
            follow(&mut gestures, vec![edit(3, End), edit(1, End)]),
            [edit(1, End)]
        );
        // A new gesture of one ended here ends as any does.
        assert_eq!(
            follow(&mut gestures, vec![edit(2, Begin), edit(2, End)]),
            [edit(2, Begin), edit(2, End)]
        );
    }
}
