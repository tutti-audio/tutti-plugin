//! What lets an ARA case run in both hostings: the calls the cases make, over `tutti-plugin-host` in this process or
//! `tutti-plugin-client` to a server. Each does what its hosting does; a server's calls are waited for.

#![allow(
    clippy::large_enum_variant,
    reason = "a case holds one of each, and boxing would move what it tests"
)]

use std::io::Cursor;
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use tutti_buffers::{Planes, PlanesMut};
use tutti_plugin_client as client;
use tutti_plugin_db::{Format, PluginId};
use tutti_plugin_host as host;
use tutti_plugin_host::tutti_ara::{
    self, AlgorithmIndex, AssertMode, AudioModificationId, AudioModificationProperties,
    AudioSourceId, AudioSourceProperties, Companion, ContentTypeId, ContentUpdateFlags, Counts,
    DocumentProperties, Error, Generation, HostServices, ModificationTime, MusicalContextId,
    MusicalContextProperties, PersistentId, PlaybackRegionId, PlaybackRegionProperties,
    PlaybackTime, RegionSequenceId, RegionSequenceProperties, Roles, TimeRange,
    TransformationFlags, ViewSelection,
};
use tutti_plugin_types::{
    Host, Output, PluginSource, Ports, Process, ProcessMode, Setup, State, StatePurpose,
};
use tutti_units::Samples;

use crate::support::main_thread;

/// Only a hang runs this out.
const LIMIT: Duration = Duration::from_secs(60);

/// The example `name`, which cargo builds with the tests: `target/<profile>/examples`, beside the directory the test
/// binary is in.
pub(crate) fn example(name: &str) -> PathBuf {
    let name = format!("{name}{}", std::env::consts::EXE_SUFFIX);
    let exe = std::env::current_exe().expect("the running executable's path");
    exe.ancestors()
        .skip(1)
        .map(|dir| dir.join("examples").join(&name))
        .find(|path| path.is_file())
        .unwrap_or_else(|| {
            panic!(
                "{name} was not found: build it (`cargo build -p tutti-plugin-contract --examples`)"
            )
        })
}

/// Waits for a server's answer to an ARA call.
fn answer<T>(reply: &mut client::Reply<T, Error>) -> Result<T, Error> {
    reply.wait_timeout(LIMIT).map_err(|e| match e {
        client::WaitTimeoutError::Failed(error) => error,
        other => panic!("the server did not answer: {other}"),
    })
}

/// Waits for a server's answer to a plugin call.
fn answered<T, E: std::fmt::Display>(reply: &mut client::Reply<T, E>) -> T {
    reply
        .wait_timeout(LIMIT)
        .unwrap_or_else(|e| panic!("the server did not answer: {e}"))
}

/// The trial `name` of the module `module`.
pub(crate) fn trial(
    module: &str,
    name: &str,
    test: impl FnOnce() + Send + 'static,
) -> libtest_mimic::Trial {
    let module = module.split_once("::").map_or(module, |(_, module)| module);
    libtest_mimic::Trial::test(format!("{module}::{name}"), || {
        test();
        Ok(())
    })
}

/// Lists the trials of a module.
macro_rules! trials {
    ($($test:ident),* $(,)?) => {
        pub(crate) fn trials() -> Vec<libtest_mimic::Trial> {
            vec![$(crate::hosting::trial(module_path!(), stringify!($test), $test)),*]
        }
    };
}
pub(crate) use trials;

/// Lists each case of a module as two trials, one per hosting.
macro_rules! both_hostings {
    ($($case:ident),* $(,)?) => {
        pub(crate) fn trials() -> Vec<libtest_mimic::Trial> {
            use crate::hosting::{Hosting, trial};
            vec![$(
                trial(module_path!(), concat!("in_process::", stringify!($case)), || {
                    $case(&Hosting::InProcess);
                }),
                trial(module_path!(), concat!("server::", stringify!($case)), || {
                    $case(&Hosting::server());
                }),
            )*]
        }
    };
}
pub(crate) use both_hostings;

/// Where a case's plugins run.
pub(crate) enum Hosting {
    InProcess,
    Server(client::Server),
}

