//! The ARA objects of this server, all on the main thread: the server runs `tutti-ara`'s own, and answers the plugin's
//! questions itself, from what the client sent ahead.
//!
//! Every request here is taken by the main loop's pass alone, so no call of ARA's runs under a plugin's frames, also
//! not under a licensing dialog's loop. What a document has to say after a request is sent ahead of its answer.

use std::collections::HashMap;
use std::io::Cursor;
use std::sync::Arc;

use tutti_ara::{
    AssertMode, AudioSourceId, BarSignature, Chord, ContentAccess, ContentEvent, ContentGrade,
    ContentTarget, ContentTypeId, Counts, DocumentController, DocumentProperties, Edit, Error,
    ErrorKind, Event, ExtensionInstance, Factory, Generation, HeadTail, HeadTailTimes,
    HostContentEvent, HostContentRequest, HostContentSource, HostContentSubject, HostServices,
    Initialized, KeySignature, ModelUpdate, MusicalContextId, Note, PlaybackRegionId,
    RegionSequenceId, ServiceFacts, StoreFilter, TempoEntry, TimeRange, Tuning, ViewSelection,
};
use tutti_ipc_channel::OwnedHandle;
use tutti_plugin_host::Plugin;
use tutti_plugin_types::InstanceId;
use tutti_plugin_wire as wire;
use tutti_plugin_wire::Message;
use tutti_plugin_wire::ara::{Answer, Ask, Asserts, Call, Notify, Object, Renderer, TypeContent};
use tutti_rt_lock::Mutex;
use tutti_units::Seconds;

use crate::audio::Signal;
use crate::plugins::{Plugins, State};

mod samples;

pub(crate) use samples::Ends;

/// What of ARA a plugin has: its bind. A field of the instance after the plugin, so that the plugin goes first.
pub(crate) type Extension = Option<ExtensionInstance>;

/// The objects that are no plugin's, by the client's numbers.
#[derive(Default)]
pub(crate) struct Ara {
    factories: HashMap<InstanceId, Factory>,
    initialized: HashMap<InstanceId, Initialized>,
    documents: HashMap<InstanceId, Document>,
    ends: Ends,
}

impl Ara {
    /// What ends the waits for the client's audio.
    pub(crate) fn ends(&self) -> Ends {
        self.ends.clone()
    }
}

struct Document {
    controller: DocumentController,
    /// The initialization it was made by, whose asserts it reports.
    initialized: Initialized,
    songs: Songs,
    /// Raised by a playback request.
    news: Arc<Signal>,
    /// The open cycle.
    cycle: Option<Cycle>,
    /// The last cycle that did not open, and why.
    refused: Option<(u64, Error)>,
    /// The regions whose head and tail time the client keeps.
    times: HashMap<PlaybackRegionId, Timed>,
    /// A cycle has ended since every region was last asked.
    ask_all: bool,
    /// What was last said.
    counts: Counts,
    asserts: Asserts,
}

/// One region's head and tail time.
struct Timed {
    /// The client's number for the region.
    cell: u64,
    times: HeadTailTimes,
    /// What the client was last told.
    told: Option<Option<HeadTail>>,
}

struct Cycle {
    number: u64,
    /// The calls that failed, by their places.
    errors: Vec<(u32, Error)>,
}

/// What the client last sent of each subject.
type Songs = Arc<Mutex<HashMap<Subject, Vec<TypeContent>>>>;

/// A [`HostContentSubject`] as a key.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Subject {
    Context(MusicalContextId),
    Source(AudioSourceId),
}

impl Subject {
    fn of(subject: HostContentSubject) -> Option<Subject> {
        match subject {
            HostContentSubject::MusicalContext(id) => Some(Subject::Context(id)),
            HostContentSubject::AudioSource(id) => Some(Subject::Source(id)),
            _ => None,
        }
    }
}

/// The plugin's content access.
struct SongAccess(Songs);

impl ContentAccess for SongAccess {
    fn grade(
        &mut self,
        subject: HostContentSubject,
        content: ContentTypeId,
    ) -> Option<ContentGrade> {
        let songs = self.0.lock();
        let of = songs.get(&Subject::of(subject)?)?;
        of.iter().find(|of| of.content == content)?.grade
    }

