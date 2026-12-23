use std::fmt;
use std::sync::{Arc, Mutex};

use tutti_ara::{
    AlgorithmIndex, AlgorithmProperties, AnalysisNotice, ArchiveInfo, AudioModificationId,
    AudioSourceId, ChunkInfo, ContentGrade, ContentTypeId, Counts, Error, ErrorKind, Event,
    FactoryInfo, Generation, HostServices, PlaybackRegionId, ReadFailure, StoreFilter, TimeRange,
    TransformationFlags,
};
use tutti_plugin_types::InstanceId;
use tutti_units::Normalized;

use super::factory::{Initialized, Inner, Lifetime, dropped, lock};
use super::head_tail::HeadTailTimes;
use super::mailbox::Mailbox;
use super::{
    ContentEvent, ContentTarget, Edit, EditOutcome, NUMBER, RANGE, another, done, flag, request,
    request_with, tell,
};
use crate::Reply;
use crate::connection::Connection;
use tutti_plugin_wire::ara::{Answer, Ask};

/// A document controller of a server's: `tutti_ara::DocumentController` over there.
///
/// Its objects are named by the ids the app chooses, as in process. The calls of one server go to it in the order they
/// are made, so a store sees every cycle finished before it, and a bind, an added region and an activation happen in
/// the order made.
///
/// Dropping it releases the controller, which lives on while a plugin is bound to it, without waiting.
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

/// What the plugin said it has of one object: the grade and the events.
#[derive(Debug)]
#[non_exhaustive]
pub struct Content<E> {
    /// How reliable the information is.
    pub grade: ContentGrade,
    /// In the plugin's order, each the event or why it could not be read.
    pub events: Vec<Result<E, Error>>,
}

/// What changed since the last [`DocumentController::take_notices`], as `tutti_ara::Notices`, and the dropped cycles
/// with calls that failed.
#[derive(Debug, Default)]
#[non_exhaustive]
pub struct Notices {
    /// The latest analysis state of each source that reported one.
    pub analysis: Vec<AnalysisNotice>,
    /// The latest progress of storing an archive.
    pub archiving: Option<Normalized>,
    /// The latest progress of restoring an archive.
    pub unarchiving: Option<Normalized>,
    /// The reads and reader creations that failed, oldest first.
    pub read_failures: Vec<ReadFailure>,
    /// The errors of each cycle that was dropped and not finished, one entry per cycle that had any.
    pub dropped_edits: Vec<EditOutcome>,
}

impl Notices {
    /// Whether nothing changed.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.analysis.is_empty()
            && self.archiving.is_none()
            && self.unarchiving.is_none()
            && self.read_failures.is_empty()
            && self.dropped_edits.is_empty()
    }
}

/// [`DocumentController::close`] did not close it.
#[derive(Debug)]
#[non_exhaustive]
pub struct CloseError {
    /// The document, still open.
    pub document: DocumentController,
    /// Why.
    pub error: Error,
}

impl fmt::Display for CloseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the document controller was not closed")
    }
}

impl std::error::Error for CloseError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.error)
    }
}

/// The events that have arrived, oldest first: [`DocumentController::events`].
pub struct Events<'c> {
    mailbox: &'c Mutex<Mailbox>,
}

