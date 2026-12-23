use std::fmt;
use std::num::NonZeroUsize;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};

use tutti_ara::{
    AssertCounts, AssertMode, Assertion, DocumentProperties, Error, ErrorKind, FactoryInfo,
    Generation, HostServices,
};
use tutti_ipc_channel::MAX_HANDLES;
use tutti_plugin_types::{Failed, InstanceId};

use super::mailbox::{Mailbox, hear};
use super::{DocumentController, NUMBER, another, audio, request_carrying, request_with, tell};
use crate::connection::Connection;
use crate::reply::lost;
use crate::server::next_id;
use crate::{Plugin, Reply};
use tutti_plugin_types::Wake;
use tutti_plugin_wire as wire;
use tutti_plugin_wire::ara::{Answer, Ask, Asserts};

/// The asserts of one initialization, as last heard.
pub(super) type AssertCell = Arc<Mutex<Asserts>>;

pub(super) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Plugin {
    /// Asks whether the plugin supports ARA. The answer is its [`Factory`], or `None` if it does not. Ask while the
    /// plugin is not active.
    pub fn ara_factory(&self) -> Reply<Option<Factory>, Error> {
        const CALL: &str = "read the ARA factory";
        let connection = self.connection();
        let id = next_id();
        let wake = connection.wake_of(self.id());
        let link = Arc::downgrade(connection);
        let ask = Ask::Factory { factory: id };
        request_with(connection, self.id(), CALL, NUMBER, ask, move |answer| {
            let info = match answer? {
                Answer::Factory(info) => info,
                _ => return Err(another(CALL)),
            };
            let Some(info) = info else {
                return Ok(None);
            };
            let connection = link.upgrade().ok_or_else(|| dropped(CALL))?;
            Ok(Some(Factory {
                connection,
                id,
                info: Arc::new(info),
                wake,
            }))
        })
    }
}

/// The server was dropped with the reply, and nobody takes what it says.
pub(super) fn dropped(call: &str) -> Error {
    Error::new(ErrorKind::Gone, format!("{call}: the server was dropped"))
}

/// The starting point for using ARA with a plugin.
///
/// [Initialize](Self::initialize) it to create documents. It works like `tutti_ara::Factory`, and stays valid when the
/// plugin it came from is closed.
pub struct Factory {
    connection: Arc<Connection>,
    id: InstanceId,
    info: Arc<FactoryInfo>,
    /// The wake of the host of the plugin it was read from, which its documents' news raise.
    wake: Option<Wake>,
}

impl Factory {
    /// Returns what the plugin says about its ARA support, such as the versions it can use.
    #[must_use]
    pub fn info(&self) -> &FactoryInfo {
        &self.info
    }

    /// Initializes ARA for this plugin (`initializeARAWithConfiguration`).
    ///
    /// The rules and errors are those of `tutti_ara::Factory::initialize`. If you initialize the same factory in one
    /// server again with the same ARA version, both share one initialization.
    pub fn initialize(
        &self,
        max: Generation,
        assert_mode: AssertMode,
    ) -> Reply<Initialized, Error> {
        const CALL: &str = "initialize ARA";
        let id = next_id();
        let link = Arc::downgrade(&self.connection);
        let (info, wake) = (Arc::clone(&self.info), self.wake.clone());
        let ask = Ask::Initialize {
            initialized: id,
            generation: max,
            assert_mode,
        };
        request_with(
            &self.connection,
            self.id,
            CALL,
            NUMBER,
            ask,
            move |answer| {
                let Answer::Initialized {
                    generation,
                    asserts,
                } = answer?
                else {
                    return Err(another(CALL));
                };
                let connection = link.upgrade().ok_or_else(|| dropped(CALL))?;
                Ok(Initialized {
                    inner: Arc::new(Inner {
                        connection: Arc::downgrade(&connection),
                        id,
                        generation,
                        info,
                        wake,
                        asserts: Arc::new(Mutex::new(asserts)),
                    }),
                    connection,
                    audio_threads: NonZeroUsize::MIN,
                })
            },
        )
    }
}

impl Drop for Factory {
    fn drop(&mut self) {
        // A server that has ended has nothing to release.
        let _ = tell(&self.connection, self.id, "release", NUMBER, Ask::Release);
    }
}

impl fmt::Debug for Factory {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Factory")
            .field("info", &self.info)
            .finish_non_exhaustive()
    }
}

/// An initialized [`Factory`], used to create documents.
///
/// It works like `tutti_ara::Initialized`. Clones share the initialization, which ends when the last clone and the last
/// document are gone.
#[derive(Clone)]
pub struct Initialized {
    /// Before `connection`, so that the release is queued while the server still runs.
    inner: Arc<Inner>,
    connection: Arc<Connection>,
    /// How many threads the next document reads the app's audio with.
    audio_threads: NonZeroUsize,
}

