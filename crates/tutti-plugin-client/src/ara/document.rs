use std::fmt;
use std::sync::Arc;

use tutti_ara::{
    AlgorithmIndex, AlgorithmProperties, AnalysisNotice, ArchiveInfo, AudioModificationId,
    AudioSourceId, ChunkInfo, ContentGrade, ContentTypeId, Counts, Error, ErrorKind, Event,
    FactoryInfo, Generation, HostServices, PlaybackRegionId, ReadFailure, StoreFilter, TimeRange,
    TransformationFlags,
};
use tutti_plugin_types::InstanceId;
use tutti_rt_lock::Mutex;
use tutti_units::Normalized;

use super::factory::{Initialized, Inner, Lifetime, dropped};
use super::head_tail::HeadTailTimes;
use super::mailbox::Mailbox;
use super::{
    ContentEvent, ContentTarget, Edit, EditOutcome, NUMBER, RANGE, another, done, flag,
    from_server, request, request_with, tell,
};
use crate::Reply;
use crate::connection::Connection;
use tutti_plugin_types::hosting::NoAnswer;
use tutti_plugin_wire as wire;
use tutti_plugin_wire::ara::{Answer, Ask};

/// An ARA document in a server: the parts of your song that a plugin works on.
///
/// It works like `tutti_ara::DocumentController`. You choose the ids of the objects in it, and
/// change them through [`edit`](Self::edit).
///
/// The server handles your calls in the order you make them, so you do not have to wait for one
/// reply before the next call. For example, [`store`](Self::store) includes every edit you finished
/// before it.
///
/// Dropping it closes the document without waiting. If a plugin is still connected to it, the
/// document stays until that plugin is closed.
pub struct DocumentController {
    pub(super) connection: Arc<Connection>,
    pub(super) id: InstanceId,
    initialized: Initialized,
    /// The app's: its content access is read here, and its audio access is called here.
    pub(super) services: HostServices,
    pub(super) mailbox: Arc<Mutex<Mailbox>>,
    /// The head and tail times answer while this, or a plugin bound to the document, is here.
    pub(super) lifetime: Arc<Lifetime>,
    /// The cycles begun.
    pub(super) cycle: u64,
    /// Whether the server still has to be told to release it.
    open: bool,
}

/// What a plugin found in an audio source, a modification or a region, such as its notes.
#[derive(Debug)]
#[non_exhaustive]
pub struct Content<E> {
    /// How reliable it is.
    pub grade: ContentGrade,
    /// What was found, in the plugin's order. Something that could not be read is an error in its
    /// place.
    pub events: Vec<Result<E, Error>>,
}

/// What changed in a document since you last called [`DocumentController::take_notices`].
#[derive(Debug, Default)]
#[non_exhaustive]
pub struct Notices {
    /// How far the analysis of each audio source is, for those where it changed.
    pub analysis: Vec<AnalysisNotice>,
    /// How far saving is, if it changed.
    pub archiving: Option<Normalized>,
    /// How far restoring is, if it changed.
    pub unarchiving: Option<Normalized>,
    /// Reads of your app's audio that failed, and audio that could not be opened, oldest first.
    pub read_failures: Vec<ReadFailure>,
    /// The errors of edits that you dropped instead of calling [`Edit::finish`].
    pub dropped_edits: Vec<EditOutcome>,
}

impl Notices {
    /// Returns whether nothing changed.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.analysis.is_empty()
            && self.archiving.is_none()
            && self.unarchiving.is_none()
            && self.read_failures.is_empty()
            && self.dropped_edits.is_empty()
    }
}

/// Why [`DocumentController::close`] or [`Initialized::close`] failed. It holds what was not
/// closed, which is still open.
///
/// With `?`, it turns into its [`Error`] and what it holds is dropped.
pub struct CloseError<T = DocumentController> {
    /// `None` when there is nothing left to give back.
    value: Option<T>,
    error: Error,
}

impl<T> CloseError<T> {
    pub(super) fn new(value: Option<T>, error: Error) -> CloseError<T> {
        CloseError { value, error }
    }

