//! One activation, from the main thread.

use std::collections::BTreeSet;
use std::sync::Arc;
#[cfg(feature = "in-app")]
use std::time::Duration;

use tutti_ipc_channel::OwnedHandle;
use tutti_plugin_host::tutti_plugin_db::Format;
use tutti_plugin_host::{Controller, Plugin};
use tutti_plugin_types::ParamId;
use tutti_plugin_types::{ControllerCounts, Error, ErrorKind, InstanceId, Notice, Setup};
use tutti_plugin_wire::{Answer, table};
use tutti_units::Normalized;

use crate::audio::{self, AnyProcessor, AudioSignals, AudioThread, SampleWidth};
use crate::os::CurrentWorkgroup;
use crate::plugins::{State, closed};

/// How an activation is to end.
#[derive(Clone, Copy)]
pub(super) enum ActivationEnd {
    Deactivate,
    Close,
}

impl ActivationEnd {
    pub(super) fn name(self) -> &'static str {
        match self {
            ActivationEnd::Deactivate => "deactivate",
            ActivationEnd::Close => "close",
        }
    }
}

pub(super) struct Active {
    /// Ends the audio thread's waits from this side.
    disconnect: tutti_ipc_exchange::DisconnectHandle,
    /// `None` once the app dropped it.
    pub(super) controller: Option<Controller>,
    /// The audio thread, until it is joined.
    thread: Option<std::thread::JoinHandle<AnyProcessor>>,
    /// The processor, once the thread has given it back.
    pub(super) processor: Option<AnyProcessor>,
    /// The call that waits for the activation to end.
    pub(super) requested_end: Option<(u64, ActivationEnd)>,
    /// The values the client asked the deactivation to keep.
    pub(super) client_pending: Vec<(ParamId, Normalized, u64)>,
    /// The app dropped the controller.
    pub(super) is_abandoned: bool,
    /// The counts the client was last told.
    sent_counts: ControllerCounts,
    /// Whether the controller is told each value beside the processor (VST 3 and Audio Units).
    takes_values_at_once: bool,
    /// An Audio Unit: it has a value once the main thread has set it. Its processor keeps one for
    /// the next block, which is when it is heard, and a flush gives it nothing.
    has_values_from_the_call: bool,
    /// The mark of the last values the controller was told.
    pub(super) controller_mark: u64,
    sent_mark: u64,
}

/// An activation that has ended.
pub(super) struct FinishedActivation {
    pub(super) call: u64,
    pub(super) end_kind: ActivationEnd,
    pub(super) answer: Result<Answer, Error>,
    /// The plugin, inactive again, its last notices still to be taken.
    pub(super) plugin: Option<Plugin>,
}