impl Iterator for Events<'_> {
    type Item = Event;

    fn next(&mut self) -> Option<Event> {
        lock(self.mailbox).pop()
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

    /// What the factory it was made by says of itself.
    #[must_use]
    pub fn factory(&self) -> &FactoryInfo {
        self.initialized.factory()
    }

    /// The generation of ARA it speaks.
    #[must_use]
    pub fn generation(&self) -> Generation {
        self.initialized.generation()
    }

    /// The handle a render thread has for the head and tail time of the playback region `id`, as
    /// `tutti_ara::DocumentController::head_tail_times`: see [`HeadTailTimes`].
    ///
    /// # Errors
    ///
    /// [`NotFound`](ErrorKind::NotFound) for a region no call here created, or one that was destroyed. For a plugin
    /// without `getPlaybackRegionHeadAndTailTime` the handle answers `None`.
    pub fn head_tail_times(&self, id: PlaybackRegionId) -> Result<HeadTailTimes, Error> {
        lock(&self.mailbox).regions.handle(id).ok_or_else(|| {
            Error::new(
                ErrorKind::NotFound,
                format!(
                    "get a region's head and tail time: no playback region {}",
                    id.get()
                ),
            )
        })
    }

    /// `beginEditing`: a cycle, whose calls are the guard's.
    ///
    /// The app's [`ContentAccess`](tutti_ara::ContentAccess) is called here, in the app, and not when the plugin asks:
    /// each call of the guard that creates or updates a musical context or an audio source, or says its content
    /// changed, reads all six types of it, over all of its time, and sends them along. The server answers the plugin
    /// from the last it was sent, until the object is destroyed. A change the app does not announce is not seen.
    pub fn edit(&mut self) -> Edit<'_> {
        Edit::new(self)
    }

    /// `notifyModelUpdates`: the app's periodic duty, as in process. What the plugin tells in it arrives later, with
    /// the wake.
    pub fn notify_model_updates(&mut self) {
        // A server that has ended has nothing to tell.
        let _ = tell(
            &self.connection,
            self.id,
            "notify model updates",
            NUMBER,
            &Ask::NotifyModelUpdates,
        );
    }

    /// The events that have arrived. It never waits. They coalesce, and drop, as `tutti_ara`'s do in process; the queue
    /// of playback requests has the capacity the services gave.
    pub fn events(&mut self) -> Events<'_> {
        Events {
            mailbox: &self.mailbox,
        }
    }

    /// The levels that changed and the errors of dropped cycles, as far as they have arrived. It never waits.
    #[must_use = "a take consumes what it returns"]
    pub fn take_notices(&mut self) -> Notices {
        let (notices, dropped) = lock(&self.mailbox).take_notices();
        Notices {
            analysis: notices.analysis,
            archiving: notices.archiving,
            unarchiving: notices.unarchiving,
            read_failures: notices.read_failures,
            dropped_edits: dropped.into_iter().map(EditOutcome::new).collect(),
        }
    }

    /// The counts of the controller, as last heard, with what this side refused: playback requests with no room and
    /// panics of the app's content access.
    #[must_use]
    pub fn counts(&self) -> Counts {
        lock(&self.mailbox).counts()
    }

    /// `notifyModelUpdates`, then `storeObjectsToArchive`, in one turn of the server: the archive's facts and its
    /// bytes. What the plugin told in the first arrives before the answer. An archive too long for a message is the
    /// error of the reply.
    pub fn store(&mut self, filter: Option<&StoreFilter>) -> Reply<(ArchiveInfo, Vec<u8>), Error> {
        let ask = Ask::Store {
            filter: filter.cloned(),
        };
        self.request("store the archive", &ask, |answer| match answer {
            Answer::Stored(info, bytes) => Some((info, bytes)),
            _ => None,
        })
    }

    /// `storeAudioSourceToAudioFileChunk`: the chunk's facts and its `archiveData`.
    pub fn store_audio_file_chunk(
        &mut self,
        source: AudioSourceId,
    ) -> Reply<(ChunkInfo, Vec<u8>), Error> {
        let ask = Ask::StoreChunk { source };
        self.request("store the audio file chunk", &ask, |answer| match answer {
            Answer::Chunk(info, bytes) => Some((info, bytes)),
            _ => None,
        })
    }

    /// The plugin's content of type `E` for `target` over `range` (all of it for `None`), as
    /// `tutti_ara::DocumentController::content` and `content_reader` in one: `None` when it has none yet.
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
            &ask,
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

    /// As `tutti_ara::DocumentController::analysis_incomplete`.
    pub fn analysis_incomplete<E: ContentEvent>(
        &self,
        source: AudioSourceId,
    ) -> Reply<bool, Error> {
        let ask = Ask::AnalysisIncomplete {
            source,
            content: E::TYPE,
        };
        self.request("query whether the analysis is incomplete", &ask, flag)
    }

    /// As `tutti_ara::DocumentController::preserves_source_signal`.
    pub fn preserves_source_signal(&self, modification: AudioModificationId) -> Reply<bool, Error> {
        let ask = Ask::PreservesSourceSignal { modification };
        let call = "query whether the modification preserves the source signal";
        self.request(call, &ask, flag)
    }

    /// As `tutti_ara::DocumentController::request_analysis`.
    pub fn request_analysis(
        &mut self,
        source: AudioSourceId,
        types: &[ContentTypeId],
    ) -> Reply<(), Error> {
        let ask = Ask::RequestAnalysis {
            source,
            types: types.to_vec(),
        };
        self.request("request an analysis", &ask, done)
    }

    /// As `tutti_ara::DocumentController::processing_algorithms`, the whole list.
    #[allow(clippy::type_complexity, reason = "tutti-ara's items, listed")]
    pub fn processing_algorithms(
        &self,
    ) -> Reply<Vec<Result<(AlgorithmIndex, AlgorithmProperties), Error>>, Error> {
        let call = "list the processing algorithms";
        self.request(call, &Ask::Algorithms, |answer| match answer {
            Answer::Algorithms(algorithms) => Some(algorithms),
            _ => None,
        })
    }

    /// As `tutti_ara::DocumentController::algorithm_for`.
    pub fn algorithm_for(&self, source: AudioSourceId) -> Reply<AlgorithmIndex, Error> {
        let ask = Ask::AlgorithmFor { source };
        let call = "get the processing algorithm of an audio source";
        self.request(call, &ask, |answer| match answer {
            Answer::Algorithm(index) => Some(index),
            _ => None,
        })
    }

    /// As `tutti_ara::DocumentController::is_licensed`.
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

    /// As `tutti_ara::DocumentController::is_licensed_with_activation`: the plugin's dialog runs in the server, which
    /// takes no other ARA request until it has closed.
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
        self.request(call, &ask, flag)
    }

    /// `enableAudioSourceSamplesAccess(true)`.
    pub fn enable_samples_access(&mut self, id: AudioSourceId) -> Reply<(), Error> {
        self.samples_access(id, true)
    }

    /// `enableAudioSourceSamplesAccess(false)`. The samples are the app's again when the reply has arrived, or has
    /// answered [`ErrorKind::Gone`]: the plugin's call returns once its reads of the source have (the header's
    /// rule), and a reader it destroys has been dropped here before its `destroyAudioReader` returns.
    pub fn disable_samples_access(&mut self, id: AudioSourceId) -> Reply<(), Error> {
        self.samples_access(id, false)
    }

    fn samples_access(&mut self, source: AudioSourceId, enable: bool) -> Reply<(), Error> {
        let ask = Ask::SamplesAccess { source, enable };
        self.request("set the audio source's samples access", &ask, done)
    }

    /// Destroys the controller, as `tutti_ara::DocumentController::close`: the controller's final counts.
    ///
    /// `Err` in the reply's value gives the document back, [`Busy`](tutti_ara::ErrorKind::Busy) while a bound plugin
    /// lives: close the plugins first.
    pub fn close(self) -> Reply<Result<Counts, CloseError>, Error> {
        const CALL: &str = "close the document controller";
        let (connection, id) = (Arc::clone(&self.connection), self.id);
        let link = Arc::downgrade(&connection);
        // The document goes back to the app when the server says no. The closure holds no handle on the server:
        // the wait for an answer must not keep it running.
        let parts = self.into_parts();
        request_with(&connection, id, CALL, NUMBER, &Ask::Close, move |answer| {
            let connection = link.upgrade().ok_or_else(|| dropped(CALL))?;
            let mut document = parts.join(connection);
            match answer {
                Ok(Answer::Closed(counts)) => {
                    document.released();
                    Ok(Ok(counts))
                }
                Ok(_) => Ok(Err(CloseError {
                    document,
                    error: another(CALL),
                })),
                Err(error) => Ok(Err(CloseError { document, error })),
            }
        })
    }

    fn released(&mut self) {
        self.open = false;
        self.connection.remove(self.id);
    }

    fn request<T: Send + 'static>(
        &self,
        call: &'static str,
        ask: &Ask<'_>,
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
            initialized: Initialized::of(self.initialized, Arc::clone(&connection)),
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
        let _ = tell(&self.connection, self.id, "release", NUMBER, &Ask::Release);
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