    /// All of the events, whatever the range: the header allows more than was asked.
    fn reader(
        &mut self,
        request: HostContentRequest,
        content: ContentTypeId,
    ) -> Option<Box<dyn HostContentSource>> {
        let subject = match request {
            HostContentRequest::MusicalContext { id, .. } => Subject::Context(id),
            HostContentRequest::AudioSource { id, .. } => Subject::Source(id),
            _ => return None,
        };
        let songs = self.0.lock();
        let of = songs
            .get(&subject)?
            .iter()
            .find(|of| of.content == content)?;
        let events = of.events.clone()?;
        Some(Box::new(Events(events)))
    }
}

struct Events(Vec<Option<HostContentEvent>>);

impl HostContentSource for Events {
    fn len(&self) -> usize {
        self.0.len()
    }

    fn event(&mut self, index: usize) -> Option<HostContentEvent> {
        self.0.get(index).cloned().flatten()
    }
}

fn gone(what: &str) -> Error {
    Error::new(ErrorKind::Gone, format!("ARA: the {what} is closed"))
}

fn invalid(what: &'static str) -> Error {
    Error::new(ErrorKind::InvalidInput, what)
}

impl Plugins {
    /// Takes one ARA request about `target`.
    pub(super) fn ara_request(
        &mut self,
        target: InstanceId,
        call: u64,
        ask: Ask<'_>,
        handles: Vec<OwnedHandle>,
    ) -> bool {
        let answer = self.ara_answer(target, ask, handles);
        // What the request told, of a plugin and of the documents, before its answer.
        self.notices(target);
        self.ara_report();
        if let Some(answer) = answer {
            self.send("ara", call, target, Ok(wire::Answer::Ara(answer)));
        }
        true
    }

    /// Reads what the documents whose plugins raised their wake have to say; true when there was one.
    pub(super) fn ara_attend(&mut self) -> bool {
        let raised = self
            .ara
            .documents
            .values()
            .fold(false, |raised, document| document.news.take() | raised);
        if raised {
            self.ara_report();
        }
        raised
    }

    fn ara_report(&mut self) {
        let mut news = Vec::new();
        for (&id, document) in &mut self.ara.documents {
            // The times first: who hears of a change reads what it came to.
            let events: Vec<Event> = document.controller.events().collect();
            let times = document.ask_times(&events);
            news.extend(times.map(|told| (id, told)));
            news.extend(events.into_iter().map(|e| (id, Notify::Event(e))));
            let notices = document.controller.take_notices();
            if !notices.is_empty() {
                news.push((id, Notify::Notices(notices)));
            }
            let counts = document.controller.counts();
            if counts != document.counts {
                document.counts = counts;
                news.push((id, Notify::Counts(counts)));
            }
            let asserts = asserts(&document.initialized);
            if asserts != document.asserts {
                document.asserts = asserts.clone();
                news.push((id, Notify::Asserts(asserts)));
            }
        }
        for (id, news) in news {
            self.ara_tell(id, news);
        }
    }

    fn ara_tell(&mut self, document: InstanceId, news: Notify) {
        self.tell(&Message::Ara {
            target: document,
            news,
        });
    }

    /// The answer of `ask`; `None` for a request that has none.
    fn ara_answer(
        &mut self,
        target: InstanceId,
        ask: Ask<'_>,
        handles: Vec<OwnedHandle>,
    ) -> Option<Result<Answer, Error>> {
        let answer = match ask {
            Ask::Factory { factory } => self.ara_factory(target, factory),
            Ask::Initialize {
                initialized,
                generation,
                assert_mode,
            } => self.ara_initialize(target, initialized, generation, assert_mode),
            Ask::Create {
                document,
                services,
                audio,
                properties,
            } => self.ara_create(target, document, services, audio, handles, &properties),
            Ask::CloseInitialized => self.ara_close_initialized(target),
            Ask::Bind {
                document,
                known,
                assigned,
            } => self.ara_bind(target, document, known, assigned),
            Ask::Playback(renderer) => self.ara_playback(target, renderer),
            Ask::EditorRegion(renderer) => self.ara_editor_region(target, renderer),
            Ask::EditorSequence { add, id } => self.ara_editor_sequence(target, add, id),
            Ask::Selection(selection) => self.ara_selection(target, &selection),
            Ask::HideSequences(sequences) => self.ara_hide_sequences(target, &sequences),
            Ask::Release => {
                self.ara.factories.remove(&target);
                self.ara.initialized.remove(&target);
                self.ara.documents.remove(&target);
                return None;
            }
            Ask::Unbind => {
                if let Some(instance) = self.plugins.get_mut(&target) {
                    instance.ara = None;
                }
                return None;
            }
            ask => return self.document_answer(target, ask),
        };
        Some(answer)
    }