/// What a document's head and tail times live by: they answer `None` once the document controller and every plugin
/// bound to it are dropped here.
pub(super) struct Lifetime(Arc<AtomicBool>);

impl Drop for Lifetime {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

/// What a request waiting for its answer may keep: it does not keep the server running, as the connection keeps what
/// waits, and would then keep itself.
pub(super) struct Inner {
    connection: Weak<Connection>,
    id: InstanceId,
    generation: Generation,
    info: Arc<FactoryInfo>,
    wake: Option<Wake>,
    asserts: AssertCell,
}

impl Drop for Inner {
    fn drop(&mut self) {
        // A server that has ended, or has no handle left and so is ending, has nothing to release.
        if let Some(connection) = self.connection.upgrade() {
            let _ = tell(&connection, self.id, "release", NUMBER, Ask::Release);
        }
    }
}

impl Initialized {
    /// What a pending request keeps of it.
    pub(super) fn inner(&self) -> &Arc<Inner> {
        &self.inner
    }

    /// The handle again, of what a request kept.
    pub(super) fn of(inner: Arc<Inner>, connection: Arc<Connection>) -> Initialized {
        Initialized {
            inner,
            connection,
            audio_threads: NonZeroUsize::MIN,
        }
    }

    /// The largest number of threads for [`with_audio_threads`](Self::with_audio_threads).
    pub const MAX_AUDIO_THREADS: usize = MAX_HANDLES / 3;

    /// Sets how many threads read your app's audio for each document made from this handle. The default is 1.
    ///
    /// Each thread reads for the plugin one piece at a time. Use more if your audio is slow to read, for example from a
    /// network drive. More than [`MAX_AUDIO_THREADS`](Self::MAX_AUDIO_THREADS) makes
    /// [`create_controller`](Self::create_controller) fail.
    #[must_use]
    pub fn with_audio_threads(mut self, threads: NonZeroUsize) -> Initialized {
        self.audio_threads = threads;
        self
    }

    /// Returns the ARA version in use.
    #[must_use]
    pub fn generation(&self) -> Generation {
        self.inner.generation
    }

    /// Returns what the plugin says about its ARA support.
    #[must_use]
    pub fn factory(&self) -> &FactoryInfo {
        &self.inner.info
    }

    /// Returns how often plugins of this version reported a mistake in how ARA is used, as the server last said.
    #[must_use]
    pub fn assertions(&self) -> AssertCounts {
        lock(&self.inner.asserts).counts
    }

    /// Returns whether a plugin of this version reported a mistake, as the server last said.
    #[must_use]
    pub fn failed_assertion(&self) -> bool {
        lock(&self.inner.asserts).failed
    }

    /// Returns the first mistake a plugin reported, as the server last said.
    #[must_use]
    pub fn first_assertion(&self) -> Option<Assertion> {
        lock(&self.inner.asserts).first.clone()
    }

    /// Creates an ARA document (`createDocumentControllerWithDocument`).
    ///
    /// `services` is what your app offers to the plugin, such as its audio. It stays in your app. If the call fails,
    /// the services are dropped, so clone them if you want to try again.
    ///
    /// When there is news about the document, the wake of the [`Host`](crate::Host) runs with which you
    /// loaded the plugin that you got the factory from. The wake of `HostServicesBuilder::with_playback_wake` runs when
    /// the plugin asks your app to change its playback, for example to start it or to move the position. It runs on the
    /// thread that reads the server's messages, so it must not wait for a [`Reply`].
    ///
    /// # Your app's audio
    ///
    /// The plugin reads your audio through your [`AudioAccess`](tutti_ara::AudioAccess), which is called in your app on
    /// [threads of its own](Self::with_audio_threads). There is no time limit for a read.
    ///
    /// **These calls must never wait for a [`Reply`] of this server, or for a thread that does.** The server may be
    /// waiting for the audio before it can reply, so both would wait for ever.
    pub fn create_controller(
        &self,
        services: HostServices,
        properties: &DocumentProperties<'_>,
    ) -> Reply<DocumentController, Error> {
        const CALL: &str = "create the document controller";
        let connection = &self.connection;
        let threads = self.audio_threads.get();
        if threads > Initialized::MAX_AUDIO_THREADS {
            let error = Error::new(
                ErrorKind::InvalidInput,
                format!(
                    "{CALL}: {threads} audio threads are more than {}",
                    Initialized::MAX_AUDIO_THREADS
                ),
            );
            return Reply::failed(error, Arc::clone(connection));
        }
        let id = next_id();
        let facts = services.facts();
        let gone = Arc::new(AtomicBool::new(false));
        connection.flag_gone(Arc::downgrade(&gone));
        let lifetime = Arc::new(Lifetime(Arc::clone(&gone)));
        let mailbox = Arc::new(Mutex::new(Mailbox::new(
            facts.playback_requests(),
            Arc::clone(&self.inner.asserts),
            gone,
        )));
        let (handles, starting) =
            match audio::start(connection, threads, services.audio_access(), &mailbox) {
                Ok(started) => started,
                Err(error) => return Reply::failed(error, Arc::clone(connection)),
            };
        let news = Arc::clone(&mailbox);
        let wake = services.playback_wake().cloned();
        // Before the request, so that what the server says has a place.
        connection.add_sink(
            id,
            self.inner.wake.clone(),
            Arc::new(move |said| hear(&news, wake.as_deref(), said)),
        );
        let link = Arc::downgrade(connection);
        let inner = Arc::clone(&self.inner);
        let ask = Ask::Create {
            document: id,
            services: facts,
            audio: threads as u32,
            properties: properties.clone(),
        };
        request_carrying(
            connection,
            self.inner.id,
            CALL,
            NUMBER,
            ask,
            handles,
            move |answer| {
                let connection = link.upgrade().ok_or_else(|| dropped(CALL))?;
                match answer {
                    Ok(Answer::Done) => {
                        starting.started();
                        Ok(DocumentController::new(
                            Arc::clone(&connection),
                            id,
                            Initialized::of(inner, connection),
                            services,
                            mailbox,
                            lifetime,
                        ))
                    }
                    Ok(_) => {
                        connection.remove(id);
                        Err(another(CALL))
                    }
                    Err(error) => {
                        connection.remove(id);
                        Err(error)
                    }
                }
            },
        )
    }

