//! The ARA messages: what travels inside [`Ask::Ara`](super::Ask::Ara),
//! [`Answer::Ara`](super::Answer::Ara) and [`Message::Ara`](super::Message::Ara).
//!
//! Every object is named by a number the client chose: a plugin's [`InstanceId`], and for a
//! factory, an initialization and a document one from the same counter. The request's `plugin`
//! field has the number of the object an [`Ask`] is about.

use std::borrow::Cow;

use serde::{Deserialize, Serialize};
use tutti_ara::{
    AlgorithmIndex, AlgorithmProperties, ArchiveInfo, AssertCounts, AssertMode, Assertion,
    AudioModificationId, AudioModificationProperties, AudioSourceId, AudioSourceProperties,
    ChunkInfo, ContentGrade, ContentTypeId, ContentUpdateFlags, Counts, DocumentProperties, Error,
    Event, FactoryInfo, Generation, HeadTail, HostContentEvent, HostContentSubject,
    ModificationTime, MusicalContextId, MusicalContextProperties, Notices, PersistentId,
    PlaybackRegionId, PlaybackRegionProperties, PlaybackTime, RegionSequenceId,
    RegionSequenceProperties, RestoreFilter, Roles, ServiceFacts, StoreFilter, TimeRange,
    TransformationFlags, ViewSelection,
};
use tutti_plugin_types::InstanceId;

/// What the server answers an [`Ask`] with.
pub type Reply = Result<Answer, Error>;

/// A request about one object.
#[derive(Debug, Serialize, Deserialize)]
pub enum Ask<'a> {
    /// The factory of a plugin, to be known as `factory`.
    Factory {
        factory: InstanceId,
    },
    /// Of a factory: its initialization, to be known as `initialized`.
    Initialize {
        initialized: InstanceId,
        generation: Generation,
        assert_mode: AssertMode,
    },
    /// Of an initialization: a document controller, to be known as `document`.
    Create {
        document: InstanceId,
        services: ServiceFacts,
        /// How many exchanges travel with the request, for the app's audio
        /// ([`wire::audio`](super::audio)).
        audio: u32,
        #[serde(borrow)]
        properties: DocumentProperties<'a>,
    },
    /// Of an initialization: `Initialized::close`.
    CloseInitialized,
    /// Of a plugin: its bind to `document`.
    Bind {
        document: InstanceId,
        known: Roles,
        assigned: Roles,
    },
    /// Of a bound plugin: its playback renderer's regions.
    Playback(Renderer),
    /// Of a bound plugin: its editor renderer's regions.
    EditorRegion(Renderer),
    /// Of a bound plugin: its editor renderer's region sequences.
    EditorSequence {
        add: bool,
        id: RegionSequenceId,
    },
    /// Of a bound plugin: `notifySelection`.
    Selection(ViewSelection),
    /// Of a bound plugin: `notifyHideRegionSequences`.
    HideSequences(Vec<RegionSequenceId>),
    /// Of a document: `beginEditing`. The client numbers a document's cycles. No answer.
    Begin {
        cycle: u64,
    },
    /// Of a document: one call of the cycle `cycle`, its `place` in it counted from 0. No answer.
    Edit {
        cycle: u64,
        place: u32,
        #[serde(borrow)]
        call: Call<'a>,
    },
    /// Of a document: the end of the cycle. With `finish`, `notifyModelUpdates` follows and the
    /// answer has the calls that failed; without, there is no answer and they come as
    /// [`Notify::Dropped`].
    End {
        cycle: u64,
        finish: bool,
    },
    /// Of a document: `notifyModelUpdates`. No answer.
    NotifyModelUpdates,
    /// Of a document: `notifyModelUpdates`, then the store.
    Store {
        filter: Option<StoreFilter>,
    },
    StoreChunk {
        source: AudioSourceId,
    },
    Content {
        object: Object,
        content: ContentTypeId,
        /// Start and duration, in the time of the object.
        range: Option<(tutti_units::Seconds, tutti_units::Seconds)>,
    },
    AnalysisIncomplete {
        source: AudioSourceId,
        content: ContentTypeId,
    },
    PreservesSourceSignal {
        modification: AudioModificationId,
    },
    RequestAnalysis {
        source: AudioSourceId,
        types: Vec<ContentTypeId>,
    },
    Algorithms,
    AlgorithmFor {
        source: AudioSourceId,
    },
    Licensed {
        analysis: Vec<ContentTypeId>,
        transformations: TransformationFlags,
        /// With the plugin's licensing dialog.
        activate: bool,
    },
    SamplesAccess {
        source: AudioSourceId,
        enable: bool,
    },
    /// Of a document: `DocumentController::close`.
    Close,
    /// The app dropped its handle of a factory, an initialization or a document. No answer.
    Release,
    /// Of a plugin: the app dropped its `ExtensionInstance`. No answer.
    Unbind,
}

/// A region added to or removed from a renderer.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct Renderer {
    pub add: bool,
    pub region: PlaybackRegionId,
}

/// An object with content of its own or with events.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Object {
    Source(AudioSourceId),
    Modification(AudioModificationId),
    Region(PlaybackRegionId),
}

