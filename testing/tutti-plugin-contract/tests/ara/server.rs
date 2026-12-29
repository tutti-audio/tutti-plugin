//! What only a server's hosting has to show: the errors of a cycle that waited for nothing, what is sent ahead, the
//! order the plugin is called in, drops and a killed server.

use std::fs;
use std::num::NonZeroUsize;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use tutti_buffers::ChannelCount;
use tutti_plugin_client as client;
use tutti_plugin_client::tutti_ara::{
    AnalysisState, AssertMode, AudioAccess, AudioBuffers, AudioModificationId,
    AudioModificationProperties, AudioReader, AudioSourceId, AudioSourceProperties, ContentAccess,
    ContentGrade, ContentTypeId, ContentUpdateFlags, DocumentProperties, ErrorKind, Event,
    Generation, HostContentEvent, HostContentRequest, HostContentSource, HostContentSubject,
    HostServices, ModelUpdate, MusicalContextId, MusicalContextProperties, PersistentId,
    PlaybackRegionId, PlaybackRegionProperties, ReadError, ReaderFormat, RegionSequenceId,
    RegionSequenceProperties, Roles, TempoEntry, TimeRange, TransformationFlags,
};
use tutti_plugin_contract::{Format, PluginFiles};
use tutti_plugin_db::{ClapId, PluginId};
use tutti_plugin_types::{Host, PluginSource};
use tutti_units::{Beat, FrameOffset, SampleRate, Samples, Seconds};

use crate::hosting::{example, trials};
use crate::support::{FACTORY_ID, NoAudio, REGION, shell_id};

trials!(
    errors_come_back_by_their_places,
    a_dropped_edit_ends_its_cycle_and_its_errors_arrive_as_a_notice,
    two_documents_and_their_plugins_share_a_server,
    a_plugin_and_a_document_of_two_servers_are_refused,
    the_plugin_is_called_in_the_order_the_app_called,
    content_is_read_when_the_call_is_made_and_sent_with_it,
    drops_in_every_order_leave_the_header_s_order_in_the_server,
    a_killed_server_answers_gone,
    an_archive_past_the_limit_is_refused_by_name,
    an_open_edit_leaves_the_server_to_other_requests,
    what_the_plugin_says_is_read_back,
    a_killed_server_drops_the_app_s_readers,
    a_server_killed_inside_the_app_s_open_answers_gone,
    a_document_dropped_inside_the_app_s_open_does_not_wait_for_it,
    a_server_waiting_for_the_app_s_audio_does_not_outlive_its_handles,
    an_answer_that_ends_a_reader_comes_after_the_app_s_is_dropped,
    a_document_reads_the_app_s_audio_with_as_many_threads_as_asked_for_up_to_a_limit,
    an_initialization_with_a_document_is_not_closed,
    an_initialization_whose_released_document_a_plugin_is_bound_to_is_not_closed,
    what_a_plugin_tells_runs_the_notify_of_its_host,
    a_request_waiting_for_a_hung_server_does_not_keep_it_running,
);

/// Only a hang runs this out.
const LIMIT: Duration = Duration::from_secs(60);

const RENDERER: Roles = Roles::PLAYBACK_RENDERER;
const SOURCE: AudioSourceId = AudioSourceId::new(1);
const MODIFICATION: AudioModificationId = AudioModificationId::new(1);
const CONTEXT: MusicalContextId = MusicalContextId::new(1);

fn answer<T, E: std::fmt::Display>(mut reply: client::Reply<T, E>) -> Result<T, E> {
    reply.wait_timeout(LIMIT).map_err(|e| match e {
        client::WaitTimeoutError::Failed(error) => error,
        other => panic!("the server did not answer: {other}"),
    })
}

#[track_caller]
fn get<T, E: std::fmt::Display>(reply: client::Reply<T, E>) -> T {
    answer(reply).unwrap_or_else(|e| panic!("{e}"))
}

fn server() -> client::Server {
    client::Server::spawn(
        example("contract-server"),
        client::Timeouts::new().with_spawn(LIMIT),
    )
    .wait()
    .unwrap_or_else(|e| panic!("the server does not start: {e}"))
}

fn load(server: &client::Server, plugin_files: &PluginFiles, format: Format) -> client::Plugin {
    let id: PluginId = shell_id(format);
    get(server.load(
        PluginSource::new(plugin_files.file(format)).with_id(id),
        &Host::new("ara", "1"),
    ))
    .0
}

fn initialized(plugin: &client::Plugin) -> client::ara::Initialized {
    let factory = get(plugin.ara_factory()).expect("the test plugin has ARA");
    get(factory.initialize(Generation::V2_3Final, AssertMode::Count))
}

