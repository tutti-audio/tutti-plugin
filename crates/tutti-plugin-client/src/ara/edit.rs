use std::borrow::Cow;
use std::fmt;
use std::sync::Arc;

use tutti_ara::{
    AlgorithmIndex, AudioModificationId, AudioModificationProperties, AudioSourceId,
    AudioSourceProperties, ContentUpdateFlags, DocumentProperties, Error, HostContentSubject,
    ModificationTime, MusicalContextId, MusicalContextProperties, PersistentId, PlaybackRegionId,
    PlaybackRegionProperties, PlaybackTime, RegionSequenceId, RegionSequenceProperties,
    RestoreFilter, TimeRange,
};

use super::factory::dropped;
use super::{DocumentController, NUMBER, RANGE, REGION, another, content, request_with, tell};
use crate::Reply;
use tutti_plugin_wire::ara::{Answer, Ask, Call, SongContent};

/// Which changes of an [`Edit`] failed.
#[derive(Debug, Default)]
#[non_exhaustive]
pub struct EditOutcome {
    /// The errors, each with the number of the call, counted from 0.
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

    /// Returns whether every change succeeded.
    #[must_use]
    pub fn is_ok(&self) -> bool {
        self.errors.is_empty()
    }
}

/// A set of changes to a document. Call [`finish`](Self::finish) at the end.
///
/// It works like `tutti_ara::Edit`, but the changes do not return a `Result`, because the server
/// has not answered yet. You get all errors from `finish`. If a change fails, those after it are
/// still made.
///
/// If you drop it instead, the changes are kept and the errors are in
/// [`take_notices`](DocumentController::take_notices).
///
/// You can also use the renderers and the editor view of a connected plugin during an edit.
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
            Ask::Begin { cycle },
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
            document.mailbox.lock().destroying(object);
        }
        let ask = Ask::Edit {
            cycle: self.cycle,
            place,
            call,
        };
        match tell(&document.connection, document.id, name, rule, ask) {
            Ok(()) => true,
            Err(error) => {
                self.unsent.push((place, error));
                false
            }
        }
    }

    /// What the app knows of `subject` now.
    fn content(&self, subject: HostContentSubject) -> Option<SongContent> {
        let (content, panicked) = content::read(&self.document.services, subject);
        self.document.mailbox.lock().panics += panicked;
        content
    }

    /// Changes the document's properties (`updateDocumentProperties`).
    ///
    /// # Examples
    ///
    /// Rename the song:
    ///
    /// ```no_run
    /// use std::time::Duration;
    ///
    /// use tutti_plugin_client::ara::DocumentController;
    /// use tutti_plugin_client::tutti_ara::DocumentProperties;
    ///
    /// fn rename(document: &mut DocumentController) -> Result<(), Box<dyn std::error::Error>> {
    ///     let mut edit = document.edit();
    ///     edit.update_document(&DocumentProperties::new().with_name("new name"));
    ///     edit.finish().recv_timeout(Duration::from_secs(10))?;
    ///     Ok(())
    /// }
    /// ```
    pub fn update_document(&mut self, properties: &DocumentProperties<'_>) {
        let call = Call::UpdateDocument(properties.clone());
        self.send("update the document", NUMBER, call);
    }

    /// Creates a musical context (`createMusicalContext`).
    pub fn create_musical_context(
        &mut self,
        id: MusicalContextId,
        properties: &MusicalContextProperties<'_>,
    ) {
        let call = Call::CreateMusicalContext {
            id,
            properties: properties.clone(),
            content: self.content(HostContentSubject::MusicalContext(id)),
        };
        self.send("create a musical context", NUMBER, call);
    }

    /// Changes a musical context's properties (`updateMusicalContextProperties`).
    pub fn update_musical_context(
        &mut self,
        id: MusicalContextId,
        properties: &MusicalContextProperties<'_>,
    ) {
        let call = Call::UpdateMusicalContext {
            id,
            properties: properties.clone(),
            content: self.content(HostContentSubject::MusicalContext(id)),
        };
        self.send("update a musical context", NUMBER, call);
    }

    /// Says that a musical context's content, such as its tempo or chords, changed
    /// (`updateMusicalContextContent`).
    ///
    /// `range` is where it changed; `None` is everywhere.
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
            content: self.content(HostContentSubject::MusicalContext(id)),
        };
        self.send("update a musical context's content", RANGE, call);
    }

    /// Removes a musical context (`destroyMusicalContext`).
    ///
    /// See the [module's example](crate::ara#examples).
    pub fn destroy_musical_context(&mut self, id: MusicalContextId) {
        let call = Call::DestroyMusicalContext(id);
        self.send("destroy a musical context", NUMBER, call);
    }

    /// Creates a region sequence, such as a track (`createRegionSequence`).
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

    /// Changes a region sequence's properties (`updateRegionSequenceProperties`).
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

    /// Removes a region sequence (`destroyRegionSequence`).
    ///
    /// See the [module's example](crate::ara#examples).
    pub fn destroy_region_sequence(&mut self, id: RegionSequenceId) {
        let call = Call::DestroyRegionSequence(id);
        self.send("destroy a region sequence", NUMBER, call);
    }

    /// Creates an audio source, such as a recording (`createAudioSource`).
    pub fn create_audio_source(
        &mut self,
        id: AudioSourceId,
        properties: &AudioSourceProperties<'_>,
    ) {
        let call = Call::CreateAudioSource {
            id,
            properties: properties.clone(),
            content: self.content(HostContentSubject::AudioSource(id)),
        };
        self.send("create an audio source", NUMBER, call);
    }

    /// Changes an audio source's properties (`updateAudioSourceProperties`).
    pub fn update_audio_source(
        &mut self,
        id: AudioSourceId,
        properties: &AudioSourceProperties<'_>,
    ) {
        let call = Call::UpdateAudioSource {
            id,
            properties: properties.clone(),
            content: self.content(HostContentSubject::AudioSource(id)),
        };
        self.send("update an audio source", NUMBER, call);
    }

    /// Says that an audio source's content changed (`updateAudioSourceContent`).
    ///
    /// `range` is where it changed; `None` is everywhere.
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
            content: self.content(HostContentSubject::AudioSource(id)),
        };
        self.send("update an audio source's content", RANGE, call);
    }

    /// Switches off an audio source that only your undo history still needs, or switches it on
    /// again (`deactivateAudioSourceForUndoHistory`).
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use tutti_plugin_client::ara::Edit;
    /// use tutti_plugin_client::tutti_ara::AudioSourceId;
    ///
    /// /// The user deleted the recording; undo can bring it back.
    /// fn delete(edit: &mut Edit<'_>, source: AudioSourceId) {
    ///     edit.set_audio_source_deactivated(source, true);
    /// }
    /// ```
    pub fn set_audio_source_deactivated(&mut self, id: AudioSourceId, deactivated: bool) {
        let call = Call::SetAudioSourceDeactivated { id, deactivated };
        self.send("deactivate an audio source", NUMBER, call);
    }

    /// Removes an audio source (`destroyAudioSource`).
    ///
    /// See the [module's example](crate::ara#examples).
    pub fn destroy_audio_source(&mut self, id: AudioSourceId) {
        let call = Call::DestroyAudioSource(id);
        self.send("destroy an audio source", NUMBER, call);
    }

    /// Creates a modification of `source`: a set of the plugin's edits to it
    /// (`createAudioModification`).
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

    /// Creates a modification that starts as a copy of `from` (`cloneAudioModification`).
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

    /// Changes a modification's properties (`updateAudioModificationProperties`).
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

    /// Switches off a modification that only your undo history still needs, or switches it on again
    /// (`deactivateAudioModificationForUndoHistory`).
    pub fn set_audio_modification_deactivated(
        &mut self,
        id: AudioModificationId,
        deactivated: bool,
    ) {
        let call = Call::SetAudioModificationDeactivated { id, deactivated };
        self.send("deactivate an audio modification", NUMBER, call);
    }

    /// Removes a modification (`destroyAudioModification`).
    ///
    /// See the [module's example](crate::ara#examples).
    pub fn destroy_audio_modification(&mut self, id: AudioModificationId) {
        let call = Call::DestroyAudioModification(id);
        self.send("destroy an audio modification", NUMBER, call);
    }

    /// Creates a playback region: a part of `modification` that plays at some place in the song
    /// (`createPlaybackRegion`).
    pub fn create_playback_region(
        &mut self,
        id: PlaybackRegionId,
        modification: AudioModificationId,
        properties: &PlaybackRegionProperties<'_>,
    ) {
        let cell = self.document.mailbox.lock().regions.create(id);
        let call = Call::CreatePlaybackRegion {
            id,
            modification,
            properties: properties.clone(),
            cell,
        };
        if !self.send("create a playback region", REGION, call) {
            self.document.mailbox.lock().regions.remove(cell);
        }
    }

    /// Changes a playback region's properties (`updatePlaybackRegionProperties`).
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

    /// Removes a playback region (`destroyPlaybackRegion`).
    ///
    /// See the [module's example](crate::ara#examples).
    pub fn destroy_playback_region(&mut self, id: PlaybackRegionId) {
        let call = Call::DestroyPlaybackRegion(id);
        self.send("destroy a playback region", NUMBER, call);
    }

    /// Restores objects from data that [`DocumentController::store`] or
    /// [`DocumentController::store_audio_file_chunk`] returned (`restoreObjectsFromArchive`).
    ///
    /// If the data is too large to send between the processes, nothing is sent, and
    /// [`Edit::finish`] lists the error like any other.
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

    /// Asks the plugin to use another algorithm for an audio source
    /// (`requestProcessingAlgorithmForAudioSource`).
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use std::time::Duration;
    ///
    /// use tutti_plugin_client::ara::DocumentController;
    /// use tutti_plugin_client::tutti_ara::AudioSourceId;
    ///
    /// // Use the last algorithm the plugin offers.
    /// fn choose(document: &mut DocumentController, source: AudioSourceId) -> Result<(), Box<dyn std::error::Error>> {
    ///     let timeout = Duration::from_secs(10);
    ///     let algorithms = document.processing_algorithms().recv_timeout(timeout)?;
    ///     if let Some(Ok((index, _))) = algorithms.last() {
    ///         let mut edit = document.edit();
    ///         edit.request_algorithm(source, *index);
    ///         edit.finish().recv_timeout(timeout)?;
    ///     }
    ///     Ok(())
    /// }
    /// ```
    pub fn request_algorithm(&mut self, source: AudioSourceId, index: AlgorithmIndex) {
        let call = Call::RequestAlgorithm { source, index };
        self.send("request a processing algorithm", NUMBER, call);
    }

    /// Ends the edit (`endEditing`) and returns which changes failed.
    ///
    /// It also does what [`DocumentController::notify_model_updates`] does, and that news arrives
    /// before the reply.
    ///
    /// See the [module's example](crate::ara#examples).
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
            ask,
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
        self.document.mailbox.lock().unsent(self.cycle, unsent);
        // A server that has ended has no cycle to end.
        let _ = tell(
            &self.document.connection,
            self.document.id,
            "end editing",
            NUMBER,
            Ask::End {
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
