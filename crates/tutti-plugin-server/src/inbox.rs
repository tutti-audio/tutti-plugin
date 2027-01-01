//! What the reader thread queues for the main thread, and what of it a wait may take.

use std::sync::mpsc::{Receiver, TryRecvError};

use tutti_ipc_channel::OwnedHandle;
use tutti_plugin_wire as wire;
use tutti_plugin_wire::{Ask, Request};

/// What the main thread waits for.
pub(crate) enum Event {
    /// A request of the client's, with the OS handles that came with it.
    Message(Vec<u8>, Vec<OwnedHandle>),
    /// The client is gone.
    End,
}

/// Who takes from the queue.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum DrainKind {
    /// The main loop's pass, with no plugin on the stack.
    FullPass,
    /// A turn inside a wait, where a plugin may be on the stack ([`Served`](crate::os::Served)).
    RunLoopTurn,
}

/// The queue, in the order the client sent.
pub(crate) struct Inbox {
    events: Receiver<Event>,
    /// Taken off the queue by a turn and left for the pass; all that the queue holds comes after
    /// it.
    held_back: Option<Event>,
}

impl Inbox {
    pub(crate) fn new(events: Receiver<Event>) -> Inbox {
        Inbox {
            events,
            held_back: None,
        }
    }

    /// The next event for `drain_kind`, without waiting; `None` when there is none it may take. A
    /// turn takes nothing that ends something, and so nothing after it either.
    pub(crate) fn next(&mut self, drain_kind: DrainKind) -> Option<Event> {
        let event = match self.held_back.take() {
            Some(event) => event,
            None => match self.events.try_recv() {
                Ok(event) => event,
                Err(TryRecvError::Disconnected) => Event::End,
                Err(TryRecvError::Empty) => return None,
            },
        };
        if drain_kind == DrainKind::RunLoopTurn && must_wait_for_pass(&event) {
            self.held_back = Some(event);
            return None;
        }
        Some(event)
    }
}

/// Whether doing `event` may end an editor, an activation or a plugin.
fn must_wait_for_pass(event: &Event) -> bool {
    let Event::Message(message, _) = event else {
        return true;
    };
    // One that cannot be read ends the server.
    let Ok(Request { ask, .. }) = wire::decode(message) else {
        return true;
    };
    match ask {
        // ARA's calls end objects, and none is to run under a plugin's frames, a licensing dialog's loop among them.
        Ask::Ara(_) => true,
        // A menu's item can do anything the plugin does: open a dialog with a loop of its own, or ask to close its
        // editor. None of that is to start under the plugin's frames, so it waits for the pass.
        Ask::RunMenuItem(_) => true,
        // An activation that fails may lose its plugin.
        Ask::Activate { .. }
        | Ask::Deactivate { .. }
        | Ask::Abandon
        | Ask::CloseEditor
        | Ask::Close => true,
        Ask::Load { .. }
        | Ask::SetWorkgroup(_)
        | Ask::Ports
        | Ask::Params
        | Ask::Save(_)
        | Ask::Restore(..)
        | Ask::SetBypass(_)
        | Ask::IsBypassed
        | Ask::SetTrack(_)
        | Ask::PortConfigs
        | Ask::CurrentPortConfig
        | Ask::SelectPortConfig(_)
        | Ask::NoteNames
        | Ask::CompatibleParam { .. }
        | Ask::Programs
        | Ask::ControlPages
        | Ask::ShowAutomation { .. }
        | Ask::ShowMapping { .. }
        | Ask::LoadPreset { .. }
        | Ask::MenuItems { .. }
        | Ask::SetValues { .. }
        | Ask::ReadValues
        | Ask::Blocked
        | Ask::Value { .. }
        | Ask::ValueToText { .. }
        | Ask::TextToValue { .. }
        | Ask::ToPlain { .. }
        | Ask::ToNormalized { .. }
        | Ask::OpenEditor { .. }
        | Ask::OpenEditorIn { .. }
        | Ask::EditorSize
        | Ask::EditorCanResize
        | Ask::EditorAdjustSize { .. }
        | Ask::EditorSetSize { .. }
        | Ask::EditorSetScale { .. } => false,
    }
}

#[cfg(test)]
mod tests;