/// The song of `support::document`, in a client's edit.
fn song(edit: &mut client::ara::Edit<'_>) {
    let sequence = RegionSequenceId::new(1);
    edit.create_musical_context(CONTEXT, &MusicalContextProperties::new());
    edit.create_region_sequence(sequence, &RegionSequenceProperties::new(CONTEXT));
    edit.create_audio_source(
        SOURCE,
        &AudioSourceProperties::new(
            PersistentId::new("source").expect("an id"),
            Samples::new(48_000),
            SampleRate::HZ_48000,
            ChannelCount::STEREO,
        ),
    );
    edit.create_audio_modification(
        MODIFICATION,
        SOURCE,
        &AudioModificationProperties::new(PersistentId::new("modification").expect("an id")),
    );
    let second = TimeRange::new(Seconds::new(0.0), Seconds::new(1.0));
    edit.create_playback_region(
        REGION,
        MODIFICATION,
        &PlaybackRegionProperties::new(
            sequence,
            TimeRange::new(Seconds::new(0.0), Seconds::new(1.0)),
            second,
        ),
    );
}

/// A document with [`song`] in it.
fn document(
    initialized: &client::ara::Initialized,
    services: &HostServices,
) -> client::ara::DocumentController {
    let mut document = get(initialized.create_controller(
        services.clone(),
        &DocumentProperties::new().with_name("doc"),
    ));
    let mut edit = document.edit();
    song(&mut edit);
    let outcome = get(edit.finish());
    assert!(outcome.is_ok(), "{:?}", outcome.errors);
    document
}

fn services() -> HostServices {
    HostServices::builder(NoAudio).with_model_updates().build()
}

/// An archive of the test plugin's that configures it with `script`, one setting a line.
pub(crate) fn script(script: &str) -> Vec<u8> {
    let mut archive = format!("TARA1 {}\n", script.len()).into_bytes();
    archive.resize(32, 0);
    archive.extend_from_slice(script.as_bytes());
    archive
}

fn configure(document: &mut client::ara::DocumentController, lines: &str) {
    let mut edit = document.edit();
    let id = PersistentId::new("script").expect("an id");
    edit.restore(&script(lines), id, None);
    let outcome = get(edit.finish());
    assert!(outcome.is_ok(), "{:?}", outcome.errors);
}

/// A server whose test plugin's log can be read (the `ara-log-server` example).
struct LoggingServer {
    server: client::Server,
    dir: tempfile::TempDir,
    library: PathBuf,
}

impl LoggingServer {
    /// A server, and the CLAP shell of `plugin_files` loaded in it.
    fn new(plugin_files: &PluginFiles) -> (LoggingServer, client::Plugin) {
        let (server, dir) = logging_server();
        let plugin = load(&server, plugin_files, Format::Clap);
        let logged = LoggingServer {
            server,
            dir,
            library: plugin_files.file(Format::Clap).to_owned(),
        };
        // Opens the library for the log's reader before anything can let go of it.
        logged.log();
        (logged, plugin)
    }

    /// The log, up to what the server has answered.
    fn log(&self) -> Vec<String> {
        log_of(&self.server, self.dir.path(), &self.library)
    }
}

/// An `ara-log-server`, started under a name in a folder of its own.
pub(crate) fn logging_server() -> (client::Server, tempfile::TempDir) {
    let dir = tempfile::tempdir().expect("a temporary directory");
    let link = dir
        .path()
        .join(format!("ara-log-server{}", std::env::consts::EXE_SUFFIX));
    #[cfg(unix)]
    std::os::unix::fs::symlink(example("ara-log-server"), &link).expect("a link");
    #[cfg(windows)]
    fs::copy(example("ara-log-server"), &link).expect("a copy");
    let server = client::Server::spawn(link, client::Timeouts::new().with_spawn(LIMIT))
        .wait()
        .unwrap_or_else(|e| panic!("the server does not start: {e}"));
    (server, dir)
}

/// Tells the test plugin in `library`, in the [`logging_server`] of `dir`, what to answer for a region's head and
/// tail time, once it has done what was sent before.
pub(crate) fn set_head_tail(
    server: &client::Server,
    dir: &std::path::Path,
    library: &std::path::Path,
    head: f64,
    tail: f64,
) {
    ask_the_server(
        server,
        dir,
        &format!("{}\n{head} {tail}", library.display()),
    );
}

/// The log of the test plugin in `library`, up to what the [`logging_server`] of `dir` has answered.
pub(crate) fn log_of(
    server: &client::Server,
    dir: &std::path::Path,
    library: &std::path::Path,
) -> Vec<String> {
    ask_the_server(server, dir, library.to_str().expect("a UTF-8 path"))
}

/// Gives `asked` to the sidecar of an `ara-log-server`; the log's lines.
fn ask_the_server(server: &client::Server, dir: &std::path::Path, asked: &str) -> Vec<String> {
    // Asked behind everything sent so far: the server takes its requests in turn.
    let other = PluginFiles::new();
    let id = tutti_plugin_contract::spec::plugin_id(Format::Clap);
    get(server.load(
        PluginSource::new(other.file(Format::Clap)).with_id(id),
        &Host::new("ara", "1"),
    ));
    let (ask, log) = (dir.join("ask"), dir.join("log"));
    let new = dir.join("ask.new");
    fs::write(&new, asked).expect("the ask is written");
    fs::rename(new, ask).expect("the ask is in place");
    let asked = Instant::now();
    while !log.exists() {
        assert!(asked.elapsed() < LIMIT, "the server never gave its log");
        std::thread::sleep(Duration::from_millis(1));
    }
    let lines = fs::read_to_string(&log).expect("the log");
    fs::remove_file(log).expect("the log is taken");
    lines.lines().map(str::to_owned).collect()
}

