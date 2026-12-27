//! One document of this server: its edit cycle, the times of its regions and the calls made of its
//! controller.

use std::collections::HashMap;
use std::io::Cursor;
use std::sync::Arc;

use tutti_ara::{
    AudioSourceId, BarSignature, Chord, ContentEvent, ContentGrade, ContentTarget, ContentTypeId,
    Counts, DocumentController, Edit, Error, Event, HeadTail, HeadTailTimes, HostContentEvent,
    Initialized, KeySignature, ModelUpdate, Note, PlaybackRegionId, StoreFilter, TempoEntry,
    TimeRange, Tuning,
};
use tutti_plugin_wire::ara::{Answer, Asserts, Call, Notify, Object};
use tutti_units::Seconds;

use super::invalid;
use super::services::{Songs, Subject};
use crate::audio::AudioSignals;

pub(super) struct Document {
    pub(super) controller: DocumentController,
    /// The initialization it was made by, whose asserts it reports.
    pub(super) initialized: Initialized,
    pub(super) songs: Songs,
    /// Raised by a playback request.
    pub(super) news: Arc<AudioSignals>,
    /// The open cycle.
    pub(super) cycle: Option<Cycle>,
    /// The last cycle that did not open, and why.
    pub(super) refused: Option<(u64, Error)>,
    /// The regions whose head and tail time the client keeps.
    pub(super) times: HashMap<PlaybackRegionId, Timed>,
    /// A cycle has ended since every region was last asked.
    pub(super) ask_all: bool,
    /// What was last said.
    pub(super) counts: Counts,
    pub(super) asserts: Asserts,
}

/// One region's head and tail time.
pub(super) struct Timed {
    /// The client's number for the region.
    cell: u64,
    times: HeadTailTimes,
    /// What the client was last told.
    told: Option<Option<HeadTail>>,
}

pub(super) struct Cycle {
    number: u64,
    /// The calls that failed, by their places.
    errors: Vec<(u32, Error)>,
}

pub(super) fn asserts(initialized: &Initialized) -> Asserts {
    Asserts {
        counts: initialized.assertions(),
        failed: initialized.failed_assertion(),
        first: initialized.first_assertion(),
    }
}

impl Document {
    pub(super) fn store(&mut self, filter: Option<&StoreFilter>) -> Result<Answer, Error> {
        self.controller.notify_model_updates()?;
        let mut archive = Cursor::new(Vec::new());
        let info = self.controller.store(&mut archive, filter)?;
        Ok(Answer::Stored(info, archive.into_inner()))
    }

    pub(super) fn store_chunk(&mut self, source: AudioSourceId) -> Result<Answer, Error> {
        let mut chunk = Cursor::new(Vec::new());
        self.controller
            .store_audio_file_chunk(&mut chunk, source)
            .map(|info| Answer::Chunk(info, chunk.into_inner()))
    }

    pub(super) fn analysis_incomplete(
        &self,
        source: AudioSourceId,
        content: ContentTypeId,
    ) -> Result<Answer, Error> {
        let controller = &self.controller;
        match content {
            ContentTypeId::Notes => controller.analysis_incomplete::<Note>(source),
            ContentTypeId::TempoEntries => controller.analysis_incomplete::<TempoEntry>(source),
            ContentTypeId::BarSignatures => controller.analysis_incomplete::<BarSignature>(source),
            ContentTypeId::StaticTuning => controller.analysis_incomplete::<Tuning>(source),
            ContentTypeId::KeySignatures => controller.analysis_incomplete::<KeySignature>(source),
            ContentTypeId::SheetChords => controller.analysis_incomplete::<Chord>(source),
            _ => Err(invalid("a content type this server does not know")),
        }
        .map(Answer::Flag)
    }

    pub(super) fn begin(&mut self, number: u64) {
        match self.controller.edit() {
            Ok(edit) => {
                edit.suspend();
                self.cycle = Some(Cycle {
                    number,
                    errors: Vec::new(),
                });
            }
            Err(error) => self.refused = Some((number, error)),
        }
    }

