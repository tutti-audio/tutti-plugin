//! ARA on the plugins of a server: the objects the app has in place of `tutti-ara`'s, and what they send.

mod audio;
mod bound;
mod content;
mod document;
mod edit;
mod factory;
mod head_tail;
mod mailbox;

use std::borrow::Cow;
use std::sync::Arc;

use tutti_ara::{Error, ErrorKind};
use tutti_ipc_channel::OwnedHandle;
use tutti_plugin_types::InstanceId;

pub use bound::{Bound, EditorRenderer, EditorView, PlaybackRenderer};
pub use content::{ContentEvent, ContentTarget};
pub use document::{CloseError, Content, DocumentController, Events, Notices};
pub use edit::{Edit, EditOutcome};
pub use factory::{AraFactory, Initialized};
pub use head_tail::HeadTailTimes;

use crate::Reply;
use crate::connection::Connection;
use tutti_plugin_wire as wire;
use tutti_plugin_wire::{Answer, Ask, ara};

/// The rule of the header's that a time range breaks, in `tutti-ara`'s words.
const RANGE: &str = "a range's start is finite and its duration is finite and not negative";

/// The same, for the times of a playback region.
const REGION: &str = "a region's times are finite and its durations are not negative";

/// The rule for any other number.
const NUMBER: &str = "a number is not finite";

/// The error `tutti-ara` would give for what the channel or the server says of a request.
fn from_server(error: tutti_plugin_types::Error) -> Error {
    use tutti_plugin_types::ErrorKind as Said;
    let kind = match error.kind() {
        Said::Gone => ErrorKind::Gone,
        Said::Busy => ErrorKind::Busy,
        Said::InvalidInput => ErrorKind::InvalidInput,
        Said::Unsupported => ErrorKind::Unsupported,
        Said::Malformed => ErrorKind::Malformed,
        Said::NotFound => ErrorKind::NotFound,
        Said::Incompatible => ErrorKind::Incompatible,
        Said::Panicked => ErrorKind::Panicked,
        Said::Io => ErrorKind::Io,
        _ => ErrorKind::Refused,
    };
    Error::new(kind, error.to_string())
}

fn taken() -> Error {
    Error::new(ErrorKind::Gone, "reply: the answer was taken already")
}

/// The answer of another request than the one made.
fn another(call: &str) -> Error {
    Error::new(
        ErrorKind::Malformed,
        format!("{call}: another call's answer"),
    )
}

/// The bytes of `ask`, read back once: a number the server could not read is refused here, with `rule`, as
/// `tutti-ara` refuses it in process. An archive is not read back.
fn encode(call: &str, rule: &str, ask: &ara::Ask<'_>) -> Result<Vec<u8>, Error> {
    let refused = || Error::new(ErrorKind::InvalidInput, format!("{call}: {rule}"));
    let bytes = wire::encode(call, ask).map_err(|error| match error.kind() {
        tutti_plugin_types::ErrorKind::InvalidInput => from_server(error),
        // A value with no encoding.
        _ => refused(),
    })?;
    let archive = matches!(
        ask,
        ara::Ask::Edit {
            call: ara::Call::Restore { .. },
            ..
        }
    );
    if !archive && wire::decode::<ara::Ask<'_>>(&bytes).is_err() {
        return Err(refused());
    }
    Ok(bytes)
}

/// Sends `ask` about `target`; `take` makes the reply's value of what the server answers.
fn request_with<T: Send + 'static>(
    connection: &Arc<Connection>,
    target: InstanceId,
    call: &'static str,
    rule: &str,
    ask: &ara::Ask<'_>,
    take: impl FnOnce(Result<ara::Answer, Error>) -> Result<T, Error> + Send + 'static,
) -> Reply<T, Error> {
    request_carrying(connection, target, call, rule, ask, Vec::new(), take)
}

/// [`request_with`], with OS handles that travel with the request.
fn request_carrying<T: Send + 'static>(
    connection: &Arc<Connection>,
    target: InstanceId,
    call: &'static str,
    rule: &str,
    ask: &ara::Ask<'_>,
    handles: Vec<OwnedHandle>,
    take: impl FnOnce(Result<ara::Answer, Error>) -> Result<T, Error> + Send + 'static,
) -> Reply<T, Error> {
    let bytes = match encode(call, rule, ask) {
        Ok(bytes) => bytes,
        Err(error) => return Reply::failed(error, Arc::clone(connection), taken),
    };
    let ask = Ask::Ara(Cow::Borrowed(&bytes));
    connection.ask_as(target, ask, handles, taken, move |answer| {
        take(match answer {
            Ok(Answer::Ara(body)) => wire::decode::<Result<ara::Answer, Error>>(&body)
                .map_err(from_server)
                .and_then(|answer| answer),
            Ok(_) => Err(another(call)),
            Err(error) => Err(from_server(error)),
        })
    })
}

/// [`request_with`], for an answer that needs no more than to be looked at.
fn request<T: Send + 'static>(
    connection: &Arc<Connection>,
    target: InstanceId,
    call: &'static str,
    ask: &ara::Ask<'_>,
    expected: fn(ara::Answer) -> Option<T>,
) -> Reply<T, Error> {
    request_with(connection, target, call, NUMBER, ask, move |answer| {
        expected(answer?).ok_or_else(|| another(call))
    })
}

fn done(answer: ara::Answer) -> Option<()> {
    matches!(answer, ara::Answer::Done).then_some(())
}

fn flag(answer: ara::Answer) -> Option<bool> {
    match answer {
        ara::Answer::Flag(flag) => Some(flag),
        _ => None,
    }
}

/// Sends `ask` about `target`, which has no answer.
fn tell(
    connection: &Connection,
    target: InstanceId,
    call: &str,
    rule: &str,
    ask: &ara::Ask<'_>,
) -> Result<(), Error> {
    let bytes = encode(call, rule, ask)?;
    connection
        .tell(target, Ask::Ara(Cow::Borrowed(&bytes)))
        .map_err(from_server)
}