impl Hosting {
    pub(crate) fn server() -> Hosting {
        let server = client::Server::spawn(
            example("contract-server"),
            client::Timeouts::new().with_spawn(LIMIT),
        )
        .wait()
        .unwrap_or_else(|e| panic!("the server does not start: {e}"));
        Hosting::Server(server)
    }

    pub(crate) fn load(&self, path: &Path, id: &PluginId) -> Plugin {
        let source = PluginSource::new(path).with_id(id.clone());
        let host = Host::new("ara", "1");
        match self {
            Hosting::InProcess => Plugin::Local(
                tutti_plugin_contract::load_in_process(source, host, main_thread())
                    .unwrap_or_else(|e| panic!("the plugin does not load: {e}")),
            ),
            Hosting::Server(server) => Plugin::Remote(answered(&mut server.load(source, &host)).0),
        }
    }
}

pub(crate) enum Plugin {
    Local(host::Plugin),
    Remote(client::Plugin),
}

impl Plugin {
    pub(crate) fn ara_factory(&self) -> Result<Option<Factory>, Error> {
        match self {
            Plugin::Local(plugin) => Ok(plugin.ara_factory(main_thread())?.map(Factory::Local)),
            Plugin::Remote(plugin) => Ok(answer(&mut plugin.ara_factory())?.map(Factory::Remote)),
        }
    }

    pub(crate) fn bind_ara(
        &mut self,
        document: &Document,
        known: Roles,
        assigned: Roles,
    ) -> Result<ExtensionInstance, Error> {
        match (self, document) {
            (Plugin::Local(plugin), Document::Local(document)) => plugin
                .bind_ara(document, known, assigned)
                .map(ExtensionInstance::Local),
            (Plugin::Remote(plugin), Document::Remote(document)) => {
                answer(&mut plugin.bind_ara(document, known, assigned))
                    .map(ExtensionInstance::Remote)
            }
            _ => panic!("a case has one hosting"),
        }
    }

    pub(crate) fn ara_playback_renderer<'a>(
        &'a mut self,
        bound: &'a mut ExtensionInstance,
    ) -> Result<PlaybackRenderer<'a>, Error> {
        match (self, bound) {
            (Plugin::Local(plugin), ExtensionInstance::Local(bound)) => plugin
                .ara_playback_renderer(bound)
                .map(PlaybackRenderer::Local),
            (Plugin::Remote(plugin), ExtensionInstance::Remote(bound)) => plugin
                .ara_playback_renderer(bound)
                .map(PlaybackRenderer::Remote),
            _ => panic!("a case has one hosting"),
        }
    }

    fn ports(&mut self) -> Ports {
        match self {
            Plugin::Local(plugin) => plugin.ports().expect("the plugin's ports"),
            Plugin::Remote(plugin) => answered(&mut plugin.ports()),
        }
    }

    pub(crate) fn restore(&mut self, state: &State, purpose: StatePurpose) {
        let refused = match self {
            Plugin::Local(plugin) => plugin.restore(state, purpose).expect("restore"),
            Plugin::Remote(plugin) => answered(&mut plugin.restore(state, purpose)),
        };
        assert!(refused.is_empty(), "{refused:?}");
    }

    /// Asks for the editor of a plugin that makes none, which passes its bind point all the same.
    pub(crate) fn ask_for_an_editor(&mut self) {
        match self {
            Plugin::Local(plugin) => assert!(plugin.editor().is_none()),
            // A server asks CLAP at the load and never asks VST 3.
            Plugin::Remote(plugin) => match plugin.format() {
                Format::Clap => assert!(plugin.editor().is_none()),
                _ => {
                    let mut editor = plugin.editor().expect("a VST 3 plugin's handle");
                    editor
                        .open_window("no editor")
                        .wait_timeout(LIMIT)
                        .expect_err("the shell makes no view");
                }
            },
        }
    }

    /// Activates with each port at the channels the plugin declares. Reads the ports, so a bind comes before it.
    pub(crate) fn activate(self) -> (Controller, Processor) {
        self.activate_in(ProcessMode::Realtime)
    }

    /// As [`activate`](Self::activate), to process in `mode`.
    pub(crate) fn activate_in(mut self, mode: ProcessMode) -> (Controller, Processor) {
        let ports = self.ports();
        let mut setup = setup(&ports);
        setup.mode = mode;
        match self {
            Plugin::Local(plugin) => {
                let (controller, processor) = plugin
                    .activate::<f32>(setup)
                    .unwrap_or_else(|e| panic!("the plugin does not activate: {e:?}"));
                (Controller::Local(controller), Processor::Local(processor))
            }
            Plugin::Remote(plugin) => {
                let (controller, processor) = answered(&mut plugin.activate::<f32>(setup));
                (Controller::Remote(controller), Processor::Remote(processor))
            }
        }
    }

    pub(crate) fn close(self) {
        match self {
            Plugin::Local(plugin) => {
                plugin
                    .close()
                    .unwrap_or_else(|e| panic!("the plugin does not close: {e}"));
            }
            Plugin::Remote(plugin) => {
                answered(&mut plugin.close());
            }
        }
    }
}