    /// Makes one call of the cycle `number`, if that is the open one; what the client is to hear of
    /// it now.
    pub(super) fn edit(&mut self, number: u64, place: u32, call: Call<'_>) -> Option<Notify> {
        let destroys = call.destroys();
        let creates = match &call {
            Call::CreatePlaybackRegion { id, cell, .. } => Some((*id, *cell)),
            _ => None,
        };
        let songs = Arc::clone(&self.songs);
        let made = match self.cycle.as_mut() {
            Some(cycle) if cycle.number == number => {
                let made = self
                    .controller
                    .resume_edit()
                    .ok_or_else(|| invalid("no edit cycle is open"))
                    .and_then(|mut edit| {
                        let made = apply(&mut edit, &songs, call);
                        edit.suspend();
                        made
                    });
                made.map_err(|error| cycle.errors.push((place, error)))
                    .is_ok()
            }
            // The cycle did not open, which its end says.
            _ => false,
        };
        if let Some((id, cell)) = creates {
            if !made {
                return Some(Notify::Refused { cell });
            }
            // A plugin without the call has no handle, and the client's answers nothing.
            if let Ok(times) = self.controller.head_tail_times(id) {
                let timed = Timed {
                    cell,
                    times,
                    told: None,
                };
                self.times.insert(id, timed);
            }
        }
        if made && let Some(Object::Region(id)) = destroys {
            self.times.remove(&id);
        }
        destroys.map(|object| Notify::Destroyed {
            object,
            destroyed: made,
        })
    }

    /// Asks the plugin for the head and tail time of every region after a cycle, else of those
    /// `events` report changed; what differs from what the client has.
    pub(super) fn ask_times(&mut self, events: &[Event]) -> impl Iterator<Item = Notify> + use<> {
        let mut told = Vec::new();
        let mut ask = |timed: &mut Timed| {
            let value = timed.times.get();
            if timed.told != Some(value) {
                timed.told = Some(value);
                told.push(Notify::HeadTail {
                    cell: timed.cell,
                    value,
                });
            }
        };
        if std::mem::take(&mut self.ask_all) {
            self.times.values_mut().for_each(ask);
        } else {
            for event in events {
                if let Event::ModelUpdate(ModelUpdate::PlaybackRegion { id, .. }) = event
                    && let Some(timed) = self.times.get_mut(id)
                {
                    ask(timed);
                }
            }
        }
        told.into_iter()
    }

    /// Ends the cycle `number`, with `notifyModelUpdates` for `finish`; the calls of it that
    /// failed.
    pub(super) fn end(&mut self, number: u64, finish: bool) -> Result<Vec<(u32, Error)>, Error> {
        if let Some(cycle) = self.cycle.take_if(|cycle| cycle.number == number) {
            self.ask_all = true;
            if let Some(edit) = self.controller.resume_edit() {
                if finish {
                    edit.finish();
                } else {
                    drop(edit);
                }
            }
            return Ok(cycle.errors);
        }
        match self.refused.take_if(|(of, _)| *of == number) {
            Some((_, error)) => Err(error),
            None => Err(invalid("end editing: no such cycle is open")),
        }
    }
}

