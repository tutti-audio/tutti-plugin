//! An activation's two ends on the app's side: how [`Plugin::activate`](crate::Plugin::activate) makes them, and the
//! main thread's [`Controller`].

use std::borrow::Cow;
use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use tutti_buffers::Float;
use tutti_ipc_exchange::{Layout as Slots, Requester};
use tutti_plugin_db::Format;
use tutti_plugin_types::{
    Activation, Closed, ControllerCounts, Deactivated, EditKind, Error, ErrorKind, Failed,
    InstanceId, Notice, ParamId, ParamInfo, Setup, State,
};
use tutti_units::Normalized;

use crate::connection::Connection;
use crate::gestures::Gestures;
use crate::heard::Heard;
use crate::reply::{self, lost};
use crate::values::{self, Values};
use crate::{Editor, Plugin, Processor, Reply};
use tutti_plugin_wire::block::Shape;
use tutti_plugin_wire::{Answer, Ask};

/// What an activation answers.
///
/// The [`Failed`] has the plugin back, inactive, or `None` when it is gone with its server.
pub type Activate<F> = Reply<(Controller, Processor<F>), Failed<Option<Plugin>>>;

/// What [`Controller::deactivate`] answers.
///
/// The [`Failed`] has both halves back when the processor was another plugin's, and `None` when the plugin is gone.
pub type Deactivate<F> = Reply<Deactivated<Plugin>, Failed<Option<(Controller, Processor<F>)>>>;

/// What [`Controller::close`] answers.
///
/// The [`Failed`] is that of [`Deactivate`].
pub type Close<F> = Reply<Closed, Failed<Option<(Controller, Processor<F>)>>>;

/// The slots of an activation's exchange. Two: the request that is out and the one after a miss.
const DEPTH: usize = 2;

pub(crate) fn activate<F: Float>(plugin: Plugin, setup: Setup) -> Activate<F> {
    let (connection, instance, format) = plugin.pass_on();
    let back = move |connection, error: Error| {
        Err(Failed::new(
            Some(Plugin::new(connection, instance, format)),
            error,
        ))
    };
    let shape = Shape::of::<F>(&setup);
    let (exchange, handles) = match exchange(&shape) {
        Ok(made) => made,
        Err(error) => {
            return connection.refused(
                Plugin::new(Arc::clone(&connection), instance, format),
                error,
            );
        }
    };
    let alive = Arc::new(());
    connection.watch(exchange.disconnect_handle(), Arc::downgrade(&alive));
    let link = Arc::downgrade(&connection);
    // What the app has not taken: the activation satisfies some of it, and its processor is owed the edits.
    let untaken = connection.take_notices(instance);
    let ask = Ask::Activate {
        setup,
        wide: F::WIDTH == <f64 as Float>::WIDTH,
        edits: edited(&untaken),
    };
    connection.ask_as(instance, ask, handles, reply::taken_failed, move |answer| {
        let connection = link.upgrade().ok_or_else(|| {
            lost(Error::new(
                ErrorKind::Gone,
                "activate: the server was dropped",
            ))
        })?;
        match answer {
            Ok(Answer::Activated {
                activation,
                params,
                realtime,
            }) => {
                let left = untaken.iter().filter_map(Notice::before_activation);
                connection.give_back(instance, left.collect());
                let (values, waiting) = values::channel(params);
                let gestures = Arc::new(Gestures::new(waiting.ids()));
                let heard = Heard {
                    format,
                    gestures: Arc::clone(&gestures),
                    values: Arc::clone(&values),
                };
                // After the notices not taken are back: their edits are pending, as are those of the activation.
                connection.hear(instance, heard);
                let ended = Arc::new(AtomicBool::new(false));
                let processor = Processor::new(
                    instance,
                    exchange,
                    shape,
                    waiting,
                    gestures,
                    Arc::clone(&ended),
                    alive,
                );
                let controller = Controller {
                    connection,
                    id: instance,
                    format,
                    activation,
                    values,
                    ended,
                    realtime,
                    open: true,
                };
                Ok((controller, processor))
            }
            Ok(_) => {
                connection.give_back(instance, untaken);
                back(
                    connection,
                    Error::new(ErrorKind::Malformed, "activate: another call's answer"),
                )
            }
            Err(error) if error.kind() == ErrorKind::Gone => {
                connection.remove(instance);
                Err(lost(error))
            }
            Err(error) => {
                connection.give_back(instance, untaken);
                back(connection, error)
            }
        }
    })
}