    fn document_answer(
        &mut self,
        target: InstanceId,
        ask: Ask<'_>,
    ) -> Option<Result<Answer, Error>> {
        let Some(document) = self.ara.documents.get_mut(&target) else {
            // A request with no answer finds nothing to do.
            return match ask {
                Ask::Begin { .. }
                | Ask::Edit { .. }
                | Ask::NotifyModelUpdates
                | Ask::End { finish: false, .. } => None,
                _ => Some(Err(gone("document"))),
            };
        };
        let answer = match ask {
            Ask::Begin { cycle } => {
                document.begin(cycle);
                return None;
            }
            Ask::Edit { cycle, place, call } => {
                if let Some(told) = document.edit(cycle, place, call) {
                    self.ara_tell(target, told);
                }
                return None;
            }
            Ask::End { cycle, finish } => match (document.end(cycle, finish), finish) {
                (errors, true) => errors.map(Answer::Outcome),
                (errors, false) => {
                    let errors = errors.unwrap_or_else(|error| vec![(0, error)]);
                    self.ara_tell(target, Notify::Dropped { cycle, errors });
                    return None;
                }
            },
            Ask::NotifyModelUpdates => {
                // Refused inside a cycle, where the app cannot ask.
                let _ = document.controller.notify_model_updates();
                return None;
            }
            Ask::Store { filter } => document.store(filter.as_ref()),
            Ask::StoreChunk { source } => document.store_chunk(source),
            Ask::Content {
                object,
                content,
                range,
            } => content_of(&mut document.controller, object, content, range).map(Answer::Content),
            Ask::AnalysisIncomplete { source, content } => {
                document.analysis_incomplete(source, content)
            }
            Ask::PreservesSourceSignal { modification } => document
                .controller
                .preserves_source_signal(modification)
                .map(Answer::Flag),
            Ask::RequestAnalysis { source, types } => document
                .controller
                .request_analysis(source, &types)
                .map(|()| Answer::Done),
            Ask::Algorithms => document
                .controller
                .processing_algorithms()
                .map(|algorithms| Answer::Algorithms(algorithms.collect())),
            Ask::AlgorithmFor { source } => document
                .controller
                .algorithm_for(source)
                .map(Answer::Algorithm),
            Ask::Licensed {
                analysis,
                transformations,
                activate,
            } => if activate {
                document
                    .controller
                    .is_licensed_with_activation(&analysis, transformations)
            } else {
                document.controller.is_licensed(&analysis, transformations)
            }
            .map(Answer::Flag),
            Ask::SamplesAccess { source, enable } => if enable {
                document.controller.enable_samples_access(source)
            } else {
                // The call returns when the reads of the source have.
                document.controller.disable_samples_access(source)
            }
            .map(|()| Answer::Done),
            Ask::Close => self.ara_close_document(target),
            _ => Err(invalid("not a request of a document's")),
        };
        Some(answer)
    }

    /// The inactive plugin `id` and what it has of ARA.
    fn ara_inactive(&mut self, id: InstanceId) -> Result<(&mut Plugin, &mut Extension), Error> {
        let instance = self.plugins.get_mut(&id).ok_or_else(|| gone("plugin"))?;
        match &mut instance.state {
            State::Inactive(plugin) => Ok((plugin, &mut instance.ara)),
            State::Active(_) => Err(invalid("the plugin is active")),
        }
    }

    fn ara_bound(&mut self, id: InstanceId) -> Result<&mut ExtensionInstance, Error> {
        self.plugins
            .get_mut(&id)
            .and_then(|instance| instance.ara.as_mut())
            .ok_or_else(|| gone("plugin"))
    }

    fn ara_initialize(
        &mut self,
        factory: InstanceId,
        initialized: InstanceId,
        generation: Generation,
        assert_mode: AssertMode,
    ) -> Result<Answer, Error> {
        let factory = self
            .ara
            .factories
            .get(&factory)
            .cloned()
            .ok_or_else(|| gone("factory"))?;
        let made = factory.initialize(self.main, generation, assert_mode)?;
        let answer = Answer::Initialized {
            generation: made.generation(),
            asserts: asserts(&made),
        };
        self.ara.initialized.insert(initialized, made);
        Ok(answer)
    }