/// The calls of a log, in order, without their arguments.
fn calls(log: &[String]) -> Vec<&str> {
    log.iter()
        .map(|line| line.split(' ').next().unwrap_or_default())
        .collect()
}

#[track_caller]
fn position(calls: &[&str], call: &str) -> usize {
    calls
        .iter()
        .position(|c| *c == call)
        .unwrap_or_else(|| panic!("{call} was not called: {calls:?}"))
}

fn errors_come_back_by_their_places() {
    let (plugin_files, server) = (PluginFiles::ara_shell(), server());
    let plugin = load(&server, &plugin_files, Format::Clap);
    let services = services();
    let mut document = document(&initialized(&plugin), &services);
    let mut edit = document.edit();
    edit.create_musical_context(MusicalContextId::new(2), &MusicalContextProperties::new());
    edit.create_audio_modification(
        AudioModificationId::new(2),
        AudioSourceId::new(9),
        &AudioModificationProperties::new(PersistentId::new("m2").expect("an id")),
    );
    edit.destroy_musical_context(MusicalContextId::new(2));
    edit.destroy_playback_region(PlaybackRegionId::new(9));
    let outcome = get(edit.finish());
    let places: Vec<usize> = outcome.errors.iter().map(|(place, _)| *place).collect();
    assert_eq!(places, [1, 3], "{:?}", outcome.errors);
}

fn a_dropped_edit_ends_its_cycle_and_its_errors_arrive_as_a_notice() {
    let plugin_files = PluginFiles::ara_shell();
    let (logged, plugin) = LoggingServer::new(&plugin_files);
    let services = services();
    let mut document = document(&initialized(&plugin), &services);
    let before = logged.log().len();
    let mut edit = document.edit();
    edit.destroy_playback_region(PlaybackRegionId::new(9));
    drop(edit);
    let log = logged.log();
    assert_eq!(calls(&log[before..]), ["beginEditing", "endEditing"]);
    let notices = document.take_notices();
    let [dropped] = &notices.dropped_edits[..] else {
        panic!("{:?}", notices.dropped_edits);
    };
    assert_eq!(dropped.errors.len(), 1, "{:?}", dropped.errors);
    assert_eq!(dropped.errors[0].0, 0);
    assert!(document.take_notices().dropped_edits.is_empty());
    let outcome = get(document.edit().finish());
    assert!(outcome.is_ok(), "{:?}", outcome.errors);
}

fn two_documents_and_their_plugins_share_a_server() {
    let (plugin_files, server) = (PluginFiles::ara_shell(), server());
    let mut first = load(&server, &plugin_files, Format::Clap);
    let mut second = load(&server, &plugin_files, Format::Vst3);
    let services = services();
    let (init_first, init_second) = (initialized(&first), initialized(&second));
    let mut one = document(&init_first, &services);
    let two = document(&init_second, &services);
    let mut bound_one = get(first.bind_ara(&one, RENDERER, RENDERER));
    let mut bound_two = get(second.bind_ara(&two, RENDERER, RENDERER));
    get(first
        .ara_playback_renderer(&mut bound_one)
        .expect("assigned")
        .add_region(REGION));
    get(second
        .ara_playback_renderer(&mut bound_two)
        .expect("assigned")
        .add_region(REGION));
    let error = first
        .ara_playback_renderer(&mut bound_two)
        .expect_err("another plugin's");
    assert_eq!(error.kind(), ErrorKind::InvalidInput, "{error}");
    get(first
        .ara_playback_renderer(&mut bound_one)
        .expect("assigned")
        .remove_region(REGION));
    get(first.close());
    let mut edit = one.edit();
    edit.destroy_playback_region(REGION);
    assert!(get(edit.finish()).is_ok());
    get(one.close());
    // The other is as it was: its region is its renderer's still.
    let mut renderer = second
        .ara_playback_renderer(&mut bound_two)
        .expect("assigned");
    get(renderer.remove_region(REGION));
    get(second.close());
    get(two.close());
}

fn a_plugin_and_a_document_of_two_servers_are_refused() {
    let plugin_files = PluginFiles::ara_shell();
    let (one, two) = (server(), server());
    let of_one = load(&one, &plugin_files, Format::Clap);
    let mut of_two = load(&two, &plugin_files, Format::Clap);
    let services = services();
    let document = document(&initialized(&of_one), &services);
    let Err(error) = answer(of_two.bind_ara(&document, RENDERER, RENDERER)) else {
        panic!("bound across servers");
    };
    assert_eq!(error.kind(), ErrorKind::InvalidInput, "{error}");
    assert!(error.to_string().contains("two servers"), "{error}");
}

