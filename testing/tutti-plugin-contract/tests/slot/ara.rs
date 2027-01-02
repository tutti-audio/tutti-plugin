//! A plugin bound to an ARA document before it is installed, with the ARA test plugin.
//!
//! That plugin has no audio ports, no parameters and no state, so what these trials see is that
//! its blocks run, and whether the bound instance is still there: its editor view answers for as
//! long as it is.

use tutti_buffers::ChannelCount;
use tutti_plugin_client::tutti_ara::{
    AssertMode, AudioAccess, AudioModificationId, AudioModificationProperties, AudioReader,
    AudioSourceId, AudioSourceProperties, DocumentProperties, ErrorKind as AraErrorKind,
    Generation, HostServices, MusicalContextId, MusicalContextProperties, PersistentId,
    PlaybackRegionId, PlaybackRegionProperties, ReadError, ReaderFormat, RegionSequenceId,
    RegionSequenceProperties, Roles, TimeRange, ViewSelection,
};
use tutti_units::Seconds;

use super::*;

const SOURCE: AudioSourceId = AudioSourceId::new(1);
const MODIFICATION: AudioModificationId = AudioModificationId::new(1);
const CONTEXT: MusicalContextId = MusicalContextId::new(1);
const SEQUENCE: RegionSequenceId = RegionSequenceId::new(1);
const REGION: PlaybackRegionId = PlaybackRegionId::new(1);

/// The app's audio, which nothing here reads.
struct NoAudio;

impl AudioAccess for NoAudio {
    fn open(&self, _: AudioSourceId, _: ReaderFormat) -> Result<Box<dyn AudioReader>, ReadError> {
        Err(ReadError::new("these trials read no audio"))
    }
}

/// The objects of the song, in an edit of either hosting: the two have the same names. `check`
/// takes what each call answers, which in a server comes with the end of the edit.
macro_rules! song {
    ($edit:ident, $check:expr) => {{
        $check($edit.create_musical_context(CONTEXT, &MusicalContextProperties::new()));
        $check($edit.create_region_sequence(SEQUENCE, &RegionSequenceProperties::new(CONTEXT)));
        $check($edit.create_audio_source(
            SOURCE,
            &AudioSourceProperties::new(
                PersistentId::new("source").expect("an id"),
                Samples::new(48_000),
                SampleRate::HZ_48000,
                ChannelCount::STEREO,
            ),
        ));
        $check($edit.create_audio_modification(
            MODIFICATION,
            SOURCE,
            &AudioModificationProperties::new(PersistentId::new("modification").expect("an id")),
        ));
        $check($edit.create_playback_region(
            REGION,
            MODIFICATION,
            &PlaybackRegionProperties::new(
                SEQUENCE,
                TimeRange::new(Seconds::new(0.0), Seconds::new(1.0)),
                TimeRange::new(Seconds::new(0.0), Seconds::new(1.0)),
            ),
        ));
    }};
}

/// The ARA test plugin's file and class.
fn shell(files: &PluginFiles, format: Format) -> PluginSource {
    let id = match format {
        Format::Clap => {
            PluginId::Clap(ClapId::new("org.example.ara-test.clap".to_owned()).expect("an id"))
        }
        _ => PluginId::Vst3(ClassUid::from(*b"ARATESTV3AUDIO\0\x01")),
    };
    PluginSource::new(files.file(format)).with_id(id)
}

/// A slot's setup for the ARA test plugin, from an instance that is not bound: a bound one must
/// not have been asked for its ports before.
fn shell_setup(files: &PluginFiles, format: Format) -> Setup {
    let main = MainThreadMarker::new().expect("a trial runs on the main thread");
    let mut plugin = host::Plugin::load(shell(files, format), &test_host(), main)
        .wait()
        .expect("loads");
    let layout = Layout::default_for(&plugin.ports().expect("ports"));
    let block = MaxBlock::new(Samples::new(FRAMES)).expect("a block");
    Setup::new(SampleRate::HZ_44100, block, layout)
}

