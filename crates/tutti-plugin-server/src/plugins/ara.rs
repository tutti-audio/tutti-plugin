//! The ARA objects of this server, all on the main thread: the server runs `tutti-ara`'s own, and
//! answers the plugin's questions itself, from what the client sent ahead.
//!
//! Every request here is taken by the main loop's pass alone, so no call of ARA's runs under a
//! plugin's frames, also not under a licensing dialog's loop. What a document has to say after a
//! request is sent ahead of its answer.

use std::collections::HashMap;
use std::sync::Arc;

use tutti_ara::{
    AssertMode, Counts, DocumentProperties, Error, ErrorKind, Event, ExtensionInstance, Factory,
    Generation, Initialized, RegionSequenceId, ServiceFacts, ViewSelection,
};
use tutti_ipc_channel::OwnedHandle;
use tutti_plugin_host::Plugin;
use tutti_plugin_types::InstanceId;
use tutti_plugin_wire as wire;
use tutti_plugin_wire::Message;
use tutti_plugin_wire::ara::{Answer, Ask, Notify, Renderer};

use crate::audio::AudioSignals;
use crate::plugins::{Plugins, State};

mod document;
mod samples;
mod services;

pub(crate) use samples::Ends;

use document::{Document, asserts, content_of};
use services::{Songs, services_of};

/// What of ARA a plugin has: its bind. A field of the instance after the plugin, so that the plugin
/// goes first.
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
        self.send_notices(target);
        self.ara_report();
        if let Some(answer) = answer {
            self.send_answer("ara", call, target, Ok(wire::Answer::Ara(answer)));
        }
        true
    }

    /// Reads what the documents whose plugins raised their wake have to say; true when there was
    /// one.
    pub(super) fn ara_attend(&mut self) -> bool {
        let raised = self.ara.documents.values().fold(false, |raised, document| {
            document.news.take_raised() | raised
        });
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
        self.send_message(&Message::Ara {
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

    /// Creates the document `document` of the initialization `initialized`, over `audio` exchanges
    /// from `handles`.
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
        let on_audio_panic = Arc::clone(&self.fronted.on_audio_panic);
        let news = Arc::new(AudioSignals::new(self.waker.clone(), on_audio_panic));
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