fn the_plugin_is_called_in_the_order_the_app_called() {
    let plugin_files = PluginFiles::ara_shell();
    let (logged, mut plugin) = LoggingServer::new(&plugin_files);
    let services = services();
    let mut document = document(&initialized(&plugin), &services);
    let before = logged.log().len();
    let mut edit = document.edit();
    edit.destroy_playback_region(REGION);
    let finished = edit.finish();
    let stored = document.store(None);
    let bound = plugin.bind_ara(&document, RENDERER, RENDERER);
    let ports = plugin.ports();
    assert!(get(finished).is_ok());
    get(stored);
    let bound = get(bound);
    get(ports);
    let log = logged.log();
    assert_eq!(
        calls(&log[before..]),
        [
            "beginEditing",
            "destroyPlaybackRegion",
            "endEditing",
            "notifyModelUpdates",
            "notifyModelUpdates",
            "storeObjectsToArchive",
            "bind",
        ],
        "{:#?}",
        &log[before..]
    );
    drop(bound);
}

/// The song's tempo map as the app has it, one entry at the quarter the app says.
struct Song(Arc<Mutex<f64>>);

struct Tempo(f64);

impl HostContentSource for Tempo {
    fn len(&self) -> usize {
        2
    }

    fn event(&mut self, index: usize) -> Option<HostContentEvent> {
        let time = index as f64;
        Some(HostContentEvent::Tempo(TempoEntry::new(
            Seconds::new(time),
            Beat::new(self.0 * time),
        )))
    }
}

impl ContentAccess for Song {
    fn grade(&mut self, _: HostContentSubject, content: ContentTypeId) -> Option<ContentGrade> {
        (content == ContentTypeId::TempoEntries).then_some(ContentGrade::Adjusted)
    }

    fn reader(
        &mut self,
        _: HostContentRequest,
        content: ContentTypeId,
    ) -> Option<Box<dyn HostContentSource>> {
        let quarters = *self.0.lock().expect("the quarters");
        (content == ContentTypeId::TempoEntries).then(|| Box::new(Tempo(quarters)) as _)
    }
}

/// The tempo events a log has the plug-in reading.
fn tempo(log: &[String]) -> String {
    log.iter()
        .filter(|line| line.starts_with("hostEvent") && line.contains("tempo"))
        .map(|line| format!("{line}\n"))
        .collect()
}

fn content_is_read_when_the_call_is_made_and_sent_with_it() {
    let plugin_files = PluginFiles::ara_shell();
    let (logged, plugin) = LoggingServer::new(&plugin_files);
    let quarters = Arc::new(Mutex::new(2.0));
    let services = HostServices::builder(NoAudio)
        .with_content_access(Song(Arc::clone(&quarters)))
        .build();
    let mut document = document(&initialized(&plugin), &services);
    // The plug-in reads the host's tempo map at the end of each cycle from here on.
    configure(&mut document, "host_read context 1 20 0 0 0\n");
    *quarters.lock().expect("the quarters") = 3.0;
    // A cycle that says nothing of the content: the plug-in reads what was sent last, not what the app has now.
    let before = logged.log().len();
    configure(&mut document, "host_read context 1 20 0 0 0\n");
    let read = tempo(&logged.log()[before..]);
    assert!(read.contains("quarter=2"), "{read}");
    assert!(!read.contains("quarter=3"), "{read}");
    // And one that says it changed.
    let before = logged.log().len();
    let mut edit = document.edit();
    edit.musical_context_content_changed(CONTEXT, None, ContentUpdateFlags::empty());
    edit.restore(
        &script("host_read context 1 20 0 0 0\n"),
        PersistentId::new("script").expect("an id"),
        None,
    );
    assert!(get(edit.finish()).is_ok());
    let read = tempo(&logged.log()[before..]);
    assert!(read.contains("quarter=3"), "{read}");
}

fn drops_in_every_order_leave_the_header_s_order_in_the_server() {
    // 0: the plugin, 1: its bound value, 2: the document, 3: the initialization.
    for order in [
        [0, 1, 2, 3],
        [3, 2, 1, 0],
        [2, 0, 3, 1],
        [1, 3, 0, 2],
        [2, 3, 1, 0],
        [3, 0, 2, 1],
    ] {
        let plugin_files = PluginFiles::ara_shell();
        let (logged, mut plugin) = LoggingServer::new(&plugin_files);
        let services = services();
        let init = initialized(&plugin);
        let document = document(&init, &services);
        let bound = get(plugin.bind_ara(&document, RENDERER, RENDERER));
        let mut all: [Option<Box<dyn std::any::Any>>; 4] = [
            Some(Box::new(plugin)),
            Some(Box::new(bound)),
            Some(Box::new(document)),
            Some(Box::new(init)),
        ];
        for one in order {
            all[one] = None;
        }
        let log = logged.log();
        let calls = calls(&log);
        let controller = position(&calls, "destroyDocumentController");
        let uninitialize = position(&calls, "uninitialize");
        assert!(controller < uninitialize, "{order:?}: {calls:?}");
        // The server is as it was before the document: it makes another.
        let plugin = load(&logged.server, &plugin_files, Format::Clap);
        let init = initialized(&plugin);
        let again = self::document(&init, &services);
        get(again.close());
    }
}

