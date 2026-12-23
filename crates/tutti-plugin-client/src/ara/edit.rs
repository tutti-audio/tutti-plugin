use std::borrow::Cow;
use std::fmt;
use std::sync::Arc;

use tutti_ara::{
    AlgorithmIndex, AudioModificationId, AudioModificationProperties, AudioSourceId,
    AudioSourceProperties, ContentUpdateFlags, DocumentProperties, Error, HostSubject,
    ModificationTime, MusicalContextId, MusicalContextProperties, PersistentId, PlaybackRegionId,
    PlaybackRegionProperties, PlaybackTime, RegionSequenceId, RegionSequenceProperties,
    RestoreFilter, TimeRange,
};

use super::factory::{dropped, lock};
use super::{DocumentController, NUMBER, RANGE, REGION, another, content, request_with, tell};
use crate::Reply;
use tutti_plugin_wire::ara::{Answer, Ask, Call, SongContent};

/// The calls of a cycle that failed: each with its place among the cycle's calls, counted from 0.
#[derive(Debug, Default)]
#[non_exhaustive]
pub struct EditOutcome {
    /// In the order of the calls.
    pub errors: Vec<(usize, Error)>,
}

impl EditOutcome {
    pub(super) fn new(errors: Vec<(u32, Error)>) -> EditOutcome {
        EditOutcome {
            errors: errors
                .into_iter()
                .map(|(place, error)| (place as usize, error))
                .collect(),
        }
    }

    /// Whether every call did what it says.
    #[must_use]
    pub fn is_ok(&self) -> bool {
        self.errors.is_empty()
    }
}

/// An open edit cycle of a document of a server's: `tutti_ara::Edit` over there, with its calls, of the same names.
///
/// Each call is sent as it is made and waits for nothing, so none returns a `Result`:
/// [`finish`](Self::finish) answers with the error of each that failed, by its place. The calls after a failed one are
/// made. Dropping the guard ends the cycle, keeps what was made and leaves the errors in
/// [`take_notices`](DocumentController::take_notices).
///
/// The renderers and the editor view of a bound plugin may be called while the guard lives, and are called in their
/// place among the cycle's calls.
#[must_use = "dropping the guard ends the cycle at once"]
pub struct Edit<'c> {
    document: &'c mut DocumentController,
    cycle: u64,
    /// The place of the next call.
    next: u32,
    /// The calls that failed before they were sent.
    unsent: Vec<(u32, Error)>,
    ended: bool,
}