    /// Ends the initialization, if this is the last clone and no document is left.
    ///
    /// The answer is then `None`, or the error of a plugin that panicked while it ended.
    ///
    /// # Errors
    ///
    /// - [`ErrorKind::Busy`](tutti_plugin_types::ErrorKind::Busy): another clone or a document still needs the
    ///   initialization. The error holds this handle.
    /// - Any other kind: the server did not answer as it should, or has ended. The error holds nothing.
    pub fn close(self) -> Reply<Option<Error>, Failed<Option<Initialized>>> {
        const CALL: &str = "close ARA";
        let connection = Arc::clone(&self.connection);
        let threads = self.audio_threads;
        if Arc::strong_count(&self.inner) > 1 {
            return connection.refused(self, still_in_use(CALL));
        }
        let id = self.inner.id;
        let link = Arc::downgrade(&connection);
        let inner = self.inner;
        let ask = wire::Ask::Ara(Ask::CloseInitialized);
        connection.ask_as(id, ask, Vec::new(), move |answer| {
            let answer = match answer.map_err(lost)? {
                wire::Answer::Ara(answer) => answer.map_err(|error| lost(failure(error)))?,
                _ => return Err(lost(failure(another(CALL)))),
            };
            match answer {
                Answer::InitializedClosed(panicked) => Ok(panicked),
                // The server has it still, for a document that is not yet released.
                Answer::Done => {
                    let connection = link.upgrade().ok_or_else(|| lost(failure(dropped(CALL))))?;
                    let again = Initialized::of(inner, connection).with_audio_threads(threads);
                    Err(Failed::new(Some(again), still_in_use(CALL)))
                }
                _ => Err(lost(failure(another(CALL)))),
            }
        })
    }
}

/// `tutti-ara`'s error as the one a failed close holds.
fn failure(error: Error) -> tutti_plugin_types::Error {
    use tutti_plugin_types::ErrorKind as Kind;
    let kind = match error.kind() {
        ErrorKind::Gone => Kind::Gone,
        ErrorKind::Busy => Kind::Busy,
        ErrorKind::InvalidInput => Kind::InvalidInput,
        ErrorKind::Unsupported => Kind::Unsupported,
        ErrorKind::Malformed => Kind::Malformed,
        ErrorKind::NotFound => Kind::NotFound,
        ErrorKind::Incompatible => Kind::Incompatible,
        ErrorKind::Panicked => Kind::Panicked,
        ErrorKind::Io => Kind::Io,
        _ => Kind::Refused,
    };
    tutti_plugin_types::Error::new(kind, error.to_string())
}

/// Why an initialization that something else still holds is not ended.
fn still_in_use(call: &str) -> tutti_plugin_types::Error {
    tutti_plugin_types::Error::new(
        tutti_plugin_types::ErrorKind::Busy,
        format!("{call}: the initialization is still in use"),
    )
}

impl fmt::Debug for Initialized {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Initialized")
            .field("generation", &self.inner.generation)
            .finish_non_exhaustive()
    }
}