/// An exchange of `shape`'s slots, and the handles of the server's end.
fn exchange(shape: &Shape) -> Result<(Requester, Vec<tutti_ipc_channel::OwnedHandle>), Error> {
    let slots = Slots::new(shape.request_len(), shape.reply_len(), DEPTH).map_err(|e| {
        Error::new(
            ErrorKind::Unsupported,
            "activate: the blocks of this setup are too large to carry to the server",
        )
        .with_source(e)
    })?;
    let failed = || {
        Error::new(
            ErrorKind::Io,
            "activate: no shared memory for the plugin's blocks",
        )
    };
    let (exchange, peer) = Requester::create(slots).map_err(|e| failed().with_source(e))?;
    Ok((exchange, peer.into()))
}

/// The last value each parameter was edited to in `notices`.
fn edited(notices: &[Notice]) -> Vec<(ParamId, Normalized)> {
    let mut values = Vec::new();
    for notice in notices {
        if let &Notice::Edit {
            id,
            kind: EditKind::Value(value),
        } = notice
        {
            merge(&mut values, vec![(id, value)]);
        }
    }
    values
}

/// The error of an answer to another call than `call`.
fn another(call: &str) -> Error {
    Error::new(
        ErrorKind::Malformed,
        format!("{call}: another call's answer"),
    )
}

/// Takes the answer of a `call` that answers a value.
fn normalized(
    call: &'static str,
) -> impl FnOnce(Result<Answer, Error>) -> Result<Normalized, Error> + Send + 'static {
    move |answer| match answer? {
        Answer::Value(value) => Ok(value),
        _ => Err(another(call)),
    }
}

/// `values`, with those of `over` in place of their parameter's, in id order.
fn merge(values: &mut Vec<(ParamId, Normalized)>, over: Vec<(ParamId, Normalized)>) {
    values.retain(|(id, _)| over.binary_search_by_key(id, |(id, _)| *id).is_err());
    values.extend(over);
    values.sort_by_key(|(id, _)| *id);
}

/// The main thread's half of an activated plugin in a server: `tutti_plugin_host::Controller` over there.
///
/// Dropping it ends the plugin, without waiting; the processor then answers [`ErrorKind::Gone`].
pub struct Controller {
    connection: Arc<Connection>,
    id: InstanceId,
    format: Format,
    activation: Activation,
    values: Arc<Values>,
    /// Tells the processor that the activation has ended.
    ended: Arc<AtomicBool>,
    realtime: Option<Error>,
    open: bool,
}

impl Controller {
    /// The activation's report: latency, tail, ports and layout, as of the last [`take_notices`](Self::take_notices).
    #[must_use]
    pub fn activation(&self) -> &Activation {
        &self.activation
    }

    /// The name of this instance.
    #[must_use]
    pub fn id(&self) -> InstanceId {
        self.id
    }

    /// Why the server's audio thread for this plugin does not have real-time priority; `None` when it has, and for an
    /// offline setup, which asks for none.
    #[must_use]
    pub fn realtime_refused(&self) -> Option<&Error> {
        self.realtime.as_ref()
    }