impl<'c> Edit<'c> {
    pub(super) fn new(document: &'c mut DocumentController) -> Edit<'c> {
        document.cycle += 1;
        let cycle = document.cycle;
        // A server that has ended is what `finish` answers.
        let _ = tell(
            &document.connection,
            document.id,
            "begin editing",
            NUMBER,
            &Ask::Begin { cycle },
        );
        Edit {
            document,
            cycle,
            next: 0,
            unsent: Vec::new(),
            ended: false,
        }
    }

    /// Sends one call; false when it cannot be sent.
    fn send(&mut self, name: &str, rule: &str, call: Call<'_>) -> bool {
        let place = self.next;
        self.next += 1;
        let document = &*self.document;
        if let Some(object) = call.destroys() {
            lock(&document.mailbox).destroying(object);
        }
        let ask = Ask::Edit {
            cycle: self.cycle,
            place,
            call,
        };
        match tell(&document.connection, document.id, name, rule, &ask) {
            Ok(()) => true,
            Err(error) => {
                self.unsent.push((place, error));
                false
            }
        }
    }

    /// What the app knows of `subject` now.
    fn content(&self, subject: HostSubject) -> Option<SongContent> {
        let (content, panicked) = content::read(&self.document.services, subject);
        lock(&self.document.mailbox).panicked += panicked;
        content
    }

    /// `updateDocumentProperties`.
    pub fn update_document(&mut self, properties: &DocumentProperties<'_>) {
        let call = Call::UpdateDocument(properties.clone());
        self.send("update the document", NUMBER, call);
    }

    /// `createMusicalContext`.
    pub fn create_musical_context(
        &mut self,
        id: MusicalContextId,
        properties: &MusicalContextProperties<'_>,
    ) {
        let call = Call::CreateMusicalContext {
            id,
            properties: properties.clone(),
            content: self.content(HostSubject::MusicalContext(id)),
        };
        self.send("create a musical context", NUMBER, call);
    }

    /// `updateMusicalContextProperties`.
    pub fn update_musical_context(
        &mut self,
        id: MusicalContextId,
        properties: &MusicalContextProperties<'_>,
    ) {
        let call = Call::UpdateMusicalContext {
            id,
            properties: properties.clone(),
            content: self.content(HostSubject::MusicalContext(id)),
        };
        self.send("update a musical context", NUMBER, call);
    }

    /// `updateMusicalContextContent`: what the app provides for the context changed in `range` (`None`: everywhere).
    pub fn musical_context_content_changed(
        &mut self,
        id: MusicalContextId,
        range: Option<TimeRange<PlaybackTime>>,
        remains_unchanged: ContentUpdateFlags,
    ) {
        let call = Call::MusicalContextContentChanged {
            id,
            range,
            remains_unchanged,
            content: self.content(HostSubject::MusicalContext(id)),
        };
        self.send("update a musical context's content", RANGE, call);
    }

    /// `destroyMusicalContext`.
    pub fn destroy_musical_context(&mut self, id: MusicalContextId) {
        let call = Call::DestroyMusicalContext(id);
        self.send("destroy a musical context", NUMBER, call);
    }

    /// `createRegionSequence`.
    pub fn create_region_sequence(
        &mut self,
        id: RegionSequenceId,
        properties: &RegionSequenceProperties<'_>,
    ) {
        let call = Call::CreateRegionSequence {
            id,
            properties: properties.clone(),
        };
        self.send("create a region sequence", NUMBER, call);
    }

    /// `updateRegionSequenceProperties`.
    pub fn update_region_sequence(
        &mut self,
        id: RegionSequenceId,
        properties: &RegionSequenceProperties<'_>,
    ) {
        let call = Call::UpdateRegionSequence {
            id,
            properties: properties.clone(),
        };
        self.send("update a region sequence", NUMBER, call);
    }

    /// `destroyRegionSequence`.
    pub fn destroy_region_sequence(&mut self, id: RegionSequenceId) {
        let call = Call::DestroyRegionSequence(id);
        self.send("destroy a region sequence", NUMBER, call);
    }

    /// `createAudioSource`.
    pub fn create_audio_source(
        &mut self,
        id: AudioSourceId,
        properties: &AudioSourceProperties<'_>,
    ) {
        let call = Call::CreateAudioSource {
            id,
            properties: properties.clone(),
            content: self.content(HostSubject::AudioSource(id)),
        };
        self.send("create an audio source", NUMBER, call);
    }

    /// `updateAudioSourceProperties`.
    pub fn update_audio_source(
        &mut self,
        id: AudioSourceId,
        properties: &AudioSourceProperties<'_>,
    ) {
        let call = Call::UpdateAudioSource {
            id,
            properties: properties.clone(),
            content: self.content(HostSubject::AudioSource(id)),
        };
        self.send("update an audio source", NUMBER, call);
    }

    /// `updateAudioSourceContent`: what the app provides for the source changed in `range` (`None`: everywhere).
    pub fn audio_source_content_changed(
        &mut self,
        id: AudioSourceId,
        range: Option<TimeRange<ModificationTime>>,
        remains_unchanged: ContentUpdateFlags,
    ) {
        let call = Call::AudioSourceContentChanged {
            id,
            range,
            remains_unchanged,
            content: self.content(HostSubject::AudioSource(id)),
        };
        self.send("update an audio source's content", RANGE, call);
    }

    /// `deactivateAudioSourceForUndoHistory`.
    pub fn set_audio_source_deactivated(&mut self, id: AudioSourceId, deactivated: bool) {
        let call = Call::SetAudioSourceDeactivated { id, deactivated };
        self.send("deactivate an audio source", NUMBER, call);
    }

    /// `destroyAudioSource`.
    pub fn destroy_audio_source(&mut self, id: AudioSourceId) {
        let call = Call::DestroyAudioSource(id);
        self.send("destroy an audio source", NUMBER, call);
    }

    /// `createAudioModification` of `source`.
    pub fn create_audio_modification(
        &mut self,
        id: AudioModificationId,
        source: AudioSourceId,
        properties: &AudioModificationProperties<'_>,
    ) {
        let call = Call::CreateAudioModification {
            id,
            source,
            properties: properties.clone(),
        };
        self.send("create an audio modification", NUMBER, call);
    }

    /// `cloneAudioModification`: a new modification starting from `from`'s state.
    pub fn clone_modification(
        &mut self,
        from: AudioModificationId,
        id: AudioModificationId,
        properties: &AudioModificationProperties<'_>,
    ) {
        let call = Call::CloneModification {
            from,
            id,
            properties: properties.clone(),
        };
        self.send("clone an audio modification", NUMBER, call);
    }

    /// `updateAudioModificationProperties`.
    pub fn update_audio_modification(
        &mut self,
        id: AudioModificationId,
        properties: &AudioModificationProperties<'_>,
    ) {
        let call = Call::UpdateAudioModification {
            id,
            properties: properties.clone(),
        };
        self.send("update an audio modification", NUMBER, call);
    }

    /// `deactivateAudioModificationForUndoHistory`.
    pub fn set_audio_modification_deactivated(
        &mut self,
        id: AudioModificationId,
        deactivated: bool,
    ) {
        let call = Call::SetAudioModificationDeactivated { id, deactivated };
        self.send("deactivate an audio modification", NUMBER, call);
    }

    /// `destroyAudioModification`.
    pub fn destroy_audio_modification(&mut self, id: AudioModificationId) {
        let call = Call::DestroyAudioModification(id);
        self.send("destroy an audio modification", NUMBER, call);
    }

    /// `createPlaybackRegion` of `modification`.
    pub fn create_playback_region(
        &mut self,
        id: PlaybackRegionId,
        modification: AudioModificationId,
        properties: &PlaybackRegionProperties<'_>,
    ) {
        let cell = lock(&self.document.mailbox).regions.create(id);
        let call = Call::CreatePlaybackRegion {
            id,
            modification,
            properties: properties.clone(),
            cell,
        };
        if !self.send("create a playback region", REGION, call) {
            lock(&self.document.mailbox).regions.remove(cell);
        }
    }

    /// `updatePlaybackRegionProperties`.
    pub fn update_playback_region(
        &mut self,
        id: PlaybackRegionId,
        properties: &PlaybackRegionProperties<'_>,
    ) {
        let call = Call::UpdatePlaybackRegion {
            id,
            properties: properties.clone(),
        };
        self.send("update a playback region", REGION, call);
    }

    /// `destroyPlaybackRegion`.
    pub fn destroy_playback_region(&mut self, id: PlaybackRegionId) {
        let call = Call::DestroyPlaybackRegion(id);
        self.send("destroy a playback region", NUMBER, call);
    }

    /// `restoreObjectsFromArchive` of the bytes `archive`, which go with the message. An archive too long for a message
    /// is refused, by name, before anything is sent: it is the error of this place.
    pub fn restore(
        &mut self,
        archive: &[u8],
        archive_id: PersistentId<'_>,
        filter: Option<&RestoreFilter>,
    ) {
        let call = Call::Restore {
            archive: Cow::Borrowed(archive),
            archive_id,
            filter: filter.cloned(),
        };
        self.send("restore from the archive", NUMBER, call);
    }

    /// `requestProcessingAlgorithmForAudioSource`.
    pub fn request_algorithm(&mut self, source: AudioSourceId, index: AlgorithmIndex) {
        let call = Call::RequestAlgorithm { source, index };
        self.send("request a processing algorithm", NUMBER, call);
    }

    /// `endEditing`, then `notifyModelUpdates`. The answer comes after what the plugin told in them.
    pub fn finish(mut self) -> Reply<EditOutcome, Error> {
        const CALL: &str = "end editing";
        self.ended = true;
        let unsent = std::mem::take(&mut self.unsent);
        let document = &*self.document;
        let link = Arc::downgrade(&document.connection);
        let ask = Ask::End {
            cycle: self.cycle,
            finish: true,
        };
        request_with(
            &document.connection,
            document.id,
            CALL,
            NUMBER,
            &ask,
            move |answer| {
                let _ = link.upgrade().ok_or_else(|| dropped(CALL))?;
                let Answer::Outcome(errors) = answer? else {
                    return Err(another(CALL));
                };
                let mut errors: Vec<_> = unsent.into_iter().chain(errors).collect();
                errors.sort_by_key(|&(place, _)| place);
                Ok(EditOutcome::new(errors))
            },
        )
    }
}

impl Drop for Edit<'_> {
    fn drop(&mut self) {
        if self.ended {
            return;
        }
        let unsent = std::mem::take(&mut self.unsent);
        lock(&self.document.mailbox).unsent(self.cycle, unsent);
        // A server that has ended has no cycle to end.
        let _ = tell(
            &self.document.connection,
            self.document.id,
            "end editing",
            NUMBER,
            &Ask::End {
                cycle: self.cycle,
                finish: false,
            },
        );
    }
}

impl fmt::Debug for Edit<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Edit").finish_non_exhaustive()
    }
}