fn setup(ports: &Ports) -> Setup {
    let declared =
        |ports: &[tutti_plugin_types::AudioPort]| ports.iter().map(|p| Some(p.channels)).collect();
    let layout = tutti_plugin_types::Layout::new(
        ports,
        declared(&ports.audio_inputs),
        declared(&ports.audio_outputs),
    )
    .expect("one entry per audio port");
    let frames = Samples::new(crate::support::FRAMES);
    let block = tutti_buffers::MaxBlock::new(frames).expect("a block");
    Setup::new(tutti_units::SampleRate::HZ_48000, block, layout)
}

pub(crate) enum Controller {
    Local(host::Controller),
    Remote(client::Controller),
}

pub(crate) enum Processor {
    Local(host::Processor<f32>),
    Remote(client::Processor<f32>),
}

impl Controller {
    pub(crate) fn deactivate(self, processor: Processor) -> Plugin {
        match (self, processor) {
            (Controller::Local(controller), Processor::Local(processor)) => Plugin::Local(
                controller
                    .deactivate(processor)
                    .unwrap_or_else(|e| panic!("deactivate: {e:?}"))
                    .plugin,
            ),
            (Controller::Remote(controller), Processor::Remote(processor)) => {
                Plugin::Remote(answered(&mut controller.deactivate(processor)).plugin)
            }
            _ => panic!("a case has one hosting"),
        }
    }
}

impl Processor {
    pub(crate) fn counts(&self) -> tutti_plugin_types::ProcessorCounts {
        match self {
            Processor::Local(processor) => processor.counts(),
            Processor::Remote(processor) => processor.counts(),
        }
    }

    pub(crate) fn process(&mut self, mut call: Process<'_, '_, '_, f32>) {
        let mut out = Output::new(&Default::default());
        match self {
            // Another thread than the plugin's, as an audio callback's is.
            Processor::Local(processor) => std::thread::scope(|scope| {
                scope
                    .spawn(|| processor.process(call, &mut out).expect("a block runs"))
                    .join()
                    .expect("the block's thread");
            }),
            Processor::Remote(processor) => {
                let audio: &mut [PlanesMut<'_, f32>] = std::mem::take(&mut call.audio_out);
                processor.send(call).expect("a block is sent");
                processor
                    .recv_deadline(Instant::now() + LIMIT, audio, &mut out)
                    .expect("a block runs");
            }
        }
    }
}

/// One silent block over `ports` stereo ports each way.
pub(crate) fn run_a_block(ports: usize, processor: &mut Processor) {
    let frames = crate::support::FRAMES;
    let input = vec![0.0_f32; 2 * frames];
    let mut output = vec![0.0_f32; 2 * frames * ports];
    let ins: Vec<_> = (0..ports)
        .map(|_| Planes::new(&input, tutti_buffers::ChannelCount::STEREO).expect("planes"))
        .collect();
    let mut outs: Vec<_> = output
        .chunks_mut(2 * frames)
        .map(|port| PlanesMut::new(port, tutti_buffers::ChannelCount::STEREO).expect("planes"))
        .collect();
    let call = Process::<f32>::new(Samples::new(frames))
        .audio_in(&ins)
        .audio_out(&mut outs);
    processor.process(call);
}

pub(crate) enum Factory {
    Local(tutti_ara::Factory),
    Remote(client::ara::Factory),
}

impl Factory {
    pub(crate) fn factory_id(&self) -> String {
        match self {
            Factory::Local(factory) => factory.info().factory_id().to_string(),
            Factory::Remote(factory) => factory.info().factory_id().to_string(),
        }
    }