/// One block of silence, on a thread of its own: it must run.
fn runs<P: Instance>(processor: &mut SlotProcessor<P, f32>, layout: &Layout) {
    std::thread::scope(|scope| {
        let audio = scope.spawn(|| {
            let silence = [0.0_f32; FRAMES * 8];
            let inputs: Vec<_> = layout
                .inputs()
                .iter()
                .flatten()
                .map(|map| {
                    let length = FRAMES * map.channels().count();
                    Planes::new(&silence[..length], map.channels()).expect("planes")
                })
                .collect();
            let mut buffers: Vec<_> = layout
                .outputs()
                .iter()
                .flatten()
                .map(|map| {
                    (
                        vec![0.0_f32; FRAMES * map.channels().count()],
                        map.channels(),
                    )
                })
                .collect();
            let mut outputs: Vec<_> = buffers
                .iter_mut()
                .map(|(samples, channels)| PlanesMut::new(samples, *channels).expect("planes"))
                .collect();
            let playing = processor.try_begin().expect("a plugin");
            let mut out = Output::new(&Capacity::default());
            let block = Process::new(Samples::new(FRAMES))
                .audio_in(&inputs)
                .audio_out(&mut outputs);
            playing
                .process_deadline(block, Instant::now() + LIMIT, &mut out)
                .expect("a block");
        });
        audio.join().expect("a block");
    });
}

/// Asks the editor view of one bound instance.
type View = Box<dyn FnMut() -> Result<(), AraErrorKind>>;

