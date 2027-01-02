//! ARA lets a plugin work on your whole song instead of only the audio that is playing. A pitch
//! editor, for example, can show and change every note of a recording. With the `ara` feature, you
//! can use such plugins in a [`Server`](crate::Server).
//!
//! You describe the song in a **document**: the recordings (audio sources), the tempo and chords
//! (musical contexts), the tracks (region sequences), and where each part plays (playback regions).
//! You then connect plugins to the document.
//!
//! The names are the same as in the `tutti-ara` crate, which is for plugins in your own process.
//! ARA calls fail with a [`tutti_ara::Error`]. If the server was built without its `ara` feature,
//! they fail with [`ErrorKind::Unsupported`].
//!
//! # Overview
//!
//! 1. [`Plugin::ara_factory`](crate::Plugin::ara_factory) tells you whether a plugin supports ARA.
//! 2. [`Factory::initialize`] starts ARA, and [`Initialized::create_controller`] creates a
//!    [`DocumentController`].
//! 3. [`DocumentController::edit`] changes the document. Make your changes, then call
//!    [`Edit::finish`], which tells you which of them failed.
//! 4. [`Plugin::bind_ara`](crate::Plugin::bind_ara) connects a plugin of the same server to the
//!    document. Do this **right after loading it**.
//! 5. [`Plugin::ara_playback_renderer`](crate::Plugin::ara_playback_renderer) says which regions
//!    the plugin plays. Do this before you activate it.
//! 6. Call [`DocumentController::notify_model_updates`] regularly, and read what the plugin found
//!    with [`DocumentController::events`] and [`DocumentController::take_notices`].
//!
//! # Examples
//!
//! ```no_run
//! use std::time::Duration;
//! use tutti_plugin_client::tutti_ara::{
//!     AssertMode, AudioAccess, AudioModificationId, AudioModificationProperties, AudioReader,
//!     AudioSourceId, AudioSourceProperties, DocumentProperties, Generation,
//!     HostServices, MusicalContextId, MusicalContextProperties, PersistentId, PlaybackRegionId,
//!     PlaybackRegionProperties, ReadError, ReaderFormat, RegionSequenceId,
//!     RegionSequenceProperties, Roles, TimeRange,
//! };
//! use tutti_plugin_client::tutti_buffers::ChannelCount;
//! use tutti_plugin_client::tutti_units::{SampleRate, Samples, Seconds};
//! use tutti_plugin_client::{Server, Timeouts};
//! use tutti_plugin_client::Host;
//!
//! /// Gives the plugin the audio of your app.
//! struct Audio;
//!
//! impl AudioAccess for Audio {
//!     fn open(&self, _: AudioSourceId, _: ReaderFormat) -> Result<Box<dyn AudioReader>, ReadError> {
//!         Err(ReadError::new("no samples"))
//!     }
//! }
//!
//! # fn run(program: &std::path::Path) -> Result<(), Box<dyn std::error::Error>> {
//! let limit = Duration::from_secs(10);
//! let server = Server::spawn(program, Timeouts::new().with_spawn(limit)).wait()?;
//! let (mut plugin, _reports) = server
//!     .load("/usr/lib/clap/example.clap", &Host::new("my host", "1.0"))
//!     .wait_timeout(limit)?;
//!
//! let Some(factory) = plugin.ara_factory().wait_timeout(limit)? else {
//!     return Ok(());
//! };
//! let initialized = factory
//!     .initialize(Generation::V2_3Final, AssertMode::Count)
//!     .wait_timeout(limit)?;
//! let services = HostServices::builder(Audio).with_model_updates().build();
//! let mut document = initialized
//!     .create_controller(services, &DocumentProperties::new().with_name("song"))
//!     .wait_timeout(limit)?;
//!
//! let (context, sequence) = (MusicalContextId::new(1), RegionSequenceId::new(1));
//! let (source, modification) = (AudioSourceId::new(1), AudioModificationId::new(1));
//! let region = PlaybackRegionId::new(1);
//! let second = TimeRange::new(Seconds::new(0.0), Seconds::new(1.0));
//! let mut edit = document.edit();
//! edit.create_musical_context(context, &MusicalContextProperties::new());
//! edit.create_region_sequence(sequence, &RegionSequenceProperties::new(context));
//! edit.create_audio_source(
//!     source,
//!     &AudioSourceProperties::new(
//!         PersistentId::new("source").unwrap(),
//!         Samples::new(48_000),
//!         SampleRate::HZ_48000,
//!         ChannelCount::STEREO,
//!     ),
//! );
//! edit.create_audio_modification(
//!     modification,
//!     source,
//!     &AudioModificationProperties::new(PersistentId::new("modification").unwrap()),
//! );
//! edit.create_playback_region(
//!     region,
//!     modification,
//!     &PlaybackRegionProperties::new(
//!         sequence,
//!         TimeRange::new(Seconds::new(0.0), Seconds::new(1.0)),
//!         second,
//!     ),
//! );
//! let edited = edit.finish().wait_timeout(limit)?;
//! assert!(edited.is_ok(), "{:?}", edited.errors);
//! document.enable_samples_access(source).wait_timeout(limit)?;
//!
//! let renderer = Roles::PLAYBACK_RENDERER;
//! let mut bound = plugin
//!     .bind_ara(&document, renderer, renderer)
//!     .wait_timeout(limit)?;
//! plugin
//!     .ara_playback_renderer(&mut bound)?
//!     .add_region(region)
//!     .wait_timeout(limit)?;
//! // From here on, activate the plugin and use it like any other.
//!
//! document.notify_model_updates();
//! for event in document.events() {
//!     println!("{event:?}");
//! }
//! let (info, archive) = document.store(None).wait_timeout(limit)?;
//!
//! // Close the plugin first, then remove the objects, and close the document and ARA.
//! plugin.close().wait_timeout(limit)?;
//! drop(bound);
//! document.disable_samples_access(source).wait_timeout(limit)?;
//! let mut edit = document.edit();
//! edit.destroy_playback_region(region);
//! edit.destroy_audio_modification(modification);
//! edit.destroy_audio_source(source);
//! edit.destroy_region_sequence(sequence);
//! edit.destroy_musical_context(context);
//! edit.finish().wait_timeout(limit)?;
//! document.close().wait_timeout(limit)?;
//! let panic = initialized.close().wait_timeout(limit)?;
//! assert!(panic.is_none(), "{panic:?}");
//! # let _ = (info, archive);
//! # Ok(())
//! # }
//! ```
//!
//! # Order of calls
//!
//! The server handles your calls in the order you make them, so you do not have to wait for one
//! reply before the next call. For example, [`DocumentController::store`] includes every edit you
//! finished before it.
//!
//! You can drop things in any order. The server keeps a document while a plugin is connected to it,
//! and the initialization while there is a document. If something is still in use,
//! [`DocumentController::close`] and [`Initialized::close`] say so.
//!
//! # Your app's audio
//!
//! The plugin reads your audio through your [`AudioAccess`](tutti_ara::AudioAccess), which is
//! called in your app.
//!
//! **`AudioAccess` and `AudioReader` must never wait for a [`Reply`] of this server, or for a
//! thread that does.** The server may be waiting for the audio before it can reply, so both would
//! wait for ever.
//!
//! - The calls come on threads that belong to the document. There is one, unless you ask for more
//!   with [`Initialized::with_audio_threads`]. Each thread does one read at a time.
//! - There is no time limit for a read. If your app never answers one, that thread of the plugin
//!   is stuck, and later perhaps the whole server, until it is killed past one of its
//!   [`Timeouts`](crate::Timeouts), or you kill it or drop everything that belongs to it.
//! - A read of more than 1 MiB is split into several calls.
//! - If a read fails, the plugin gets silence and you get a
//!   [`ReadFailure`](tutti_ara::ReadFailure). Only the text of your error is kept. A panic is
//!   caught and counted.
//! - Your reader is dropped when the plugin no longer needs it, when the document is closed, and
//!   when the server ends.
//!
//! Before you change or free audio, call [`DocumentController::disable_samples_access`] or remove
//! the audio source, and wait for the reply. The plugin has then finished reading, and the readers
//! it gave up are dropped. The exception is a plugin that breaks ARA's rules by giving up a reader
//! that one of its own threads still reads from.
//!
//! # When news arrives
//!
//! What the plugin says reaches your app a little later than in your own process.
//! [`DocumentController::events`] and [`DocumentController::take_notices`] return what has arrived
//! and never wait.
//!
//! - The notify function of the [`Host`](crate::Host) runs when something has arrived. It is the
//!   host you loaded the plugin with that you got the factory from.
//! - Failed reads and panics in your reader arrive with the reply to your next request. This is one
//!   reason to call [`DocumentController::notify_model_updates`] regularly.
//! - When the plugin asks your app to change its playback, such as to start it, the notify function
//!   of `HostServicesBuilder::with_playback_notify` runs, on the thread that reads the server's
//!   messages.
//!
//! # Details
//!
//! - **Your content is copied.** When you create or change a musical context or an audio source, or
//!   say that its content changed, all of its content is read and sent along. The plugin sees that
//!   copy, so it does not notice a later change until you announce it.
//! - **Head and tail times are copied too.** [`DocumentController::head_tail_times`] returns `None`
//!   for a new region until the edit that made it has been answered. The times are updated after
//!   each edit and when the plugin reports a change, for which you need
//!   `HostServicesBuilder::with_model_updates`.
//! - **Data has a size limit** of 1 GiB. A larger archive is not sent, and storing one fails.