/// Activates `plugin` and starts its audio thread. Returns what the instance now is (nothing, for a
/// plugin that was lost) and the answer.
pub(super) fn activate<F: SampleWidth>(
    id: InstanceId,
    plugin: Plugin,
    setup: Setup,
    mut handles: Vec<OwnedHandle>,
    (edits, room): (&[(ParamId, Option<Normalized>)], u32),
    signal: &Arc<AudioSignals>,
    workgroup: CurrentWorkgroup,
) -> (Option<State>, Result<Answer, Error>) {
    // The table's handle comes last, after the exchange's.
    let opened = handles
        .pop()
        .ok_or_else(|| Error::new(ErrorKind::Malformed, "activate: no table of parameters"))
        .and_then(|handle| table::open(handle, room as usize))
        .and_then(|turn_table| Ok((turn_table, audio::open_responder::<F>(handles, &setup)?)));
    let (turn_table, responder) = match opened {
        Ok(opened) => opened,
        Err(error) => return (Some(State::Inactive(plugin)), Err(error)),
    };
    let mut plugin = plugin;
    // Answered before the plugin is activated, so that it sees one activation. Where its list is
    // another once it is, it is asked about again below.
    let declared = plugin.params().map_or(0, |params| params.len());
    if declared > turn_table.len() {
        let needed = Answer::NeedsRoom(u32::try_from(declared).unwrap_or(u32::MAX));
        return (Some(State::Inactive(plugin)), Ok(needed));
    }
    let (mut controller, mut processor) = match plugin.activate::<F>(setup.clone()) {
        Ok(halves) => halves,
        Err(failed) => {
            let (plugin, error) = failed.into_parts();
            return (Some(State::Inactive(plugin)), Err(error));
        }
    };
    let count = controller.check_writable().len();
    if count > turn_table.len() {
        let needed = Answer::NeedsRoom(u32::try_from(count).unwrap_or(u32::MAX));
        return match controller.deactivate(processor) {
            Ok(deactivated) => (Some(State::Inactive(deactivated.plugin)), Ok(needed)),
            Err(failed) => (None, Err(failed.into_parts().1)),
        };
    }
    // Before anything is set, and before the first block.
    controller.share(&turn_table);
    processor.share(&turn_table);
    for &(param, value) in edits {
        // The processor has not had the edit. Where the plugin has changed its values since, it
        // gets the plugin's own.
        if let Some(value) = value.or_else(|| controller.value(param).ok()) {
            // A read-only parameter's is its controller's already, and no app could set it either.
            let _ = controller.set(param, value);
        }
    }
    // What the plugin edited as it was activated is read now, so that it is among what the
    // processor has to give it, and newer than the edits above.
    let set_by = turn_table.draw();
    controller.end_call();
    // The client draws its next turn from the answer, after this one. What the plugin says
    // during a call from now on is then newer than the values it was given above, though no
    // block has taken them yet.
    controller.heard(set_by);
    signal.reset_for_activation(controller.plugin_id().format() == Format::Vst3);
    let accepts = Box::new(processor.accepts().clone());
    // The edits whose values the plugin was given, and those made as it was activated: the client
    // shows no other as pending.
    let given = edits.iter().filter(|(_, value)| value.is_some());
    let given = given.map(|&(id, _)| id);
    let made_since = controller.pending().into_iter().map(|(id, _)| id);
    let made_since = made_since.filter(|&id| controller.turn_of_value(id) > set_by);
    let edits = given
        .chain(made_since)
        .collect::<BTreeSet<_>>()
        .into_iter()
        .map(|id| (id, controller.turn_of_given(id)))
        .collect();
    let disconnect = responder.disconnect_handle();
    let name = format!("tp-audio-{}", id.0);
    let params: Vec<_> = controller
        .check_writable()
        .into_iter()
        .map(|(id, writable)| (id, writable.err()))
        .collect();
    let signal = Arc::clone(signal);
    let AudioThread { thread, realtime } = match audio::start_audio_thread(
        name,
        responder,
        processor,
        &setup,
        params.len(),
        signal,
        workgroup,
    ) {
        Ok(running) => running,
        Err((error, processor)) => {
            let plugin = processor
                .and_then(|processor| controller.deactivate(processor).ok())
                .map(|deactivated| State::Inactive(deactivated.plugin));
            return (plugin, Err(error));
        }
    };
    let takes_values_at_once = matches!(controller.plugin_id().format(), Format::Vst3 | Format::Au);
    let has_values_from_the_call = controller.plugin_id().format() == Format::Au;
    let answer = Answer::Activated {
        activation: Box::new(controller.activation().clone()),
        params,
        bypass_param: controller.bypass_param(),
        realtime,
        accepts,
        edits,
    };
    let active = Active {
        disconnect,
        controller: Some(controller),
        thread: Some(thread),
        processor: None,
        requested_end: None,
        client_pending: Vec::new(),
        is_abandoned: false,
        sent_counts: ControllerCounts::default(),
        takes_values_at_once,
        has_values_from_the_call,
        controller_mark: 0,
        sent_mark: 0,
    };
    (Some(State::Active(Box::new(active))), Ok(answer))
}

impl Active {
    /// Whether the controller is asked before the processor gets a set value: VST 3.
    pub(super) fn is_asked_first(&self) -> bool {
        self.takes_values_at_once && !self.has_values_from_the_call
    }

    pub(super) fn controller(&mut self) -> Result<&mut Controller, Error> {
        self.controller.as_mut().ok_or_else(|| closed("controller"))
    }

    /// Whether something newer than the edit of `id` has been given the plugin.
    pub(super) fn is_edit_replaced(&self, id: ParamId) -> bool {
        self.controller
            .as_ref()
            .is_some_and(|controller| controller.is_edit_replaced(id))
    }