fn a_killed_server_answers_gone() {
    let (plugin_files, server) = (PluginFiles::ara_shell(), server());
    let mut plugin = load(&server, &plugin_files, Format::Clap);
    let services = services();
    let init = initialized(&plugin);
    let mut document = document(&init, &services);
    let mut bound = get(plugin.bind_ara(&document, RENDERER, RENDERER));
    let times = document.head_tail_times(REGION).expect("a region");
    assert!(times.get().is_some());
    server.kill();
    let gone = |error: client::tutti_ara::Error| {
        assert_eq!(error.kind(), ErrorKind::Gone, "{error}");
    };
    gone(answer(document.store(None)).expect_err("a store"));
    assert_eq!(times.get(), None, "the server is gone");
    let mut edit = document.edit();
    edit.destroy_playback_region(REGION);
    gone(answer(edit.finish()).expect_err("a finish"));
    gone(
        answer(
            plugin
                .ara_playback_renderer(&mut bound)
                .expect("assigned")
                .add_region(REGION),
        )
        .expect_err("a region"),
    );
    let (document, error) = answer(document.close())
        .expect_err("nothing closed it")
        .into_parts();
    gone(error);
    assert!(document.is_some(), "the document comes back");
    drop((document, bound, plugin, init));
}

fn an_archive_past_the_limit_is_refused_by_name() {
    let plugin_files = PluginFiles::ara_shell();
    let (logged, plugin) = LoggingServer::new(&plugin_files);
    let services = services();
    let mut document = document(&initialized(&plugin), &services);
    let before = logged.log().len();
    let mut edit = document.edit();
    let archive = vec![0; tutti_plugin_wire::MAX_MESSAGE];
    edit.restore(&archive, PersistentId::new("long").expect("an id"), None);
    edit.destroy_playback_region(REGION);
    let outcome = get(edit.finish());
    let [(0, error)] = &outcome.errors[..] else {
        panic!("{:?}", outcome.errors);
    };
    assert_eq!(error.kind(), ErrorKind::InvalidInput);
    assert!(
        error
            .to_string()
            .contains(&tutti_plugin_wire::MAX_MESSAGE.to_string()),
        "{error}"
    );
    let log = logged.log();
    assert_eq!(
        calls(&log[before..]),
        [
            "beginEditing",
            "destroyPlaybackRegion",
            "endEditing",
            "notifyModelUpdates"
        ]
    );
}

fn an_open_edit_leaves_the_server_to_other_requests() {
    let (plugin_files, server) = (PluginFiles::ara_shell(), server());
    let plugin = load(&server, &plugin_files, Format::Clap);
    let services = services();
    let init = initialized(&plugin);
    let mut one = document(&init, &services);
    let mut edit = one.edit();
    edit.destroy_playback_region(REGION);
    // All of these are answered while the cycle is open.
    let mut other = load(&server, &plugin_files, Format::Vst3);
    let init_other = initialized(&other);
    let mut two = document(&init_other, &services);
    let mut bound = get(other.bind_ara(&two, RENDERER, RENDERER));
    get(other
        .ara_playback_renderer(&mut bound)
        .expect("assigned")
        .add_region(REGION));
    get(two.store(None));
    let ports = get(other.ports());
    assert_eq!(ports.audio_outputs.len(), 1);
    edit.destroy_audio_modification(MODIFICATION);
    edit.destroy_audio_source(SOURCE);
    let outcome = get(edit.finish());
    assert!(outcome.is_ok(), "{:?}", outcome.errors);
}

/// The next event of `document` that `pick` accepts, after a `notifyModelUpdates`.
fn told(
    document: &mut client::ara::DocumentController,
    pick: impl Fn(&Event) -> bool,
) -> Option<Event> {
    document.notify_model_updates();
    // What the plug-in told arrives before the answer to a call made after it.
    get(document.preserves_source_signal(MODIFICATION));
    document.events().find(pick)
}