mod audio;
mod content;
mod document;
mod edit;
mod extension_instance;
mod factory;
mod head_tail;
mod mailbox;

use std::sync::Arc;

use tutti_ara::{Error, ErrorKind};
use tutti_ipc_channel::OwnedHandle;
use tutti_plugin_types::InstanceId;
use tutti_plugin_types::hosting;

pub use content::{ContentEvent, ContentTarget};
pub use document::{CloseError, Content, DocumentController, Events, Notices};
pub use edit::{Edit, EditOutcome};
pub use extension_instance::{EditorRenderer, EditorView, ExtensionInstance, PlaybackRenderer};
pub use factory::{Factory, Initialized};
pub use head_tail::HeadTailTimes;

use crate::Reply;
use crate::connection::Connection;
use crate::reply;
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

/// The error of a reply that no answer will come to.
fn gone() -> Error {
    from_server(tutti_plugin_types::hosting::NoAnswer::no_answer())
}

/// The error of a wait refused on a thread that answers a plugin server in the app.
fn would_block() -> Error {
    from_server(tutti_plugin_types::hosting::NoAnswer::would_block())
}

/// A reply that has failed already.
fn failed<T: Send + 'static>(error: Error, connection: &Arc<Connection>) -> Reply<T, Error> {
    let (reply_sender, reply) = hosting::channel_or(gone);
    reply_sender.send(Err(error));
    hosting::with_owner(reply, Arc::clone(connection) as _)
}