    /// Returns what was not closed, or `None` if the server was dropped or ended, or you already
    /// took the answer.
    ///
    /// # Examples
    ///
    /// Keep a document that could not be closed yet, to try again later:
    ///
    /// ```no_run
    /// use std::time::Duration;
    ///
    /// use tutti_plugin_client::WaitTimeoutError;
    /// use tutti_plugin_client::ara::DocumentController;
    ///
    /// fn close(document: DocumentController) -> Option<DocumentController> {
    ///     match document.close().wait_timeout(Duration::from_secs(10)) {
    ///         Err(WaitTimeoutError::Failed(refused)) => refused.into_inner(),
    ///         _ => None,
    ///     }
    /// }
    /// ```
    #[must_use]
    pub fn into_inner(self) -> Option<T> {
        self.value
    }

    /// Returns what was not closed, as [`into_inner`](Self::into_inner) does, and the error.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use tutti_plugin_client::ara::{CloseError, DocumentController};
    ///
    /// fn report(refused: CloseError) -> Option<DocumentController> {
    ///     let (document, error) = refused.into_parts();
    ///     println!("not closed: {error}");
    ///     document
    /// }
    /// ```
    #[must_use]
    pub fn into_parts(self) -> (Option<T>, Error) {
        (self.value, self.error)
    }

    /// Returns what went wrong.
    #[must_use]
    pub fn error(&self) -> &Error {
        &self.error
    }
}

impl<T> From<CloseError<T>> for Error {
    fn from(failed: CloseError<T>) -> Error {
        failed.error
    }
}

impl<T> NoAnswer for CloseError<T> {
    fn no_answer() -> CloseError<T> {
        CloseError::new(None, super::gone())
    }

    fn would_block() -> CloseError<T> {
        CloseError::new(None, super::would_block())
    }
}

impl<T> fmt::Debug for CloseError<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CloseError")
            .field("error", &self.error)
            .finish_non_exhaustive()
    }
}

impl<T> fmt::Display for CloseError<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("not closed")
    }
}

impl<T> std::error::Error for CloseError<T> {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.error)
    }
}

/// What the plugin told your app about a document, oldest first. See
/// [`DocumentController::events`].
pub struct Events<'c> {
    mailbox: &'c Mutex<Mailbox>,
}

impl Iterator for Events<'_> {
    type Item = Event;

    fn next(&mut self) -> Option<Event> {
        self.mailbox.lock().pop()
    }
}

impl fmt::Debug for Events<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Events").finish_non_exhaustive()
    }
}

impl DocumentController {
    pub(super) fn new(
        connection: Arc<Connection>,
        id: InstanceId,
        initialized: Initialized,
        services: HostServices,
        mailbox: Arc<Mutex<Mailbox>>,
        lifetime: Arc<Lifetime>,
    ) -> DocumentController {
        DocumentController {
            connection,
            id,
            initialized,
            services,
            mailbox,
            lifetime,
            cycle: 0,
            open: true,
        }
    }

    /// Returns what the plugin says about its ARA support.
    #[must_use]
    pub fn factory(&self) -> &FactoryInfo {
        self.initialized.factory()
    }

    /// Returns the ARA version in use.
    #[must_use]
    pub fn generation(&self) -> Generation {
        self.initialized.generation()
    }

    /// Returns a handle for the audio thread, which says how much earlier and later than the region
    /// the plugin's sound starts and ends.
    ///
    /// # Errors
    ///
    /// [`NotFound`](ErrorKind::NotFound) if there is no such region. If the plugin does not support
    /// this, the handle always returns `None`.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use tutti_plugin_client::ara::DocumentController;
    /// use tutti_plugin_client::tutti_ara::PlaybackRegionId;
    ///
    /// fn print(document: &DocumentController, region: PlaybackRegionId) -> Result<(), Box<dyn std::error::Error>> {
    ///     let times = document.head_tail_times(region)?;
    ///     // This is the call for the audio thread.
    ///     if let Some(times) = times.get() {
    ///         println!("{times:?}");
    ///     }
    ///     Ok(())
    /// }
    /// ```
    pub fn head_tail_times(&self, id: PlaybackRegionId) -> Result<HeadTailTimes, Error> {
        self.mailbox.lock().regions.handle(id).ok_or_else(|| {
            Error::new(
                ErrorKind::NotFound,
                format!(
                    "get a region's head and tail time: no playback region {}",
                    id.get()
                ),
            )
        })
    }