    /// Creates the document `document` of the initialization `initialized`, over `audio` exchanges from `handles`.
    fn ara_create(
        &mut self,
        initialized: InstanceId,
        document: InstanceId,
        services: ServiceFacts,
        audio: u32,
        handles: Vec<OwnedHandle>,
        properties: &DocumentProperties<'_>,
    ) -> Result<Answer, Error> {
        let initialized = self
            .ara
            .initialized
            .get(&initialized)
            .cloned()
            .ok_or_else(|| gone("initialization"))?;
        let songs = Songs::default();
        let news = Arc::new(Signal::new(self.waker.clone()));
        let audio = samples::open(audio, handles, &self.ara.ends)?;
        let services = services_of(services, audio, &songs, &news);
        let controller = initialized
            .create_controller(self.main, services, properties)
            .map_err(Error::from)?;
        let made = Document {
            controller,
            asserts: asserts(&initialized),
            initialized,
            songs,
            news,
            cycle: None,
            refused: None,
            times: HashMap::new(),
            ask_all: false,
            counts: Counts::default(),
        };
        self.ara.documents.insert(document, made);
        Ok(Answer::Done)
    }

    /// Closes an initialization; one that refuses stays.
    fn ara_close_initialized(&mut self, target: InstanceId) -> Result<Answer, Error> {
        let initialized = self
            .ara
            .initialized
            .remove(&target)
            .ok_or_else(|| gone("initialization"))?;
        match initialized.close(self.main) {
            Ok(panicked) => Ok(Answer::InitializedClosed(panicked)),
            Err(refused) => {
                self.ara.initialized.insert(target, refused.into_inner());
                Ok(Answer::Done)
            }
        }
    }

    /// Closes a document; one that does not close stays.
    fn ara_close_document(&mut self, target: InstanceId) -> Result<Answer, Error> {
        let document = self
            .ara
            .documents
            .remove(&target)
            .ok_or_else(|| gone("document"))?;
        let Document {
            controller,
            initialized,
            songs,
            news,
            cycle,
            refused,
            times,
            ask_all,
            counts,
            asserts,
        } = document;
        match controller.close(self.main) {
            Ok(counts) => Ok(Answer::Closed(counts)),
            Err(failed) => {
                let (controller, error) = failed.into_parts();
                let document = Document {
                    controller,
                    initialized,
                    songs,
                    news,
                    cycle,
                    refused,
                    times,
                    ask_all,
                    counts,
                    asserts,
                };
                self.ara.documents.insert(target, document);
                Err(error)
            }
        }
    }

    fn ara_editor_region(
        &mut self,
        target: InstanceId,
        Renderer { add, region }: Renderer,
    ) -> Result<Answer, Error> {
        let bound = self.ara_bound(target)?;
        let mut editor = bound.editor_renderer().ok_or_else(no_editor_renderer)?;
        if add {
            editor.add_region(region)?;
        } else {
            editor.remove_region(region)?;
        }
        Ok(Answer::Done)
    }

    fn ara_editor_sequence(
        &mut self,
        target: InstanceId,
        add: bool,
        id: RegionSequenceId,
    ) -> Result<Answer, Error> {
        let bound = self.ara_bound(target)?;
        let mut editor = bound.editor_renderer().ok_or_else(no_editor_renderer)?;
        if add {
            editor.add_sequence(id)?;
        } else {
            editor.remove_sequence(id)?;
        }
        Ok(Answer::Done)
    }

    fn ara_selection(
        &mut self,
        target: InstanceId,
        selection: &ViewSelection,
    ) -> Result<Answer, Error> {
        let bound = self.ara_bound(target)?;
        let mut view = bound.editor_view().ok_or_else(no_editor_view)?;
        view.notify_selection(selection)?;
        Ok(Answer::Done)
    }

    fn ara_hide_sequences(
        &mut self,
        target: InstanceId,
        sequences: &[RegionSequenceId],
    ) -> Result<Answer, Error> {
        let bound = self.ara_bound(target)?;
        let mut view = bound.editor_view().ok_or_else(no_editor_view)?;
        view.notify_hide_sequences(sequences)?;
        Ok(Answer::Done)
    }

