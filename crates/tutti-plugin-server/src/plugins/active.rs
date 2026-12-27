//! One activation, from the main thread.

use std::sync::Arc;

use tutti_ipc_channel::OwnedHandle;
use tutti_plugin_host::tutti_plugin_db::Format;
use tutti_plugin_host::{Controller, Plugin};
use tutti_plugin_types::ParamId;
use tutti_plugin_types::{ControllerCounts, Error, ErrorKind, InstanceId, Notice, Setup};
use tutti_plugin_wire::Answer;
use tutti_units::Normalized;

use crate::audio::{self, Either, Running, Signal, Width};
use crate::os::CurrentWorkgroup;
use crate::plugins::{State, closed};

/// How an activation is to end.
#[derive(Clone, Copy)]
pub(super) enum End {
    Deactivate,
    Close,
}

impl End {
    pub(super) fn name(self) -> &'static str {
        match self {
            End::Deactivate => "deactivate",
            End::Close => "close",
        }
    }
}

pub(super) struct Active {
    /// `None` once the app dropped it.
    pub(super) controller: Option<Controller>,
    /// The audio thread, until it is joined.
    thread: Option<std::thread::JoinHandle<Either>>,
    /// The processor, once the thread has given it back.
    pub(super) processor: Option<Either>,
    /// The call that waits for the activation to end.
    pub(super) ending: Option<(u64, End)>,
    /// The app dropped the controller.
    pub(super) abandoned: bool,
    /// The counts the client was last told.
    sent: ControllerCounts,
    /// Whether the controller is told each value beside the processor (VST 3 and Audio Units).
    is_told: bool,
    /// The mark of the last values the controller was told.
    pub(super) told_mark: u64,
    sent_mark: u64,
}

/// An activation that has ended.
pub(super) struct Ended {
    pub(super) call: u64,
    pub(super) how: End,
    pub(super) answer: Result<Answer, Error>,
    /// The plugin, inactive again, with its last notices.
    pub(super) plugin: Option<(Plugin, Vec<Notice>)>,
}

/// Activates `plugin` and starts its audio thread. Returns what the instance now is (nothing, for a
/// plugin that was lost) and the answer.
pub(super) fn activate<F: Width>(
    id: InstanceId,
    plugin: Plugin,
    setup: Setup,
    handles: Vec<OwnedHandle>,
    edits: &[(ParamId, Normalized)],
    signal: &Arc<Signal>,
    workgroup: CurrentWorkgroup,
) -> (Option<State>, Result<Answer, Error>) {
    let responder = match audio::open::<F>(handles, &setup) {
        Ok(responder) => responder,
        Err(error) => return (Some(State::Inactive(plugin)), Err(error)),
    };
    let (mut controller, processor) = match plugin.activate::<F>(setup.clone()) {
        Ok(halves) => halves,
        Err(failed) => {
            let (plugin, error) = failed.into_parts();
            return (Some(State::Inactive(plugin)), Err(error));
        }
    };
    for &(param, value) in edits {
        // A read-only parameter's is its controller's already, and no app could set it either.
        let _ = controller.set(param, value);
    }
    signal.begin();
    let accepts = Box::new(processor.accepts().clone());
    let name = format!("tp-audio-{}", id.0);
    let params: Vec<_> = controller
        .check_writable()
        .into_iter()
        .map(|(id, writable)| (id, writable.err()))
        .collect();
    let signal = Arc::clone(signal);
    let Running { thread, realtime } = match audio::start(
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
    let is_told = matches!(controller.plugin_id().format(), Format::Vst3 | Format::Au);
    let answer = Answer::Activated {
        activation: controller.activation().clone(),
        params,
        bypass_param: controller.bypass_param(),
        realtime,
        accepts,
    };
    let active = Active {
        controller: Some(controller),
        thread: Some(thread),
        processor: None,
        ending: None,
        abandoned: false,
        sent: ControllerCounts::default(),
        is_told,
        told_mark: 0,
        sent_mark: 0,
    };
    (Some(State::Active(Box::new(active))), Ok(answer))
}

impl Active {
    pub(super) fn controller(&mut self) -> Result<&mut Controller, Error> {
        self.controller.as_mut().ok_or_else(|| closed("controller"))
    }

    /// The notices, and the controller's counts when they have changed.
    pub(super) fn take(&mut self) -> (Vec<Notice>, Option<ControllerCounts>) {
        let Some(controller) = &mut self.controller else {
            return (Vec::new(), None);
        };
        let notices = controller.take_notices();
        let now = controller.counts();
        let changed = (now != self.sent).then(|| {
            self.sent = now;
            now
        });
        (notices, changed)
    }

    /// Takes the processor back from an audio thread that has stopped.
    /// The mark the client is now to hear of, if it is further than the last one. Asked before the
    /// notices are taken, so that it goes after all that was reported before it.
    pub(super) fn further(&mut self, signal: &Signal) -> Option<u64> {
        let mark = match self.is_told {
            true => signal.reached().min(self.told_mark),
            false => signal.reached(),
        };
        (mark > self.sent_mark).then(|| {
            self.sent_mark = mark;
            mark
        })
    }

    pub(super) fn join(&mut self, signal: &Signal) {
        if signal.stopped()
            && let Some(thread) = self.thread.take()
        {
            // A thread that panics ends this process, so a join gives the processor.
            self.processor = thread.join().ok();
        }
    }

    /// Deactivates or closes. The controller and the processor must be there.
    pub(super) fn finish(mut self) -> Option<Ended> {
        let (call, how) = self.ending.take()?;
        let (controller, processor) = (self.controller.take()?, self.processor.take()?);
        let failed = |error: Error| Ended {
            call,
            how,
            answer: Err(error),
            plugin: None,
        };
        let refused = |why: &str| Error::new(ErrorKind::Busy, format!("{}: {why}", how.name()));
        Some(match how {
            End::Deactivate => {
                let deactivated = match processor {
                    Either::Single(processor) => controller.deactivate(processor).map_err(drop),
                    Either::Double(processor) => controller.deactivate(processor).map_err(drop),
                };
                match deactivated {
                    Ok(deactivated) => Ended {
                        call,
                        how,
                        answer: Ok(Answer::Deactivated {
                            stop_error: deactivated.stop_error,
                            pending: deactivated.pending,
                        }),
                        plugin: Some((deactivated.plugin, deactivated.notices)),
                    },
                    Err(()) => failed(refused("the plugin was not deactivated")),
                }
            }
            End::Close => {
                let closed = match processor {
                    Either::Single(processor) => controller.close(processor).map_err(drop),
                    Either::Double(processor) => controller.close(processor).map_err(drop),
                };
                match closed {
                    Ok(closed) => Ended {
                        call,
                        how,
                        answer: Ok(Answer::Closed(closed)),
                        plugin: None,
                    },
                    Err(()) => failed(refused("the plugin was not closed")),
                }
            }
        })
    }
}
