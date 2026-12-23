use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};

use tutti_ara::{
    AssertCounts, AssertMode, Assertion, DocumentProperties, Error, ErrorKind, FactoryInfo,
    Generation, HostServices,
};
use tutti_plugin_types::InstanceId;

use super::mailbox::Mailbox;
use super::{DocumentController, NUMBER, another, request_with, taken, tell};
use crate::connection::Connection;
use crate::host::Wake;
use crate::server::next_id;
use crate::wire::ara::{Answer, Ask, Asserts};
use crate::{Plugin, Reply};

/// The asserts of one initialization, as last heard.
pub(super) type AssertCell = Arc<Mutex<Asserts>>;

pub(super) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Plugin {
    /// The plugin's own ARA factory, as `tutti_plugin_host::Plugin::ara_factory`: its facts, by value. `None` for a
    /// plugin without ARA.
    pub fn ara_factory(&self) -> Reply<Option<AraFactory>, Error> {
        const CALL: &str = "read the ARA factory";
        let connection = self.connection();
        let id = next_id();
        let wake = connection.wake_of(self.id());
        let link = Arc::downgrade(connection);
        let ask = Ask::Factory { factory: id };
        request_with(connection, self.id(), CALL, NUMBER, &ask, move |answer| {
            let info = match answer? {
                Answer::Factory(info) => info,
                _ => return Err(another(CALL)),
            };
            let Some(info) = info else {
                return Ok(None);
            };
            let connection = link.upgrade().ok_or_else(|| dropped(CALL))?;
            Ok(Some(AraFactory {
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

/// The ARA factory of a plugin of a server's: `tutti_ara::Factory` over there. It may outlive the plugin it was read
/// from.
pub struct AraFactory {
    connection: Arc<Connection>,
    id: InstanceId,
    info: Arc<FactoryInfo>,
    /// The wake of the host of the plugin it was read from, which its documents' news raise.
    wake: Option<Wake>,
}

impl AraFactory {
    /// What the factory says of itself.
    #[must_use]
    pub fn info(&self) -> &FactoryInfo {
        &self.info
    }

    /// `initializeARAWithConfiguration`, as `tutti_ara::Factory::initialize`, with its rules and errors. The
    /// initializations of one factory in one server share it.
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
            &ask,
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
                })
            },
        )
    }
}

impl Drop for AraFactory {
    fn drop(&mut self) {
        // A server that has ended has nothing to release.
        let _ = tell(&self.connection, self.id, "release", NUMBER, &Ask::Release);
    }
}

impl fmt::Debug for AraFactory {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AraFactory")
            .field("info", &self.info)
            .finish_non_exhaustive()
    }
}

/// An initialized factory: `tutti_ara::Initialized` over there. Cloning shares the initialization, which ends when the
/// last clone and the last document are gone.
#[derive(Clone)]
pub struct Initialized {
    /// Before `connection`, so that the release is queued while the server still runs.
    inner: Arc<Inner>,
    connection: Arc<Connection>,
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
            let _ = tell(&connection, self.id, "release", NUMBER, &Ask::Release);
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
        Initialized { inner, connection }
    }

    /// The generation `initialize` picked.
    #[must_use]
    pub fn generation(&self) -> Generation {
        self.inner.generation
    }

    /// What the factory says of itself.
    #[must_use]
    pub fn factory(&self) -> &FactoryInfo {
        &self.inner.info
    }

    /// How many asserts the plugins of this generation raised, as last heard: the server says it with the answer of
    /// the request that raised one.
    #[must_use]
    pub fn assertions(&self) -> AssertCounts {
        lock(&self.inner.asserts).counts
    }

    /// Whether any plugin of this generation raised an assert, as last heard.
    #[must_use]
    pub fn failed_assertion(&self) -> bool {
        lock(&self.inner.asserts).failed
    }

    /// The first assert raised, as last heard.
    #[must_use]
    pub fn first_assertion(&self) -> Option<Assertion> {
        lock(&self.inner.asserts).first.clone()
    }

    /// `createDocumentControllerWithDocument`, as `tutti_ara::Initialized::create_controller`.
    ///
    /// The services stay in the app: the server is told what they offer, and the plugin's questions are answered from
    /// what the app's [`ContentAccess`](tutti_ara::ContentAccess) said (see [`DocumentController::edit`]). News of the
    /// document runs the wake of the [`Host`](crate::Host) of the plugin the factory was read from; the wake of
    /// `HostServicesBuilder::with_playback_wake` is not run. A call that fails drops them: clone them to try again.
    pub fn create_controller(
        &self,
        services: HostServices,
        properties: &DocumentProperties<'_>,
    ) -> Reply<DocumentController, Error> {
        const CALL: &str = "create the document controller";
        let id = next_id();
        let facts = services.facts();
        let mailbox = Arc::new(Mutex::new(Mailbox::new(
            facts.playback_requests(),
            Arc::clone(&self.inner.asserts),
        )));
        let connection = &self.connection;
        let news = Arc::clone(&mailbox);
        // Before the request, so that what the server says has a place.
        connection.add_sink(
            id,
            self.inner.wake.clone(),
            Arc::new(move |body: &[u8]| lock(&news).arrived(body)),
        );
        let link = Arc::downgrade(connection);
        let inner = Arc::clone(&self.inner);
        let ask = Ask::Create {
            document: id,
            services: facts,
            properties: properties.clone(),
        };
        request_with(
            connection,
            self.inner.id,
            CALL,
            NUMBER,
            &ask,
            move |answer| {
                let connection = link.upgrade().ok_or_else(|| dropped(CALL))?;
                match answer {
                    Ok(Answer::Done) => Ok(DocumentController::new(
                        Arc::clone(&connection),
                        id,
                        Initialized::of(inner, connection),
                        services,
                        mailbox,
                    )),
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

    /// Ends this clone, as `tutti_ara::Initialized::close`: when it is the last and no document lives,
    /// `uninitializeARA` runs now, and the value in `Ok` is a panic in it.
    ///
    /// `Err` gives the initialization back while another clone or a document has it.
    pub fn close(self) -> Reply<Result<Option<Error>, Initialized>, Error> {
        const CALL: &str = "close ARA";
        let connection = Arc::clone(&self.connection);
        if Arc::strong_count(&self.inner) > 1 {
            return Reply::answered(Ok(Err(self)), connection, taken);
        }
        let id = self.inner.id;
        let link = Arc::downgrade(&connection);
        let inner = self.inner;
        request_with(
            &connection,
            id,
            CALL,
            NUMBER,
            &Ask::CloseInitialized,
            move |answer| {
                match answer? {
                    Answer::InitializedClosed(panicked) => Ok(Ok(panicked)),
                    // The server has it still, for a document that is not yet released.
                    Answer::Done => {
                        let connection = link.upgrade().ok_or_else(|| dropped(CALL))?;
                        Ok(Err(Initialized::of(inner, connection)))
                    }
                    _ => Err(another(CALL)),
                }
            },
        )
    }
}

impl fmt::Debug for Initialized {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Initialized")
            .field("generation", &self.inner.generation)
            .finish_non_exhaustive()
    }
}