fn what_the_plugin_says_is_read_back() {
    let (plugin_files, server) = (PluginFiles::ara_shell(), server());
    let plugin = load(&server, &plugin_files, Format::Clap);
    let services = services();
    let init = initialized(&plugin);
    assert_eq!(init.factory().factory_id().to_string(), FACTORY_ID);
    let mut document = document(&init, &services);
    configure(
        &mut document,
        "algorithms 2\n\
         algorithm 0 org.example.fast Fast\n\
         algorithm 1 org.example.fine Fine\n\
         algorithm_of 1 1\n\
         licensed 1\n\
         preserving 1 1\n\
         chunk_id org.example.chunk\n\
         chunk_open 1\n\
         content source 1 20 1 2 3 -1 1\n\
         notify analysis 1 1 0.5\n\
         notify source 1 1 1.0 2.0 0\n",
    );
    let algorithms = get(document.processing_algorithms());
    let names: Vec<String> = algorithms
        .iter()
        .map(|a| a.as_ref().expect("readable").1.name.clone())
        .collect();
    assert_eq!(names, ["Fast", "Fine"]);
    let chosen = get(document.algorithm_for(SOURCE));
    assert_eq!(chosen, algorithms[1].as_ref().expect("readable").0);
    assert!(get(document.is_licensed(&[], TransformationFlags::empty())));
    assert!(get(document.preserves_source_signal(MODIFICATION)));
    assert!(get(document.analysis_incomplete::<TempoEntry>(SOURCE)));
    let content = get(document.content::<TempoEntry, _>(SOURCE, None)).expect("available");
    assert_eq!(content.grade, ContentGrade::Adjusted);
    let quarters: Vec<f64> = content
        .events
        .iter()
        .map(|event| event.as_ref().expect("readable").quarter.get())
        .collect();
    assert_eq!(quarters, [0.0, 1.0, 2.0]);
    let (chunk, bytes) = get(document.store_audio_file_chunk(SOURCE));
    assert_eq!(chunk.document_archive_id.as_str(), "org.example.chunk");
    assert!(chunk.open_automatically);
    assert_eq!(u64::try_from(bytes.len()), Ok(chunk.bytes));

    let changed = told(&mut document, |event| {
        matches!(
            event,
            Event::ModelUpdate(ModelUpdate::AudioSource { id: SOURCE, .. })
        )
    });
    assert!(changed.is_some());
    let notices = document.take_notices();
    let [analysis] = &notices.analysis[..] else {
        panic!("{:?}", notices.analysis);
    };
    assert_eq!(analysis.source, SOURCE);
    assert_eq!(analysis.state, AnalysisState::Updated);
    assert_eq!(analysis.progress.get(), 0.5);
}

/// Where an app's `open`, or its reader's drop, says it has begun, and waits to be let on.
#[derive(Clone)]
struct PausePoint {
    entered: mpsc::Sender<()>,
    go: Arc<Mutex<mpsc::Receiver<()>>>,
}

impl PausePoint {
    fn wait(&self) {
        let _ = self.entered.send(());
        // A case that is over has let go of the other end.
        let _ = self.go.lock().expect("the gate").recv_timeout(LIMIT);
    }
}

/// An app's audio that waits in `open`, or in a reader's drop, and says which readers it dropped.
struct SlowSource {
    open: Option<PausePoint>,
    drop: Option<PausePoint>,
    dropped: mpsc::Sender<()>,
}

/// A reader of [`SlowSource`]'s. The waiting drop is a reader's alone: the access is dropped by
/// whichever thread lets go of the services last, which may be the test's own, with nobody else to
/// let it on.
struct SlowReader {
    drop: Option<PausePoint>,
    dropped: mpsc::Sender<()>,
}

/// The test's ends of a [`SlowSource`].
struct SlowSourceControl {
    entered: mpsc::Receiver<()>,
    go: mpsc::Sender<()>,
    dropped: mpsc::Receiver<()>,
}

/// A [`SlowSource`] that waits in `open`, or else in a drop.
fn slow(in_open: bool) -> (SlowSource, SlowSourceControl) {
    let (entered, inside) = mpsc::channel();
    let (go, gone_on) = mpsc::channel();
    let (dropped, after) = mpsc::channel();
    let gate = PausePoint {
        entered,
        go: Arc::new(Mutex::new(gone_on)),
    };
    let app = SlowSource {
        open: in_open.then(|| gate.clone()),
        drop: (!in_open).then_some(gate),
        dropped,
    };
    let watch = SlowSourceControl {
        entered: inside,
        go,
        dropped: after,
    };
    (app, watch)
}

impl AudioAccess for SlowSource {
    fn open(&self, _: AudioSourceId, _: ReaderFormat) -> Result<Box<dyn AudioReader>, ReadError> {
        if let Some(gate) = &self.open {
            gate.wait();
        }
        Ok(Box::new(SlowReader {
            drop: self.drop.clone(),
            dropped: self.dropped.clone(),
        }))
    }
}

impl AudioReader for SlowReader {
    fn read(&mut self, _: FrameOffset, _: &mut AudioBuffers<'_>) -> Result<(), ReadError> {
        Ok(())
    }
}

impl Drop for SlowReader {
    fn drop(&mut self) {
        if let Some(gate) = self.drop.take() {
            gate.wait();
        }
        let _ = self.dropped.send(());
    }
}

/// A document whose app's audio is `app`, and whose plugin makes a reader of the source when its access is enabled.
fn reading(
    initialized: &client::ara::Initialized,
    app: SlowSource,
) -> client::ara::DocumentController {
    let services = HostServices::builder(app).build();
    let mut document = document(initialized, &services);
    configure(&mut document, "hold_readers 1\n");
    document
}