    /// The editor of the active plugin, as [`Plugin::editor`](crate::Plugin::editor).
    pub fn editor(&mut self) -> Option<Editor<'_>> {
        Some(Editor::new(&self.connection, self.id))
    }

    /// Sets a parameter, as `tutti_plugin_host::Controller::set`. It never waits: the value is recorded here, goes to
    /// the plugin with the next block or flush, where a change pushed for that block wins over it, and is
    /// [pending](Self::pending) until an answer says the plugin took it. A VST 3 edit controller is told at once; a
    /// value it refuses comes back as [`Notice::SetRefused`].
    ///
    /// # Errors
    ///
    /// As the in-process host's: [`ErrorKind::NotFound`] for a parameter the plugin did not list at activation,
    /// [`ErrorKind::Refused`] for a read-only one and [`ErrorKind::Malformed`] for one without a range.
    pub fn set(&mut self, id: ParamId, value: Normalized) -> Result<(), Error> {
        self.values.set().store(id, value)?;
        if self.format == Format::Vst3 {
            tell(&self.connection, self.id, id, value);
        }
        Ok(())
    }

    /// The values set, and for a VST 3 plugin those its user edited in the plugin's own window, that the plugin is not
    /// known to have taken, in id order, as `tutti_plugin_host::Controller::pending`. An edit is here as soon as the
    /// server has told of it.
    #[must_use]
    pub fn pending(&self) -> Vec<(ParamId, Normalized)> {
        self.values.set().pending()
    }

    /// The parameter's value, as `tutti_plugin_host::Controller::value`: the [pending](Self::pending) one, ready at
    /// once, else what the server's plugin answers.
    ///
    /// # Errors
    ///
    /// The in-process host's.
    pub fn value(&mut self, id: ParamId) -> Reply<Normalized> {
        let pending = self.values.set().pending_of(id);
        match pending {
            Some(value) => Reply::answered(Ok(value), Arc::clone(&self.connection), reply::taken),
            None => self
                .connection
                .ask(self.id, Ask::Value { id }, normalized("value")),
        }
    }

    /// The parameters with what the plugin says of each, as `tutti_plugin_host::Controller::params`.
    pub fn params(&mut self) -> Reply<Vec<Result<ParamInfo, Error>>> {
        self.connection
            .ask(self.id, Ask::Params, |answer| match answer? {
                Answer::Params(params) => Ok(params),
                _ => Err(another("params")),
            })
    }

    /// The plugin's text for `value`, as `tutti_plugin_host::Controller::value_to_text`.
    pub fn value_to_text(&mut self, id: ParamId, value: Normalized) -> Reply<String> {
        let ask = Ask::ValueToText { id, value };
        self.connection.ask(self.id, ask, |answer| match answer? {
            Answer::Text(text) => Ok(text),
            _ => Err(another("value_to_text")),
        })
    }

    /// The value the plugin reads `text` as, as `tutti_plugin_host::Controller::text_to_value`.
    pub fn text_to_value(&mut self, id: ParamId, text: &str) -> Reply<Normalized> {
        let text = Cow::Borrowed(text);
        let ask = Ask::TextToValue { id, text };
        self.connection
            .ask(self.id, ask, normalized("text_to_value"))
    }

    /// `value` on the plugin's plain scale, as `tutti_plugin_host::Controller::to_plain`.
    pub fn to_plain(&mut self, id: ParamId, value: Normalized) -> Reply<f64> {
        let ask = Ask::ToPlain { id, value };
        self.connection.ask(self.id, ask, |answer| match answer? {
            Answer::Plain(plain) => Ok(plain),
            _ => Err(another("to_plain")),
        })
    }

    /// The value of `plain`, a number on the plugin's plain scale, as
    /// `tutti_plugin_host::Controller::to_normalized`.
    pub fn to_normalized(&mut self, id: ParamId, plain: f64) -> Reply<Normalized> {
        let ask = Ask::ToNormalized { id, plain };
        self.connection
            .ask(self.id, ask, normalized("to_normalized"))
    }

    /// What the plugin told the host since the last take, of what has arrived, in the order one take in process gives.
    /// It never waits.
    #[must_use = "a take consumes the plugin's edits and restart requests: dropping it loses them"]
    pub fn take_notices(&mut self) -> Vec<Notice> {
        let notices = self.connection.take_notices(self.id);
        if let Some((activation, _)) = self.connection.status(self.id) {
            self.activation = activation;
        }
        notices
    }

    /// The controller's counts, as the server last sent them.
    #[must_use]
    pub fn counts(&self) -> ControllerCounts {
        self.connection
            .status(self.id)
            .map(|(_, counts)| counts)
            .unwrap_or_default()
    }

    /// The plugin's state, as `tutti_plugin_host::Controller::save`, with the values that are
    /// [pending](Self::pending) at this call among [`State::pending`].
    pub fn save(&mut self) -> Reply<State> {
        let pending = self.pending();
        self.connection.ask(self.id, Ask::Save, move |answer| {
            let Answer::Saved(mut state) = answer? else {
                return Err(Error::new(
                    ErrorKind::Malformed,
                    "save: another call's answer",
                ));
            };
            merge(&mut state.pending, pending);
            Ok(state)
        })
    }

    /// Restores `state` into the active plugin while blocks may run, as `tutti_plugin_host::Controller::restore`: a
    /// value set before this call is no longer pending and no block sent after it gives it to the plugin, and
    /// [`State::pending`] is [set](Self::set) when the answer arrives. Values set meanwhile wait for the answer.
    ///
    /// The answer has the values of [`State::pending`] that `set` refused.
    ///
    /// # Errors
    ///
    /// The in-process host's. The values pending before the call then still are.
    pub fn restore(&mut self, state: &State) -> Reply<Vec<(ParamId, Error)>> {
        // The values go to the processor from here, after the state: the server gets none.
        let pending = state.pending.clone();
        let state = if pending.is_empty() {
            Cow::Borrowed(state)
        } else {
            let mut stripped = state.clone();
            stripped.pending.clear();
            Cow::Owned(stripped)
        };
        self.values.begin_restore();
        let before = self.values.set().new_epoch();
        let values = Arc::clone(&self.values);
        let link = Arc::downgrade(&self.connection);
        let (instance, format) = (self.id, self.format);
        self.connection
            .ask(self.id, Ask::Restore(state), move |answer| {
                let restored = match answer {
                    Ok(Answer::Restored) => Ok(()),
                    Ok(_) => Err(Error::new(
                        ErrorKind::Malformed,
                        "restore: another call's answer",
                    )),
                    Err(error) => Err(error),
                };
                let outcome = match restored {
                    Ok(()) => {
                        let mut refused = Vec::new();
                        for (id, value) in pending {
                            let stored = values.set().store(id, value);
                            match stored {
                                Err(error) => refused.push((id, error)),
                                Ok(()) if format == Format::Vst3 => {
                                    if let Some(connection) = link.upgrade() {
                                        tell(&connection, instance, id, value);
                                    }
                                }
                                Ok(()) => {}
                            }
                        }
                        Ok(refused)
                    }
                    Err(error) => {
                        values.set().put_back(&before);
                        Err(error)
                    }
                };
                values.end_restore();
                outcome
            })
    }

    /// Ends the activation, as `tutti_plugin_host::Controller::deactivate`: the server stops the plugin's audio thread,
    /// after the block it runs, and deactivates on its main thread.
    ///
    /// # Errors
    ///
    /// A [`Failed`] giving both back, at once, when the processor is another plugin's. It gives nothing back when the
    /// plugin is gone: its server has ended ([`Server::exit`](crate::Server::exit) says so), or the server ended the
    /// plugin alone.
    #[expect(
        clippy::result_large_err,
        reason = "the failure gives both halves back"
    )]
    pub fn deactivate<F: Float>(mut self, processor: Processor<F>) -> Deactivate<F> {
        let connection = Arc::clone(&self.connection);
        if processor.instance() != self.id {
            let error = Error::new(
                ErrorKind::InvalidInput,
                "deactivate: the processor belongs to another plugin",
            );
            return connection.refused((self, processor), error);
        }
        // A late answer that has arrived may say a value was taken.
        processor.end();
        let pending = self.pending();
        let (id, format) = (self.id, self.format);
        self.end();
        let link = Arc::downgrade(&connection);
        connection.ask_as(
            id,
            Ask::Deactivate,
            Vec::new(),
            reply::taken_failed,
            move |answer| {
                let Answer::Deactivated {
                    refused,
                    pending: mut theirs,
                } = answer.map_err(lost)?
                else {
                    return Err(lost(another("deactivate")));
                };
                let connection = link.upgrade().ok_or_else(|| {
                    lost(Error::new(
                        ErrorKind::Gone,
                        "deactivate: the server was dropped",
                    ))
                })?;
                merge(&mut theirs, pending);
                let mut notices = connection.take_notices(id);
                // The next activation reads the tail, as the in-process host's deactivate says nothing of it.
                notices.retain(|notice| !matches!(notice, Notice::TailChanged(_)));
                let mut deactivated = Deactivated::new(Plugin::new(connection, id, format));
                deactivated.refused = refused;
                deactivated.pending = theirs;
                deactivated.notices = notices;
                Ok(deactivated)
            },
        )
    }

    /// Ends the plugin, as `tutti_plugin_host::Controller::close`. It is closed whether or not the reply is taken.
    ///
    /// # Errors
    ///
    /// As [`deactivate`](Self::deactivate).
    #[expect(
        clippy::result_large_err,
        reason = "the failure gives both halves back"
    )]
    pub fn close<F: Float>(mut self, processor: Processor<F>) -> Close<F> {
        let connection = Arc::clone(&self.connection);
        if processor.instance() != self.id {
            let error = Error::new(
                ErrorKind::InvalidInput,
                "close: the processor belongs to another plugin",
            );
            return connection.refused((self, processor), error);
        }
        drop(processor);
        let id = self.id;
        self.end();
        let reply =
            connection.ask_as(
                id,
                Ask::Close,
                Vec::new(),
                reply::taken_failed,
                |answer| match answer.map_err(lost)? {
                    Answer::Closed(closed) => Ok(closed),
                    _ => Err(lost(another("close"))),
                },
            );
        connection.remove(id);
        reply
    }

    /// The activation is over: the processor answers `Gone`, and the drop has nothing left to do.
    fn end(&mut self) {
        self.ended.store(true, Ordering::Release);
        self.open = false;
    }
}

fn tell(connection: &Arc<Connection>, plugin: InstanceId, id: ParamId, value: Normalized) {
    // Nothing waits for the answer: a refusal is a notice.
    drop(connection.ask(plugin, Ask::Tell { id, value }, |answer| answer.map(drop)));
}

impl Drop for Controller {
    fn drop(&mut self) {
        if self.open {
            self.end();
            drop(
                self.connection
                    .ask(self.id, Ask::Abandon, |answer| answer.map(drop)),
            );
            self.connection.remove(self.id);
        }
    }
}

impl fmt::Debug for Controller {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Controller")
            .field("id", &self.id)
            .field("format", &self.format)
            .finish_non_exhaustive()
    }
}