    /// Starts an edit (`beginEditing`). Make your changes on the result, then call
    /// [`Edit::finish`].
    ///
    /// If you create or change a musical context or an audio source, or say that its content
    /// changed, your [`ContentAccess`](tutti_ara::ContentAccess) is called right then. All of the
    /// object's content is read and sent along, and the plugin sees that copy. So if the content
    /// changes later, say so in an edit, or the plugin will not notice.
    pub fn edit(&mut self) -> Edit<'_> {
        Edit::new(self)
    }

    /// Lets the plugin report what has changed (`notifyModelUpdates`). Call it regularly.
    ///
    /// It does not wait. The news arrives later, and then the notify function of the
    /// [`Host`](crate::Host) runs with which you loaded the plugin that you got the factory from.
    pub fn notify_model_updates(&mut self) {
        // A server that has ended has nothing to tell.
        let _ = tell(
            &self.connection,
            self.id,
            "notify model updates",
            NUMBER,
            Ask::NotifyModelUpdates,
        );
    }

    /// Returns what the plugin told your app about the document since the last call. It never
    /// waits.
    ///
    /// Several changes to the same object become one event, and no change to an object that still
    /// exists is lost. Playback requests that do not fit in their queue are lost, and
    /// [counted](Self::counts).
    pub fn events(&mut self) -> Events<'_> {
        Events {
            mailbox: &self.mailbox,
        }
    }

    /// Returns the progress and errors that have arrived since the last call. It never waits.
    #[must_use = "a take consumes what it returns"]
    pub fn take_notices(&mut self) -> Notices {
        let (notices, dropped) = self.mailbox.lock().take_notices();
        Notices {
            analysis: notices.analysis,
            archiving: notices.archiving,
            unarchiving: notices.unarchiving,
            read_failures: notices.read_failures,
            dropped_edits: dropped.into_iter().map(EditOutcome::new).collect(),
        }
    }

    /// Returns how often something went wrong with this document so far, as the server last said.
    /// This includes what went wrong in your app: playback requests that did not fit, and panics in
    /// the code you gave to the document.
    #[must_use]
    pub fn counts(&self) -> Counts {
        self.mailbox.lock().counts()
    }

    /// Saves the document (`storeObjectsToArchive`). The answer is the data to store in your
    /// project, and facts about it.
    ///
    /// It first does what [`notify_model_updates`](Self::notify_model_updates) does. It fails if
    /// the data is too large to send between the processes.
    ///
    /// See the [module's example](crate::ara#examples).
    pub fn store(&mut self, filter: Option<&StoreFilter>) -> Reply<(ArchiveInfo, Vec<u8>), Error> {
        let ask = Ask::Store {
            filter: filter.cloned(),
        };
        self.request("store the archive", ask, |answer| match answer {
            Answer::Stored(info, bytes) => Some((info, bytes)),
            _ => None,
        })
    }

    /// Saves one audio source in the form that goes into an audio file
    /// (`storeAudioSourceToAudioFileChunk`).
    pub fn store_audio_file_chunk(
        &mut self,
        source: AudioSourceId,
    ) -> Reply<(ChunkInfo, Vec<u8>), Error> {
        let ask = Ask::StoreChunk { source };
        self.request("store the audio file chunk", ask, |answer| match answer {
            Answer::Chunk(info, bytes) => Some((info, bytes)),
            _ => None,
        })
    }

    /// Asks what the plugin found in `target`, such as its notes or its tempo.
    ///
    /// `E` is the kind of content. `range` limits it to a part; `None` is everything. The answer is
    /// `None` if the plugin has nothing yet.
    pub fn content<E: ContentEvent, T: ContentTarget>(
        &self,
        target: T,
        range: Option<TimeRange<T::Domain>>,
    ) -> Reply<Option<Content<E>>, Error> {
        const CALL: &str = "create a content reader";
        let ask = Ask::Content {
            object: target.object(),
            content: E::TYPE,
            range: range.map(|range| (range.start(), range.duration())),
        };
        request_with(
            &self.connection,
            self.id,
            CALL,
            RANGE,
            ask,
            |answer| match answer? {
                Answer::Content(found) => Ok(found.map(|(grade, events)| Content {
                    grade,
                    events: events
                        .into_iter()
                        .map(|event| {
                            event.and_then(|event| E::of(event).ok_or_else(|| another(CALL)))
                        })
                        .collect(),
                })),
                _ => Err(another(CALL)),
            },
        )
    }

    /// Asks whether an analysis of an audio source for this kind of content is still going on.
    pub fn analysis_incomplete<E: ContentEvent>(
        &self,
        source: AudioSourceId,
    ) -> Reply<bool, Error> {
        let ask = Ask::AnalysisIncomplete {
            source,
            content: E::TYPE,
        };
        self.request("query whether the analysis is incomplete", ask, flag)
    }

    /// Asks whether a modification leaves the sound as it is in the audio source. A plugin may
    /// answer `false` although it does.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use std::time::Duration;
    ///
    /// use tutti_plugin_client::ara::DocumentController;
    /// use tutti_plugin_client::tutti_ara::AudioModificationId;
    ///
    /// fn ask(document: &DocumentController, id: AudioModificationId) -> Result<(), Box<dyn std::error::Error>> {
    ///     let answer = document.preserves_source_signal(id).wait_timeout(Duration::from_secs(10))?;
    ///     println!("{answer:?}");
    ///     Ok(())
    /// }
    /// ```
    pub fn preserves_source_signal(&self, modification: AudioModificationId) -> Reply<bool, Error> {
        let ask = Ask::PreservesSourceSignal { modification };
        let call = "query whether the modification preserves the source signal";
        self.request(call, ask, flag)
    }

    /// Asks the plugin to analyze an audio source for the given kinds of content.
    pub fn request_analysis(
        &mut self,
        source: AudioSourceId,
        types: &[ContentTypeId],
    ) -> Reply<(), Error> {
        let ask = Ask::RequestAnalysis {
            source,
            types: types.to_vec(),
        };
        self.request("request an analysis", ask, done)
    }

    /// Asks which algorithms the plugin has for processing audio.
    #[allow(clippy::type_complexity, reason = "tutti-ara's items, listed")]
    pub fn processing_algorithms(
        &self,
    ) -> Reply<Vec<Result<(AlgorithmIndex, AlgorithmProperties), Error>>, Error> {
        let call = "list the processing algorithms";
        self.request(call, Ask::Algorithms, |answer| match answer {
            Answer::Algorithms(algorithms) => Some(algorithms),
            _ => None,
        })
    }

    /// Asks which algorithm the plugin uses for an audio source.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use std::time::Duration;
    ///
    /// use tutti_plugin_client::ara::DocumentController;
    /// use tutti_plugin_client::tutti_ara::AudioSourceId;
    ///
    /// fn ask(document: &DocumentController, id: AudioSourceId) -> Result<(), Box<dyn std::error::Error>> {
    ///     let answer = document.algorithm_for(id).wait_timeout(Duration::from_secs(10))?;
    ///     println!("{answer:?}");
    ///     Ok(())
    /// }
    /// ```
    pub fn algorithm_for(&self, source: AudioSourceId) -> Reply<AlgorithmIndex, Error> {
        let ask = Ask::AlgorithmFor { source };
        let call = "get the processing algorithm of an audio source";
        self.request(call, ask, |answer| match answer {
            Answer::Algorithm(index) => Some(index),
            _ => None,
        })
    }

    /// Asks whether the user has a licence for these features of the plugin.
    pub fn is_licensed(
        &self,
        analysis: &[ContentTypeId],
        transformations: TransformationFlags,
    ) -> Reply<bool, Error> {
        self.licensed(
            "check the plug-in's licence",
            analysis,
            transformations,
            false,
        )
    }

    /// Asks whether the user has a licence for these features, and lets the plugin show a window to
    /// get one.
    ///
    /// The server answers no other ARA request until that window is closed.
    pub fn is_licensed_with_activation(
        &mut self,
        analysis: &[ContentTypeId],
        transformations: TransformationFlags,
    ) -> Reply<bool, Error> {
        let call = "check the plug-in's licence, with its activation dialog";
        self.licensed(call, analysis, transformations, true)
    }

    fn licensed(
        &self,
        call: &'static str,
        analysis: &[ContentTypeId],
        transformations: TransformationFlags,
        activate: bool,
    ) -> Reply<bool, Error> {
        let ask = Ask::Licensed {
            analysis: analysis.to_vec(),
            transformations,
            activate,
        };
        self.request(call, ask, flag)
    }

    /// Lets the plugin read the audio of a source (`enableAudioSourceSamplesAccess`).
    ///
    /// See the [module's example](crate::ara#examples).
    pub fn enable_samples_access(&mut self, id: AudioSourceId) -> Reply<(), Error> {
        self.samples_access(id, true)
    }

    /// Stops the plugin from reading the audio of a source (`enableAudioSourceSamplesAccess`).
    ///
    /// Wait for the reply before you change or free the audio. When it has arrived, or failed with
    /// [`ErrorKind::Gone`], the plugin no longer uses it.
    ///
    /// See the [module's example](crate::ara#examples).
    pub fn disable_samples_access(&mut self, id: AudioSourceId) -> Reply<(), Error> {
        self.samples_access(id, false)
    }

    fn samples_access(&mut self, source: AudioSourceId, enable: bool) -> Reply<(), Error> {
        let ask = Ask::SamplesAccess { source, enable };
        self.request("set the audio source's samples access", ask, done)
    }

    /// Closes the document. The answer is the server's final counts. What went wrong in your own
    /// app is only in [`counts`](Self::counts), so read that first.
    ///
    /// Close the plugins that are connected to it first.
    ///
    /// # Errors
    ///
    /// [`CloseError`] gives the document back, with [`Busy`](tutti_ara::ErrorKind::Busy) while a
    /// plugin is connected to it.
    #[expect(
        clippy::result_large_err,
        reason = "the failure gives the document back"
    )]
    pub fn close(self) -> Reply<Counts, CloseError> {
        const CALL: &str = "close the document controller";
        let (connection, id) = (Arc::clone(&self.connection), self.id);
        let link = Arc::downgrade(&connection);
        // The document goes back to the app when the server says no. The closure holds no handle on the server:
        // the wait for an answer must not keep it running.
        let parts = self.into_parts();
        let ask = wire::Ask::Ara(Ask::Close);
        connection.ask_with_handles(id, ask, Vec::new(), move |answer| {
            let Some(connection) = link.upgrade() else {
                return Err(CloseError::new(None, dropped(CALL)));
            };
            let mut document = parts.join(connection);
            let error = match answer {
                Ok(wire::Answer::Ara(Ok(Answer::Closed(counts)))) => {
                    document.released();
                    return Ok(counts);
                }
                Ok(wire::Answer::Ara(Err(error))) => error,
                Ok(_) => another(CALL),
                Err(error) => from_server(error),
            };
            Err(CloseError::new(Some(document), error))
        })
    }

    fn released(&mut self) {
        self.open = false;
        self.connection.remove(self.id);
    }

    fn request<T: Send + 'static>(
        &self,
        call: &'static str,
        ask: Ask<'_>,
        expected: fn(Answer) -> Option<T>,
    ) -> Reply<T, Error> {
        request(&self.connection, self.id, call, ask, expected)
    }
}