fn a_killed_server_drops_the_app_s_readers() {
    let (plugin_files, server) = (PluginFiles::ara_shell(), server());
    let plugin = load(&server, &plugin_files, Format::Clap);
    let (app, watch) = slow(true);
    let mut document = reading(&initialized(&plugin), app);
    watch.go.send(()).expect("the open goes through");
    get(document.enable_samples_access(SOURCE));
    assert!(watch.dropped.try_recv().is_err(), "dropped while in use");
    server.kill();
    watch.dropped.recv_timeout(LIMIT).expect("dropped");
}

fn a_server_killed_inside_the_app_s_open_answers_gone() {
    let (plugin_files, server) = (PluginFiles::ara_shell(), server());
    let plugin = load(&server, &plugin_files, Format::Clap);
    let (app, watch) = slow(true);
    let mut document = reading(&initialized(&plugin), app);
    let enabling = document.enable_samples_access(SOURCE);
    watch.entered.recv_timeout(LIMIT).expect("the open begins");
    server.kill();
    let error = answer(enabling).expect_err("no server");
    assert_eq!(error.kind(), ErrorKind::Gone, "{error}");
    watch.go.send(()).expect("waited for");
    // The reader the open made, for no server.
    watch.dropped.recv_timeout(LIMIT).expect("dropped");
}

fn a_document_dropped_inside_the_app_s_open_does_not_wait_for_it() {
    let (plugin_files, server) = (PluginFiles::ara_shell(), server());
    let plugin = load(&server, &plugin_files, Format::Clap);
    let (app, watch) = slow(true);
    let init = initialized(&plugin);
    let mut document = reading(&init, app);
    let enabling = document.enable_samples_access(SOURCE);
    watch.entered.recv_timeout(LIMIT).expect("the open begins");
    // The open waits for this thread.
    drop(enabling);
    drop(document);
    assert!(watch.dropped.try_recv().is_err());
    watch.go.send(()).expect("waited for");
    watch.dropped.recv_timeout(LIMIT).expect("dropped");
    drop(document_of(&init));
}

/// A document of the usual services.
fn document_of(initialized: &client::ara::Initialized) -> client::ara::DocumentController {
    document(initialized, &services())
}

fn a_server_waiting_for_the_app_s_audio_does_not_outlive_its_handles() {
    let plugin_files = PluginFiles::ara_shell();
    let (logged, plugin) = LoggingServer::new(&plugin_files);
    let (app, watch) = slow(true);
    let init = initialized(&plugin);
    let mut document = reading(&init, app);
    let enabling = document.enable_samples_access(SOURCE);
    watch.entered.recv_timeout(LIMIT).expect("the open begins");
    let LoggingServer { server, dir, .. } = logged;
    drop((enabling, document, init, plugin, server));
    ended(dir, "the app's audio being opened");
    // The thread that was in the app finds its server gone, and drops the reader.
    watch.go.send(()).expect("waited for");
    watch.dropped.recv_timeout(LIMIT).expect("dropped");
}

/// The reader's drop is part of the call that ends it: the app is in it, and the answer has not come.
fn an_answer_that_ends_a_reader_comes_after_the_app_s_is_dropped() {
    let (plugin_files, server) = (PluginFiles::ara_shell(), server());
    let plugin = load(&server, &plugin_files, Format::Clap);
    for destroying in [false, true] {
        let (app, watch) = slow(false);
        let mut document = reading(&initialized(&plugin), app);
        get(document.enable_samples_access(SOURCE));
        let ending: Box<dyn FnOnce()> = if destroying {
            let mut edit = document.edit();
            edit.destroy_playback_region(REGION);
            edit.destroy_audio_modification(MODIFICATION);
            edit.destroy_audio_source(SOURCE);
            let mut finished = edit.finish();
            watch.entered.recv_timeout(LIMIT).expect("the drop begins");
            assert!(matches!(
                finished.try_wait(),
                Err(client::TryWaitError::Pending)
            ));
            Box::new(move || assert!(get(finished).is_ok()))
        } else {
            let mut disabled = document.disable_samples_access(SOURCE);
            watch.entered.recv_timeout(LIMIT).expect("the drop begins");
            assert!(matches!(
                disabled.try_wait(),
                Err(client::TryWaitError::Pending)
            ));
            Box::new(move || get(disabled))
        };
        watch.go.send(()).expect("waited for");
        ending();
        watch.dropped.try_recv().expect("dropped by then");
    }
}

fn a_document_reads_the_app_s_audio_with_as_many_threads_as_asked_for_up_to_a_limit() {
    let (plugin_files, server) = (PluginFiles::ara_shell(), server());
    let plugin = load(&server, &plugin_files, Format::Clap);
    let services = services();
    let most = NonZeroUsize::new(client::ara::Initialized::MAX_AUDIO_THREADS).expect("some");
    let init = initialized(&plugin).with_audio_threads(most.saturating_add(1));
    let refused = answer(init.create_controller(services.clone(), &DocumentProperties::new()));
    let error = refused.expect_err("too many");
    assert_eq!(error.kind(), ErrorKind::InvalidInput, "{error}");
    // The server took no part, and goes on.
    let init = init.with_audio_threads(most);
    let (app, watch) = slow(true);
    let mut document = reading(&init, app);
    watch.go.send(()).expect("the open goes through");
    get(document.enable_samples_access(SOURCE));
    get(document.disable_samples_access(SOURCE));
    watch.dropped.try_recv().expect("dropped by then");
}