    pub(crate) fn companion(&self) -> Companion {
        match self {
            Factory::Local(factory) => factory.info().companion(),
            Factory::Remote(factory) => factory.info().companion(),
        }
    }

    pub(crate) fn initialize(&self) -> Initialized {
        match self {
            Factory::Local(factory) => Initialized::Local(
                factory
                    .initialize(main_thread(), Generation::V2_3Final, AssertMode::Count)
                    .expect("initialize"),
            ),
            Factory::Remote(factory) => Initialized::Remote(
                answer(&mut factory.initialize(Generation::V2_3Final, AssertMode::Count))
                    .expect("initialize"),
            ),
        }
    }
}

pub(crate) enum Initialized {
    Local(tutti_ara::Initialized),
    Remote(client::ara::Initialized),
}

impl Initialized {
    pub(crate) fn create_controller(
        &self,
        services: HostServices,
        properties: &DocumentProperties<'_>,
    ) -> Document {
        match self {
            Initialized::Local(init) => Document::Local(
                init.create_controller(main_thread(), services, properties)
                    .expect("a document controller"),
            ),
            Initialized::Remote(init) => Document::Remote(
                answer(&mut init.create_controller(services, properties))
                    .expect("a document controller"),
            ),
        }
    }

    /// In a server the documents read the app's audio with `threads` threads; in process the plugin's threads call
    /// the app themselves.
    pub(crate) fn with_audio_threads(self, threads: NonZeroUsize) -> Initialized {
        match self {
            Initialized::Local(init) => Initialized::Local(init),
            Initialized::Remote(init) => Initialized::Remote(init.with_audio_threads(threads)),
        }
    }

    pub(crate) fn close(self) {
        match self {
            Initialized::Local(init) => {
                let panicked = init.close(main_thread()).expect("nothing uses it");
                assert!(panicked.is_none(), "{panicked:?}");
            }
            Initialized::Remote(init) => {
                let panicked = init.close().wait_timeout(LIMIT).expect("nothing uses it");
                assert!(panicked.is_none(), "{panicked:?}");
            }
        }
    }
}

pub(crate) enum Document {
    Local(tutti_ara::DocumentController),
    Remote(client::ara::DocumentController),
}

impl Document {
    pub(crate) fn edit(&mut self) -> Edit<'_> {
        match self {
            Document::Local(document) => Edit::Local {
                edit: document.edit().expect("an edit cycle"),
                errors: Vec::new(),
            },
            Document::Remote(document) => Edit::Remote(document.edit()),
        }
    }

    pub(crate) fn request_analysis(&mut self, source: AudioSourceId, types: &[ContentTypeId]) {
        match self {
            Document::Local(document) => document.request_analysis(source, types),
            Document::Remote(document) => answer(&mut document.request_analysis(source, types)),
        }
        .expect("an analysis is requested");
    }

    pub(crate) fn is_licensed(
        &mut self,
        analysis: &[ContentTypeId],
        transformations: TransformationFlags,
        activate: bool,
    ) -> bool {
        match (self, activate) {
            (Document::Local(document), false) => document.is_licensed(analysis, transformations),
            (Document::Local(document), true) => {
                document.is_licensed_with_activation(analysis, transformations)
            }
            (Document::Remote(document), false) => {
                answer(&mut document.is_licensed(analysis, transformations))
            }
            (Document::Remote(document), true) => {
                answer(&mut document.is_licensed_with_activation(analysis, transformations))
            }
        }
        .expect("the licence is checked")
    }