fn apply(edit: &mut Edit<'_>, songs: &Songs, call: Call<'_>) -> Result<(), Error> {
    // Before the call, inside which the plugin may ask.
    let keep = |content: Option<tutti_plugin_wire::ara::SongContent>| {
        if let Some(content) = content
            && let Some(subject) = Subject::of(content.subject)
        {
            songs.lock().insert(subject, content.types);
        }
    };
    match call {
        Call::UpdateDocument(properties) => edit.update_document(&properties),
        Call::CreateMusicalContext {
            id,
            properties,
            content,
        } => {
            keep(content);
            edit.create_musical_context(id, &properties)
        }
        Call::UpdateMusicalContext {
            id,
            properties,
            content,
        } => {
            keep(content);
            edit.update_musical_context(id, &properties)
        }
        Call::MusicalContextContentChanged {
            id,
            range,
            remains_unchanged,
            content,
        } => {
            keep(content);
            edit.musical_context_content_changed(id, range, remains_unchanged)
        }
        Call::DestroyMusicalContext(id) => {
            edit.destroy_musical_context(id)?;
            songs.lock().remove(&Subject::Context(id));
            Ok(())
        }
        Call::CreateRegionSequence { id, properties } => {
            edit.create_region_sequence(id, &properties)
        }
        Call::UpdateRegionSequence { id, properties } => {
            edit.update_region_sequence(id, &properties)
        }
        Call::DestroyRegionSequence(id) => edit.destroy_region_sequence(id),
        Call::CreateAudioSource {
            id,
            properties,
            content,
        } => {
            keep(content);
            edit.create_audio_source(id, &properties)
        }
        Call::UpdateAudioSource {
            id,
            properties,
            content,
        } => {
            keep(content);
            edit.update_audio_source(id, &properties)
        }
        Call::AudioSourceContentChanged {
            id,
            range,
            remains_unchanged,
            content,
        } => {
            keep(content);
            edit.audio_source_content_changed(id, range, remains_unchanged)
        }
        Call::SetAudioSourceDeactivated { id, deactivated } => {
            edit.set_audio_source_deactivated(id, deactivated)
        }
        Call::DestroyAudioSource(id) => {
            edit.destroy_audio_source(id)?;
            songs.lock().remove(&Subject::Source(id));
            Ok(())
        }
        Call::CreateAudioModification {
            id,
            source,
            properties,
        } => edit.create_audio_modification(id, source, &properties),
        Call::CloneModification {
            from,
            id,
            properties,
        } => edit.clone_modification(from, id, &properties),
        Call::UpdateAudioModification { id, properties } => {
            edit.update_audio_modification(id, &properties)
        }
        Call::SetAudioModificationDeactivated { id, deactivated } => {
            edit.set_audio_modification_deactivated(id, deactivated)
        }
        Call::DestroyAudioModification(id) => edit.destroy_audio_modification(id),
        Call::CreatePlaybackRegion {
            id,
            modification,
            properties,
            cell: _,
        } => edit.create_playback_region(id, modification, &properties),
        Call::UpdatePlaybackRegion { id, properties } => {
            edit.update_playback_region(id, &properties)
        }
        Call::DestroyPlaybackRegion(id) => edit.destroy_playback_region(id),
        Call::Restore {
            archive,
            archive_id,
            filter,
        } => edit.restore(Cursor::new(&archive[..]), archive_id, filter.as_ref()),
        Call::RequestAlgorithm { source, index } => edit.request_algorithm(source, index),
    }
}

pub(super) type Found = Option<(ContentGrade, Vec<Result<HostContentEvent, Error>>)>;

pub(super) fn content_of(
    controller: &mut DocumentController,
    object: Object,
    content: ContentTypeId,
    range: Option<(Seconds, Seconds)>,
) -> Result<Found, Error> {
    match object {
        Object::Source(id) => content_for(controller, id, content, range),
        Object::Modification(id) => content_for(controller, id, content, range),
        Object::Region(id) => content_for(controller, id, content, range),
    }
}

fn content_for<T: ContentTarget>(
    controller: &mut DocumentController,
    target: T,
    content: ContentTypeId,
    range: Option<(Seconds, Seconds)>,
) -> Result<Found, Error> {
    let range = range.map(|(start, duration)| TimeRange::new(start, duration));
    let c = controller;
    match content {
        ContentTypeId::Notes => events(c, target, range, HostContentEvent::Note),
        ContentTypeId::TempoEntries => events(c, target, range, HostContentEvent::Tempo),
        ContentTypeId::BarSignatures => events(c, target, range, HostContentEvent::Bar),
        ContentTypeId::StaticTuning => events(c, target, range, HostContentEvent::Tuning),
        ContentTypeId::KeySignatures => events(c, target, range, HostContentEvent::Key),
        ContentTypeId::SheetChords => events(c, target, range, HostContentEvent::Chord),
        _ => Err(invalid("a content type this server does not know")),
    }
}

fn events<E: ContentEvent, T: ContentTarget>(
    controller: &mut DocumentController,
    target: T,
    range: Option<TimeRange<T::Domain>>,
    wrap: fn(E) -> HostContentEvent,
) -> Result<Found, Error> {
    let Some(available) = controller.content::<E, T>(target)? else {
        return Ok(None);
    };
    let events = controller
        .content_reader(available, range)?
        .map(|event| event.map(wrap))
        .collect();
    Ok(Some((available.grade(), events)))
}