/// A document with no handle on its server, and no drop of its own.
struct Parts {
    id: InstanceId,
    initialized: Arc<Inner>,
    services: HostServices,
    mailbox: Arc<Mutex<Mailbox>>,
    lifetime: Arc<Lifetime>,
    cycle: u64,
}

impl Parts {
    fn join(self, connection: Arc<Connection>) -> DocumentController {
        DocumentController {
            initialized: Initialized::new(self.initialized, Arc::clone(&connection)),
            connection,
            id: self.id,
            services: self.services,
            mailbox: self.mailbox,
            lifetime: self.lifetime,
            cycle: self.cycle,
            open: true,
        }
    }
}

impl DocumentController {
    fn into_parts(mut self) -> Parts {
        // The drop then releases nothing.
        self.open = false;
        Parts {
            id: self.id,
            initialized: Arc::clone(self.initialized.inner()),
            services: self.services.clone(),
            mailbox: Arc::clone(&self.mailbox),
            lifetime: Arc::clone(&self.lifetime),
            cycle: self.cycle,
        }
    }
}

impl Drop for DocumentController {
    fn drop(&mut self) {
        if !self.open {
            return;
        }
        // A server that has ended has nothing to release.
        let _ = tell(&self.connection, self.id, "release", NUMBER, Ask::Release);
        self.connection.remove(self.id);
    }
}

impl fmt::Debug for DocumentController {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DocumentController")
            .field("generation", &self.generation())
            .finish_non_exhaustive()
    }
}