    fn ara_factory(&mut self, plugin: InstanceId, id: InstanceId) -> Result<Answer, Error> {
        let main = self.main;
        let (plugin, _) = self.ara_inactive(plugin)?;
        let Some(factory) = plugin.ara_factory(main)? else {
            return Ok(Answer::Factory(None));
        };
        let info = factory.info().clone();
        self.ara.factories.insert(id, factory);
        Ok(Answer::Factory(Some(info)))
    }

    fn ara_bind(
        &mut self,
        plugin: InstanceId,
        document: InstanceId,
        known: tutti_ara::Roles,
        assigned: tutti_ara::Roles,
    ) -> Result<Answer, Error> {
        let instance = self
            .plugins
            .get_mut(&plugin)
            .ok_or_else(|| gone("plugin"))?;
        let State::Inactive(loaded) = &mut instance.state else {
            return Err(invalid("bind a plug-in instance: the plugin is active"));
        };
        let document = self
            .ara
            .documents
            .get(&document)
            .ok_or_else(|| gone("document"))?;
        let bound = loaded.bind_ara(&document.controller, known, assigned)?;
        let assigned = bound.assigned();
        instance.ara = Some(bound);
        Ok(Answer::Bound { assigned })
    }

    fn ara_playback(&mut self, id: InstanceId, renderer: Renderer) -> Result<Answer, Error> {
        let (plugin, bound) = self.ara_inactive(id)?;
        let bound = bound.as_mut().ok_or_else(|| gone("plugin's bind"))?;
        let mut playback = plugin.ara_playback_renderer(bound)?;
        if renderer.add {
            playback.add_region(renderer.region)?;
        } else {
            playback.remove_region(renderer.region)?;
        }
        Ok(Answer::Done)
    }
}

fn no_editor_renderer() -> Error {
    invalid("the editor renderer role was not assigned to this instance")
}

fn no_editor_view() -> Error {
    invalid("the editor view role was not assigned")
}

fn asserts(initialized: &Initialized) -> Asserts {
    Asserts {
        counts: initialized.assertions(),
        failed: initialized.failed_assertion(),
        first: initialized.first_assertion(),
    }
}

/// The services of `facts`, each answered here.
fn services_of(
    facts: ServiceFacts,
    audio: samples::AppAudio,
    songs: &Songs,
    news: &Arc<Signal>,
) -> HostServices {
    let mut services = HostServices::builder(audio).with_max_regions(facts.max_regions());
    if facts.model_updates() {
        services = services.with_model_updates();
    }
    if facts.content_access() {
        services = services.with_content_access(SongAccess(Arc::clone(songs)));
    }
    if let Some(capacity) = facts.playback_requests() {
        let news = Arc::clone(news);
        services = services
            .with_playback_requests(capacity)
            .with_playback_wake(move || news.raise());
    }
    services.build()
}

impl Document {
    fn store(&mut self, filter: Option<&StoreFilter>) -> Result<Answer, Error> {
        self.controller.notify_model_updates()?;
        let mut archive = Cursor::new(Vec::new());
        let info = self.controller.store(&mut archive, filter)?;
        Ok(Answer::Stored(info, archive.into_inner()))
    }

    fn store_chunk(&mut self, source: AudioSourceId) -> Result<Answer, Error> {
        let mut chunk = Cursor::new(Vec::new());
        self.controller
            .store_audio_file_chunk(&mut chunk, source)
            .map(|info| Answer::Chunk(info, chunk.into_inner()))
    }

    fn analysis_incomplete(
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

    fn begin(&mut self, number: u64) {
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

    /// Makes one call of the cycle `number`, if that is the open one; what the client is to hear of it now.
    fn edit(&mut self, number: u64, place: u32, call: Call<'_>) -> Option<Notify> {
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

    /// Asks the plugin for the head and tail time of every region after a cycle, else of those `events` report
    /// changed; what differs from what the client has.
    fn ask_times(&mut self, events: &[Event]) -> impl Iterator<Item = Notify> + use<> {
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

    /// Ends the cycle `number`, with `notifyModelUpdates` for `finish`; the calls of it that failed.
    fn end(&mut self, number: u64, finish: bool) -> Result<Vec<(u32, Error)>, Error> {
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

type Found = Option<(ContentGrade, Vec<Result<HostContentEvent, Error>>)>;

fn content_of(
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