    pub(crate) fn samples_access(&mut self, source: AudioSourceId, enable: bool) {
        match (self, enable) {
            (Document::Local(document), true) => document.enable_samples_access(source),
            (Document::Local(document), false) => document.disable_samples_access(source),
            (Document::Remote(document), true) => {
                answer(&mut document.enable_samples_access(source))
            }
            (Document::Remote(document), false) => {
                answer(&mut document.disable_samples_access(source))
            }
        }
        .expect("the access is set");
    }

    pub(crate) fn head_tail_times(
        &self,
        id: PlaybackRegionId,
    ) -> Result<HeadTailTimes, tutti_ara::ErrorKind> {
        match self {
            Document::Local(document) => document.head_tail_times(id).map(HeadTailTimes::Local),
            Document::Remote(document) => document.head_tail_times(id).map(HeadTailTimes::Remote),
        }
        .map_err(|error| error.kind())
    }

    /// `notifyModelUpdates`; a server's plugin has been asked once the next request is answered.
    pub(crate) fn notify_model_updates(&mut self) {
        match self {
            Document::Local(document) => {
                document.notify_model_updates().expect("outside a cycle");
            }
            Document::Remote(document) => document.notify_model_updates(),
        }
    }

    pub(crate) fn counts(&self) -> Counts {
        match self {
            Document::Local(document) => document.counts(),
            Document::Remote(document) => document.counts(),
        }
    }

    /// The events that have arrived.
    pub(crate) fn events(&mut self) -> Vec<tutti_ara::Event> {
        match self {
            Document::Local(document) => document.events().collect(),
            Document::Remote(document) => document.events().collect(),
        }
    }

    pub(crate) fn read_failures(&mut self) -> Vec<tutti_ara::ReadFailure> {
        match self {
            Document::Local(document) => document.take_notices().read_failures,
            Document::Remote(document) => document.take_notices().read_failures,
        }
    }

    pub(crate) fn algorithm_for(&self, source: AudioSourceId) -> AlgorithmIndex {
        match self {
            Document::Local(document) => document.algorithm_for(source),
            Document::Remote(document) => answer(&mut document.algorithm_for(source)),
        }
        .expect("an algorithm")
    }

    /// The grade and the events of what the plug-in has of `target`, printed.
    pub(crate) fn content<E, T, D>(&mut self, target: T, range: TimeRange<D>) -> String
    where
        E: client::ara::ContentEvent + tutti_ara::ContentEvent + std::fmt::Debug,
        T: client::ara::ContentTarget<Domain = D> + tutti_ara::ContentTarget<Domain = D> + Copy,
        D: Copy,
    {
        match self {
            Document::Local(document) => {
                let available = document
                    .content::<E, T>(target)
                    .expect("content")
                    .expect("available");
                let grade = available.grade();
                let events: Vec<Result<E, Error>> = document
                    .content_reader(available, Some(range))
                    .expect("a reader")
                    .collect();
                format!("{grade:?} {events:?}")
            }
            Document::Remote(document) => {
                let content = answer(&mut document.content::<E, T>(target, Some(range)))
                    .expect("content")
                    .expect("available");
                format!("{:?} {:?}", content.grade, content.events)
            }
        }
    }

    #[expect(
        clippy::result_large_err,
        reason = "the failure gives the document back, as the hosting's own does"
    )]
    pub(crate) fn close(self) -> Result<Counts, (Document, Error)> {
        match self {
            Document::Local(document) => document.close(main_thread()).map_err(|failed| {
                let (document, error) = failed.into_parts();
                (Document::Local(document), error)
            }),
            Document::Remote(document) => match document.close().wait_timeout(LIMIT) {
                Ok(counts) => Ok(counts),
                Err(client::WaitTimeoutError::Failed(failed)) => {
                    let (document, error) = failed.into_parts();
                    let document = document.expect("the document comes back");
                    Err((Document::Remote(document), error))
                }
                Err(client::WaitTimeoutError::Timeout) => panic!("no answer"),
            },
        }
    }
}

/// An edit cycle. In process each call answers at once, from a server at the end: either way [`finish`](Edit::finish)
/// has the errors by their places.
pub(crate) enum Edit<'a> {
    Local {
        edit: tutti_ara::Edit<'a>,
        errors: Vec<Result<(), Error>>,
    },
    Remote(client::ara::Edit<'a>),
}