/// The handle that a refused close of an initialization gives back.
#[track_caller]
fn still_in_use(
    failed: client::ara::CloseError<client::ara::Initialized>,
) -> client::ara::Initialized {
    assert_eq!(
        failed.error().kind(),
        client::tutti_ara::ErrorKind::Busy,
        "{}",
        failed.error()
    );
    failed.into_inner().expect("the initialization comes back")
}

fn an_initialization_with_a_document_is_not_closed() {
    let (plugin_files, server) = (PluginFiles::ara_shell(), server());
    let plugin = load(&server, &plugin_files, Format::Clap);
    let services = services();
    let init = initialized(&plugin);
    let document = document(&init, &services);
    let init = still_in_use(answer(init.close()).expect_err("closed under its document"));
    drop(document);
    assert!(get(init.close()).is_none());
}

/// The app has let go of the document, and the server has it still for the plug-in bound to it.
fn an_initialization_whose_released_document_a_plugin_is_bound_to_is_not_closed() {
    let (plugin_files, server) = (PluginFiles::ara_shell(), server());
    let mut plugin = load(&server, &plugin_files, Format::Clap);
    let services = services();
    let init = initialized(&plugin);
    let document = document(&init, &services);
    let bound = get(plugin.bind_ara(&document, RENDERER, RENDERER));
    drop(document);
    let init = still_in_use(answer(init.close()).expect_err("closed under a bound plug-in"));
    get(plugin.close());
    drop(bound);
    assert!(get(init.close()).is_none());
}

fn what_a_plugin_tells_runs_the_notify_of_its_host() {
    let (plugin_files, server) = (PluginFiles::ara_shell(), server());
    let (woken, wakes) = mpsc::channel();
    let host = Host::new("ara", "1").with_notify(move || {
        let _ = woken.send(());
    });
    let (plugin, _reports) = get(server.load(
        PluginSource::new(plugin_files.file(Format::Clap)).with_id(shell_id(Format::Clap)),
        &host,
    ));
    let services = services();
    let mut document = document(&initialized(&plugin), &services);
    // Restored by a cycle that is dropped, which ends it and tells nothing: the plug-in has the notification queued for
    // the next notifyModelUpdates.
    let mut edit = document.edit();
    edit.restore(
        &script("notify source 1 0 0 0 0\n"),
        PersistentId::new("script").expect("an id"),
        None,
    );
    drop(edit);
    // Answered after the document's calls, and with no wake of its own: every wake of theirs has run by then.
    let mut quiet = load(&server, &plugin_files, Format::Vst3);
    get(quiet.ports());
    while wakes.try_recv().is_ok() {}
    document.notify_model_updates();
    wakes.recv_timeout(LIMIT).expect("a wake for what was told");
    get(quiet.ports());
    assert!(
        document
            .events()
            .any(|e| matches!(e, Event::ModelUpdate(_)))
    );
}

/// Returns once the server of `dir` has ended: it keeps the file there locked while it runs.
fn ended(dir: tempfile::TempDir, pending: &str) {
    let alive = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(dir.path().join("alive"))
        .expect("the server made the file");
    let (locked, lock) = mpsc::channel();
    std::thread::spawn(move || {
        alive.lock().expect("a lock");
        let _ = locked.send(());
    });
    lock.recv_timeout(LIMIT)
        .unwrap_or_else(|_| panic!("the server still runs, with {pending} waiting"));
}

/// A request the server never answers is no handle of its own: with every handle dropped the server is killed.
fn a_request_waiting_for_a_hung_server_does_not_keep_it_running() {
    let hangs = PluginFiles::fault("hang");
    let fault = PluginId::Clap(ClapId::new("tutti.fault".to_owned()).expect("an id"));
    for pending in [
        "a controller being created",
        "an initialization being closed",
        "a document being closed",
    ] {
        let plugin_files = PluginFiles::ara_shell();
        let (logged, plugin) = LoggingServer::new(&plugin_files);
        let services = services();
        let init = initialized(&plugin);
        let document = (pending == "a document being closed").then(|| document(&init, &services));
        // The server's main thread goes into this load and stays there: nothing sent from here on is answered.
        let loading = logged.server.load(
            PluginSource::new(hangs.file(Format::Clap)).with_id(fault.clone()),
            &Host::new("ara", "1"),
        );
        let waiting: Box<dyn std::any::Any> = match (pending, document) {
            (_, Some(document)) => {
                drop(init);
                Box::new(document.close())
            }
            ("an initialization being closed", None) => Box::new(init.close()),
            (_, None) => {
                let creating = init.create_controller(services.clone(), &DocumentProperties::new());
                drop(init);
                Box::new(creating)
            }
        };
        let LoggingServer { server, dir, .. } = logged;
        drop((waiting, loading, plugin, server));
        ended(dir, pending);
    }
}