/// One call of an edit cycle: the method of `tutti_ara::Edit` of the same name. A context or a
/// source that is created, updated or said to have new content has with it what the app knows of
/// it.
#[derive(Debug, Serialize, Deserialize)]
pub enum Call<'a> {
    UpdateDocument(#[serde(borrow)] DocumentProperties<'a>),
    CreateMusicalContext {
        id: MusicalContextId,
        #[serde(borrow)]
        properties: MusicalContextProperties<'a>,
        content: Option<SongContent>,
    },
    UpdateMusicalContext {
        id: MusicalContextId,
        #[serde(borrow)]
        properties: MusicalContextProperties<'a>,
        content: Option<SongContent>,
    },
    MusicalContextContentChanged {
        id: MusicalContextId,
        range: Option<TimeRange<PlaybackTime>>,
        remains_unchanged: ContentUpdateFlags,
        content: Option<SongContent>,
    },
    DestroyMusicalContext(MusicalContextId),
    CreateRegionSequence {
        id: RegionSequenceId,
        #[serde(borrow)]
        properties: RegionSequenceProperties<'a>,
    },
    UpdateRegionSequence {
        id: RegionSequenceId,
        #[serde(borrow)]
        properties: RegionSequenceProperties<'a>,
    },
    DestroyRegionSequence(RegionSequenceId),
    CreateAudioSource {
        id: AudioSourceId,
        #[serde(borrow)]
        properties: AudioSourceProperties<'a>,
        content: Option<SongContent>,
    },
    UpdateAudioSource {
        id: AudioSourceId,
        #[serde(borrow)]
        properties: AudioSourceProperties<'a>,
        content: Option<SongContent>,
    },
    AudioSourceContentChanged {
        id: AudioSourceId,
        range: Option<TimeRange<ModificationTime>>,
        remains_unchanged: ContentUpdateFlags,
        content: Option<SongContent>,
    },
    SetAudioSourceDeactivated {
        id: AudioSourceId,
        deactivated: bool,
    },
    DestroyAudioSource(AudioSourceId),
    CreateAudioModification {
        id: AudioModificationId,
        source: AudioSourceId,
        #[serde(borrow)]
        properties: AudioModificationProperties<'a>,
    },
    CloneModification {
        from: AudioModificationId,
        id: AudioModificationId,
        #[serde(borrow)]
        properties: AudioModificationProperties<'a>,
    },
    UpdateAudioModification {
        id: AudioModificationId,
        #[serde(borrow)]
        properties: AudioModificationProperties<'a>,
    },
    SetAudioModificationDeactivated {
        id: AudioModificationId,
        deactivated: bool,
    },
    DestroyAudioModification(AudioModificationId),
    CreatePlaybackRegion {
        id: PlaybackRegionId,
        modification: AudioModificationId,
        #[serde(borrow)]
        properties: PlaybackRegionProperties<'a>,
        /// The client's number for this region's head and tail time.
        cell: u64,
    },
    UpdatePlaybackRegion {
        id: PlaybackRegionId,
        #[serde(borrow)]
        properties: PlaybackRegionProperties<'a>,
    },
    DestroyPlaybackRegion(PlaybackRegionId),
    Restore {
        #[serde(borrow, with = "serde_bytes")]
        archive: Cow<'a, [u8]>,
        #[serde(borrow)]
        archive_id: PersistentId<'a>,
        filter: Option<RestoreFilter>,
    },
    RequestAlgorithm {
        source: AudioSourceId,
        index: AlgorithmIndex,
    },
}

impl Call<'_> {
    /// The object this call destroys, when it has events of its own.
    pub fn destroys(&self) -> Option<Object> {
        match *self {
            Call::DestroyAudioSource(id) => Some(Object::Source(id)),
            Call::DestroyAudioModification(id) => Some(Object::Modification(id)),
            Call::DestroyPlaybackRegion(id) => Some(Object::Region(id)),
            _ => None,
        }
    }
}

/// What the app knows of one subject, all types.
#[derive(Debug, Serialize, Deserialize)]
pub struct SongContent {
    pub subject: HostContentSubject,
    pub types: Vec<TypeContent>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct TypeContent {
    pub content: ContentTypeId,
    /// `None` when the app has none.
    pub grade: Option<ContentGrade>,
    /// `None` when the app gives no reader. An event that is `None` is one the plugin is not to be
    /// given.
    pub events: Option<Vec<Option<HostContentEvent>>>,
}

/// What a request answers with, in `Ok`.
#[derive(Debug, Serialize, Deserialize)]
pub enum Answer {
    Done,
    Factory(Option<FactoryInfo>),
    Initialized {
        generation: Generation,
        asserts: Asserts,
    },
    Bound {
        assigned: Roles,
    },
    InitializedClosed(Option<Error>),
    Closed(Counts),
    /// Of [`Ask::End`]: the calls that failed, by their places.
    Outcome(Vec<(u32, Error)>),
    Stored(ArchiveInfo, #[serde(with = "serde_bytes")] Vec<u8>),
    Chunk(ChunkInfo, #[serde(with = "serde_bytes")] Vec<u8>),
    Content(Option<(ContentGrade, Vec<Result<HostContentEvent, Error>>)>),
    Flag(bool),
    Algorithms(Vec<Result<(AlgorithmIndex, AlgorithmProperties), Error>>),
    Algorithm(AlgorithmIndex),
}

/// The asserts the plugins of one generation raised.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Asserts {
    pub counts: AssertCounts,
    pub failed: bool,
    pub first: Option<Assertion>,
}

/// What the server says about a document, in the order it happened, ahead of the answer of the
/// request that raised it.
#[derive(Debug, Serialize, Deserialize)]
pub enum Notify {
    Event(Event),
    Notices(Notices),
    Counts(Counts),
    Asserts(Asserts),
    /// The server has done the destroy of `object`, or refused it.
    Destroyed {
        object: Object,
        destroyed: bool,
    },
    /// The head and tail time of the region numbered `cell`, `None` for one the plugin answers
    /// nonsense for. Sent ahead of the events of the same turn.
    HeadTail {
        cell: u64,
        value: Option<HeadTail>,
    },
    /// The create of the region numbered `cell` failed.
    Refused {
        cell: u64,
    },
    /// The calls of a dropped cycle that failed, also when none did.
    Dropped {
        cycle: u64,
        errors: Vec<(u32, Error)>,
    },
}