macro_rules! edit_calls {
    ($($name:ident($($arg:ident: $type:ty),*);)*) => {
        impl Edit<'_> {
            $(
                pub(crate) fn $name(&mut self, $($arg: $type),*) {
                    match self {
                        Edit::Local { edit, errors } => errors.push(edit.$name($($arg),*)),
                        Edit::Remote(edit) => edit.$name($($arg),*),
                    }
                }
            )*
        }
    };
}

edit_calls! {
    create_musical_context(id: MusicalContextId, properties: &MusicalContextProperties<'_>);
    create_region_sequence(id: RegionSequenceId, properties: &RegionSequenceProperties<'_>);
    create_audio_source(id: AudioSourceId, properties: &AudioSourceProperties<'_>);
    create_audio_modification(
        id: AudioModificationId,
        source: AudioSourceId,
        properties: &AudioModificationProperties<'_>
    );
    create_playback_region(
        id: PlaybackRegionId,
        modification: AudioModificationId,
        properties: &PlaybackRegionProperties<'_>
    );
    destroy_playback_region(id: PlaybackRegionId);
    update_document(properties: &DocumentProperties<'_>);
    update_musical_context(id: MusicalContextId, properties: &MusicalContextProperties<'_>);
    musical_context_content_changed(
        id: MusicalContextId,
        range: Option<TimeRange<PlaybackTime>>,
        remains_unchanged: ContentUpdateFlags
    );
    destroy_musical_context(id: MusicalContextId);
    update_region_sequence(id: RegionSequenceId, properties: &RegionSequenceProperties<'_>);
    destroy_region_sequence(id: RegionSequenceId);
    update_audio_source(id: AudioSourceId, properties: &AudioSourceProperties<'_>);
    audio_source_content_changed(
        id: AudioSourceId,
        range: Option<TimeRange<ModificationTime>>,
        remains_unchanged: ContentUpdateFlags
    );
    set_audio_source_deactivated(id: AudioSourceId, deactivated: bool);
    destroy_audio_source(id: AudioSourceId);
    clone_modification(
        from: AudioModificationId,
        id: AudioModificationId,
        properties: &AudioModificationProperties<'_>
    );
    update_audio_modification(
        id: AudioModificationId,
        properties: &AudioModificationProperties<'_>
    );
    set_audio_modification_deactivated(id: AudioModificationId, deactivated: bool);
    destroy_audio_modification(id: AudioModificationId);
    update_playback_region(id: PlaybackRegionId, properties: &PlaybackRegionProperties<'_>);
    request_algorithm(source: AudioSourceId, index: AlgorithmIndex);
}

impl Edit<'_> {
    /// Restores `archive`, with no filter.
    pub(crate) fn restore(&mut self, archive: &[u8]) {
        let id = PersistentId::new("script").expect("an id");
        match self {
            Edit::Local { edit, errors } => {
                errors.push(edit.restore(Cursor::new(archive), id, None));
            }
            Edit::Remote(edit) => edit.restore(archive, id, None),
        }
    }

    /// Ends the cycle: every call of it must have done what it says.
    #[track_caller]
    pub(crate) fn finish(self) {
        match self {
            Edit::Local { edit, errors } => {
                edit.finish();
                for (place, made) in errors.into_iter().enumerate() {
                    made.unwrap_or_else(|e| panic!("call {place} of the cycle: {e}"));
                }
            }
            Edit::Remote(edit) => {
                let outcome = answer(&mut edit.finish()).expect("the cycle ends");
                assert!(outcome.is_ok(), "{:?}", outcome.errors);
            }
        }
    }
}

pub(crate) enum ExtensionInstance {
    Local(tutti_ara::ExtensionInstance),
    Remote(client::ara::ExtensionInstance),
}

impl ExtensionInstance {
    pub(crate) fn assigned(&self) -> Roles {
        match self {
            ExtensionInstance::Local(bound) => bound.assigned(),
            ExtensionInstance::Remote(bound) => bound.assigned(),
        }
    }

    pub(crate) fn editor_view(&mut self) -> Option<EditorView<'_>> {
        match self {
            ExtensionInstance::Local(bound) => bound.editor_view().map(EditorView::Local),
            ExtensionInstance::Remote(bound) => bound.editor_view().map(EditorView::Remote),
        }
    }

    pub(crate) fn editor_renderer(&mut self) -> Option<EditorRenderer<'_>> {
        match self {
            ExtensionInstance::Local(bound) => bound.editor_renderer().map(EditorRenderer::Local),
            ExtensionInstance::Remote(bound) => bound.editor_renderer().map(EditorRenderer::Remote),
        }
    }
}

pub(crate) enum EditorView<'a> {
    Local(tutti_ara::EditorView<'a>),
    Remote(client::ara::EditorView<'a>),
}

impl EditorView<'_> {
    pub(crate) fn notify_selection(&mut self, selection: &ViewSelection) {
        match self {
            EditorView::Local(view) => view.notify_selection(selection),
            EditorView::Remote(view) => answer(&mut view.notify_selection(selection)),
        }
        .expect("the selection is told");
    }

    pub(crate) fn notify_hide_sequences(&mut self, sequences: &[RegionSequenceId]) {
        match self {
            EditorView::Local(view) => view.notify_hide_sequences(sequences),
            EditorView::Remote(view) => answer(&mut view.notify_hide_sequences(sequences)),
        }
        .expect("the hidden sequences are told");
    }
}

pub(crate) enum PlaybackRenderer<'a> {
    Local(tutti_ara::PlaybackRenderer<'a>),
    Remote(client::ara::PlaybackRenderer<'a>),
}

impl PlaybackRenderer<'_> {
    pub(crate) fn add_region(&mut self, id: PlaybackRegionId) -> Result<(), Error> {
        match self {
            PlaybackRenderer::Local(renderer) => renderer.add_region(id),
            PlaybackRenderer::Remote(renderer) => answer(&mut renderer.add_region(id)),
        }
    }

    pub(crate) fn remove_region(&mut self, id: PlaybackRegionId) -> Result<(), Error> {
        match self {
            PlaybackRenderer::Local(renderer) => renderer.remove_region(id),
            PlaybackRenderer::Remote(renderer) => answer(&mut renderer.remove_region(id)),
        }
    }
}

pub(crate) enum EditorRenderer<'a> {
    Local(tutti_ara::EditorRenderer<'a>),
    Remote(client::ara::EditorRenderer<'a>),
}

impl EditorRenderer<'_> {
    pub(crate) fn add_region(&mut self, id: PlaybackRegionId) -> Result<(), Error> {
        match self {
            EditorRenderer::Local(renderer) => renderer.add_region(id),
            EditorRenderer::Remote(renderer) => answer(&mut renderer.add_region(id)),
        }
    }

    pub(crate) fn remove_region(&mut self, id: PlaybackRegionId) -> Result<(), Error> {
        match self {
            EditorRenderer::Local(renderer) => renderer.remove_region(id),
            EditorRenderer::Remote(renderer) => answer(&mut renderer.remove_region(id)),
        }
    }

    pub(crate) fn add_sequence(&mut self, id: RegionSequenceId) -> Result<(), Error> {
        match self {
            EditorRenderer::Local(renderer) => renderer.add_sequence(id),
            EditorRenderer::Remote(renderer) => answer(&mut renderer.add_sequence(id)),
        }
    }

    pub(crate) fn remove_sequence(&mut self, id: RegionSequenceId) -> Result<(), Error> {
        match self {
            EditorRenderer::Local(renderer) => renderer.remove_sequence(id),
            EditorRenderer::Remote(renderer) => answer(&mut renderer.remove_sequence(id)),
        }
    }
}

pub(crate) enum HeadTailTimes {
    Local(tutti_ara::HeadTailTimes),
    Remote(client::ara::HeadTailTimes),
}

impl HeadTailTimes {
    /// The head and the tail, in seconds.
    pub(crate) fn get(&self) -> Option<(f64, f64)> {
        let times = match self {
            HeadTailTimes::Local(times) => times.get(),
            HeadTailTimes::Remote(times) => times.get(),
        };
        times.map(|times| (times.head().get(), times.tail().get()))
    }
}