/// The answer of another request than the one made.
fn another(call: &str) -> Error {
    from_server(reply::another(call))
}

/// Refuses here what the server could not take: a message too long, and a number it could not read,
/// with `rule`, as `tutti-ara` refuses it in process. An archive, which holds no number, is not
/// written out.
fn check(call: &str, rule: &str, ask: &ara::Ask<'_>) -> Result<(), Error> {
    if let ara::Ask::Edit {
        call: ara::Call::Restore { .. },
        ..
    } = ask
    {
        return wire::check_len(call, ask).map_err(from_server);
    }
    let refused = || Error::new(ErrorKind::InvalidInput, format!("{call}: {rule}"));
    let bytes = wire::encode(call, ask).map_err(|error| match error.kind() {
        tutti_plugin_types::ErrorKind::InvalidInput => from_server(error),
        // A value with no encoding.
        _ => refused(),
    })?;
    wire::decode::<ara::Ask<'_>>(&bytes)
        .map(drop)
        .map_err(|_| refused())
}

/// Sends `ask` about `target`; `take` makes the reply's value of what the server answers.
fn request_with<T: Send + 'static>(
    connection: &Arc<Connection>,
    target: InstanceId,
    call: &'static str,
    rule: &str,
    ask: ara::Ask<'_>,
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
    ask: ara::Ask<'_>,
    handles: Vec<OwnedHandle>,
    take: impl FnOnce(Result<ara::Answer, Error>) -> Result<T, Error> + Send + 'static,
) -> Reply<T, Error> {
    if let Err(error) = check(call, rule, &ask) {
        return failed(error, connection);
    }
    let ask = Ask::Ara(ask);
    connection.ask_with_no_answer_error(target, ask, handles, (gone, would_block), move |answer| {
        take(match answer {
            Ok(Answer::Ara(answer)) => answer,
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
    ask: ara::Ask<'_>,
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
    ask: ara::Ask<'_>,
) -> Result<(), Error> {
    check(call, rule, &ask)?;
    connection.tell(target, Ask::Ara(ask)).map_err(from_server)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use tutti_plugin_wire as wire;

    use crate::watchdog::{CallKind, Timeouts};

    /// A call of ARA may rightly take long, as a store of a large document does.
    #[test]
    fn a_call_of_ara_has_the_long_limit() {
        let ask = wire::Ask::Ara(wire::ara::Ask::CloseInitialized);
        let limit = Timeouts::new().limit_for(CallKind::from(&ask));
        assert_eq!(limit, Some(Duration::from_secs(300)));
    }
}