/// A server lets go of an instance a moment after the slot does.
fn gone(view: &mut View) {
    let start = Instant::now();
    while view().is_ok() && start.elapsed() < LIMIT {
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(view(), Err(AraErrorKind::Gone));
}

/// What the slot does with a bound instance, which its view asks. `bound` makes another instance,
/// bound to the same document, and its view.
fn a_bound_plugin_in_a_slot<P: Instance>(
    slot: &mut PluginSlot<P>,
    setup: &Setup,
    first: (P, View),
    mut bound: impl FnMut() -> (P, View),
) {
    let (plugin, mut view) = first;
    install(slot, plugin);
    let mut processor = slot.processor();
    runs(&mut processor, &setup.layout);
    assert_eq!(view(), Ok(()), "installed");

    // Deactivated and activated again, as for a restart the plugin asks for.
    let mut larger = setup.clone();
    larger.max_block = MaxBlock::new(Samples::new(2 * FRAMES)).expect("a block");
    let call = slot.configure(larger).expect("asked");
    slot.wait(call).expect("configured");
    runs(&mut processor, &setup.layout);
    assert_eq!(view(), Ok(()), "configured");

    let call = slot.save().expect("asked");
    let saved = slot.wait(call).expect("saved");
    runs(&mut processor, &setup.layout);
    assert_eq!(view(), Ok(()), "saved");

    let mut newer = slot.processor();
    runs(&mut newer, &setup.layout);
    assert_eq!(view(), Ok(()), "a new processor");

    let call = slot.restore(&saved).expect("asked");
    let refused = slot.wait(call).expect("restored");
    assert!(refused.is_empty(), "{refused:?}");
    runs(&mut newer, &setup.layout);
    assert_eq!(view(), Ok(()), "restored");

    // Another instance in its place: the first one is gone, and its binding with it.
    let (other, mut other_view) = bound();
    let call = slot.replace(other, setup.clone()).expect("asked");
    slot.wait(call).expect("replaced");
    runs(&mut slot.processor(), &setup.layout);
    assert_eq!(other_view(), Ok(()), "replaced");
    gone(&mut view);

    let call = slot.remove().expect("asked");
    slot.wait(call).expect("removed");
    gone(&mut other_view);
}

pub(crate) fn a_bound_plugin_stays_in_its_slot(format: Format) {
    let files = PluginFiles::ara_shell();
    let setup = shell_setup(&files, format);
    let main = MainThreadMarker::new().expect("a trial runs on the main thread");
    let load = || {
        host::Plugin::load(shell(&files, format), &test_host(), main)
            .wait()
            .expect("loads")
    };
    let first = load();
    let initialized = first
        .ara_factory(main)
        .expect("a factory")
        .expect("the test plugin has ARA")
        .initialize(main, Generation::V2_3Final, AssertMode::Count)
        .expect("ARA starts");
    let mut document = initialized
        .create_controller(
            main,
            HostServices::builder(NoAudio).build(),
            &DocumentProperties::new().with_name("song"),
        )
        .expect("a document");
    let mut edit = document.edit().expect("an edit");
    song!(edit, |answer: Result<_, _>| answer.expect("taken"));
    edit.finish();

    let bind = |mut plugin: host::Plugin| {
        let roles = Roles::PLAYBACK_RENDERER | Roles::EDITOR_VIEW;
        let mut bound = plugin.bind_ara(&document, roles, roles).expect("it binds");
        plugin
            .ara_playback_renderer(&mut bound)
            .expect("the role")
            .add_region(REGION)
            .expect("the region is added");
        let view: View = Box::new(move || {
            let mut view = bound.editor_view().expect("the role");
            view.notify_selection(&ViewSelection::new())
                .map_err(|error| error.kind())
        });
        (plugin, view)
    };
    let (notifiers, tick) = Notifiers::new();
    std::thread::spawn(move || tick.expect("a tick").run());
    let mut slot = PluginSlot::in_process(setup.clone(), &notifiers, test_host()).0;
    a_bound_plugin_in_a_slot(&mut slot, &setup, bind(first), || bind(load()));
}

/// Waits for the answer of a server's call.
fn get<T, E: std::fmt::Display>(mut reply: tutti_plugin_client::Reply<T, E>) -> T {
    reply
        .wait_timeout(LIMIT)
        .unwrap_or_else(|error| panic!("{error}"))
}

pub(crate) fn a_bound_plugin_stays_in_its_slot_in_a_server(format: Format) {
    let files = PluginFiles::ara_shell();
    let setup = shell_setup(&files, format);
    // A server, and a document in it.
    let song = || {
        let server = server();
        let first = get(server.load(shell(&files, format), &test_host()));
        let factory = get(first.0.ara_factory()).expect("the test plugin has ARA");
        let initialized = get(factory.initialize(Generation::V2_3Final, AssertMode::Count));
        let mut document = get(initialized.create_controller(
            HostServices::builder(NoAudio).build(),
            &DocumentProperties::new().with_name("song"),
        ));
        let mut edit = document.edit();
        song!(edit, |()| {});
        let outcome = get(edit.finish());
        assert!(outcome.is_ok(), "{:?}", outcome.errors);
        (server, first, initialized, document)
    };
    let bind = |(mut plugin, reports): Served,
                document: &tutti_plugin_client::ara::DocumentController| {
        let roles = Roles::PLAYBACK_RENDERER | Roles::EDITOR_VIEW;
        let mut bound = get(plugin.bind_ara(document, roles, roles));
        get(plugin
            .ara_playback_renderer(&mut bound)
            .expect("the role")
            .add_region(REGION));
        let view: View = Box::new(move || {
            let mut view = bound.editor_view().expect("the role");
            let mut reply = view.notify_selection(&ViewSelection::new());
            match reply.wait_timeout(LIMIT) {
                Ok(()) => Ok(()),
                Err(tutti_plugin_client::WaitTimeoutError::Failed(error)) => Err(error.kind()),
                Err(error) => panic!("no answer: {error}"),
            }
        });
        ((plugin, reports), view)
    };
    let load = |server: &Server| get(server.load(shell(&files, format), &test_host()));

    let (server, first, _initialized, document) = song();
    let mut slot = PluginSlot::<Served>::new(setup.clone(), notifiers());
    a_bound_plugin_in_a_slot(&mut slot, &setup, bind(first, &document), || {
        bind(load(&server), &document)
    });

    // The server ends: the instance is gone with it, and the app binds a new one of a new server.
    let (plugin, mut view) = bind(load(&server), &document);
    install(&mut slot, plugin);
    server.kill();
    let start = Instant::now();
    while !std::iter::from_fn(|| slot.try_next_event())
        .any(|event| matches!(event, SlotEvent::Ended(_)))
    {
        assert!(start.elapsed() < LIMIT, "the end was not said");
        std::thread::sleep(Duration::from_millis(5));
    }
    gone(&mut view);
    assert!(slot.is_empty());
    let (_server, first, _initialized, document) = song();
    let (plugin, mut view) = bind(first, &document);
    install(&mut slot, plugin);
    runs(&mut slot.processor(), &setup.layout);
    assert_eq!(view(), Ok(()), "after a crash");
}