    /// The notices, and the controller's counts when they have changed.
    pub(super) fn take_notices_and_counts(&mut self) -> (Vec<Notice>, Option<ControllerCounts>) {
        let Some(controller) = &mut self.controller else {
            return (Vec::new(), None);
        };
        let notices = controller.take_notices();
        let now = controller.counts();
        let changed = (now != self.sent_counts).then(|| {
            self.sent_counts = now;
            now
        });
        (notices, changed)
    }

    /// Takes the processor back from an audio thread that has stopped.
    /// The mark the client is now to hear of, if it is further than the last one. Asked before the
    /// notices are taken, so that it goes after all that was reported before it.
    pub(super) fn newly_reached_mark(&mut self, signal: &AudioSignals) -> Option<u64> {
        let processor_mark = match self.has_values_from_the_call {
            true => signal.received_mark(),
            false => signal.reached_mark(),
        };
        let mark = match self.takes_values_at_once {
            true => processor_mark.min(self.controller_mark),
            false => processor_mark,
        };
        (mark > self.sent_mark).then(|| {
            self.sent_mark = mark;
            mark
        })
    }

    pub(super) fn join_if_stopped(&mut self, signal: &AudioSignals) {
        if signal.is_stopped()
            && let Some(thread) = self.thread.take()
        {
            // A thread that panicked never says it has stopped, so a join here gives the processor.
            self.processor = thread.join().ok();
        }
    }

    /// Has the audio thread stop, without the client's having dropped its processor. A block in
    /// progress is answered first. A block that arrives as this is called may fail instead, as one
    /// sent after the server has ended does.
    pub(super) fn stop(&self, signal: &AudioSignals) {
        if signal.stop.ask() {
            self.disconnect.disconnect();
        }
    }

    /// Whether the audio thread may never give the processor back: it is gone without saying it
    /// has stopped, or it has been in one block for `hung_after`.
    #[cfg(feature = "in-app")]
    pub(super) fn is_leaked(&self, signal: &AudioSignals, hung_after: Duration) -> bool {
        !signal.is_stopped()
            && self.thread.as_ref().is_some_and(|thread| {
                thread.is_finished()
                    || signal
                        .time_in_current_block()
                        .is_some_and(|time| time >= hung_after)
            })
    }

    /// Closes the plugin of an activation whose audio thread has stopped, for nobody to hear of.
    #[cfg(feature = "in-app")]
    pub(super) fn close(mut self) {
        let (Some(controller), Some(processor)) = (self.controller.take(), self.processor.take())
        else {
            return;
        };
        // A failure is nobody's to hear: the connection is gone.
        match processor {
            AnyProcessor::Single(processor) => drop(controller.close(processor)),
            AnyProcessor::Double(processor) => drop(controller.close(processor)),
        }
    }

    /// Deactivates or closes. The controller and the processor must be there.
    pub(super) fn finish(mut self) -> Option<FinishedActivation> {
        let (call, end_kind) = self.requested_end.take()?;
        let (controller, processor) = (self.controller.take()?, self.processor.take()?);
        let failed = |error: Error| FinishedActivation {
            call,
            end_kind,
            answer: Err(error),
            plugin: None,
        };
        let refused =
            |why: &str| Error::new(ErrorKind::Busy, format!("{}: {why}", end_kind.name()));
        Some(match end_kind {
            ActivationEnd::Deactivate => {
                let deactivated = match processor {
                    AnyProcessor::Single(processor) => {
                        controller.deactivate(processor).map_err(drop)
                    }
                    AnyProcessor::Double(processor) => {
                        controller.deactivate(processor).map_err(drop)
                    }
                };
                match deactivated {
                    Ok(deactivated) => FinishedActivation {
                        call,
                        end_kind,
                        answer: Ok(Answer::Deactivated {
                            stop_error: deactivated.stop_error,
                            pending: deactivated.pending,
                        }),
                        plugin: Some(deactivated.plugin),
                    },
                    Err(()) => failed(refused("the plugin was not deactivated")),
                }
            }
            ActivationEnd::Close => {
                let closed = match processor {
                    AnyProcessor::Single(processor) => controller.close(processor).map_err(drop),
                    AnyProcessor::Double(processor) => controller.close(processor).map_err(drop),
                };
                match closed {
                    Ok(closed) => FinishedActivation {
                        call,
                        end_kind,
                        answer: Ok(Answer::Closed(closed)),
                        plugin: None,
                    },
                    Err(()) => failed(refused("the plugin was not closed")),
                }
            }
        })
    }
}
