//! Every call of the API with arguments that tell it from every other, in both hostings: the test plug-in logs what it
//! is called with, and each hosting's log is what this file writes out, and the other's.

use libloading::Library;
use tutti_music::{Note as Pitch, TimeSignature};
use tutti_plugin_contract::{Format, Rig};
use tutti_plugin_host::tutti_ara::{
    AudioModificationId, AudioModificationProperties, AudioSourceId, AudioSourceProperties,
    BarSignature, ChannelArrangement, Chord, ContentAccess, ContentGrade, ContentTypeId,
    ContentUpdateFlags, DocumentProperties, HostContentEvent, HostContentRequest,
    HostContentSource, HostContentSubject, HostServices, KeySignature, MusicalContextId,
    MusicalContextProperties, Note, PersistentId, PlaybackRegionProperties, RegionSequenceId,
    RegionSequenceProperties, Roles, TempoEntry, TimeRange, TransformationFlags, Tuning,
    ViewSelection, rgb::Rgb,
};
use tutti_units::{Beat, Cents, Hz, Normalized, SampleRate, Samples, Seconds};

use crate::hosting::{Document, Hosting, Initialized};
use crate::server::{log_of, logging_server, script};
use crate::support::{NoAudio, REGION, shell};

const CONTEXT: MusicalContextId = MusicalContextId::new(1);
const SEQUENCE: RegionSequenceId = RegionSequenceId::new(1);
const SOURCE: AudioSourceId = AudioSourceId::new(1);
const MODIFICATION: AudioModificationId = AudioModificationId::new(1);
const CLONE: AudioModificationId = AudioModificationId::new(2);
/// A source with no modification.
const SPARE: AudioSourceId = AudioSourceId::new(2);

/// The six content types, by the header's numbers.
const TYPES: [i32; 6] = [10, 20, 21, 31, 42, 45];

fn id(text: &str) -> PersistentId<'_> {
    PersistentId::new(text).expect("an id")
}

fn range<D>(start: f64, duration: f64) -> TimeRange<D> {
    TimeRange::new(Seconds::new(start), Seconds::new(duration))
}

/// What the app knows of the musical context and of the audio source, of every type: two events each, each figure
/// computed from `n`, 1 for the context and 2 for the source, and the event's index. The tempo map is a whole one, as
/// the header has it, so that the context's bars, keys and chords are read.
struct Song;

struct Events(Vec<HostContentEvent>);

impl HostContentSource for Events {
    fn len(&self) -> usize {
        self.0.len()
    }

    fn event(&mut self, index: usize) -> Option<HostContentEvent> {
        self.0.get(index).cloned()
    }
}

fn event(content: ContentTypeId, n: u8, i: u8) -> HostContentEvent {
    let k = 10 * i32::from(n) + i32::from(i);
    let x = Seconds::new(f64::from(n) * f64::from(i));
    let at = Beat::new(2.0 * f64::from(n) * f64::from(i));
    let used: [bool; 12] = std::array::from_fn(|semitone| semitone < usize::from(n));
    match content {
        ContentTypeId::Notes => HostContentEvent::Note(
            Note::new(x, Seconds::new(0.5))
                .with_pitch(
                    Hz::new(100.0 * f64::from(k)),
                    Pitch::from_semitones_above_c0(48 + k).expect("a pitch"),
                )
                .with_volume(Normalized::clamped(0.25 * f64::from(n))),
        ),
        ContentTypeId::TempoEntries => HostContentEvent::Tempo(TempoEntry::new(x, at)),
        ContentTypeId::BarSignatures => HostContentEvent::Bar(BarSignature::new(
            TimeSignature::from_numbers(u32::from(n + i) + 4, 8).expect("a meter"),
            at,
        )),
        ContentTypeId::StaticTuning => HostContentEvent::Tuning(
            Tuning::new(
                Hz::new(430.0 + f64::from(k)),
                k,
                std::array::from_fn(|semitone| Cents::new(f64::from(n) * semitone as f64)),
            )
            .with_name(format!("tuning{k}")),
        ),
        ContentTypeId::KeySignatures => {
            HostContentEvent::Key(KeySignature::new(k, used, at).with_name(format!("key{k}")))
        }
        _ => HostContentEvent::Chord(
            Chord::new(k, k + 1, [1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0], at)
                .with_name(format!("chord{k}")),
        ),
    }
}

impl ContentAccess for Song {
    fn grade(&mut self, subject: HostContentSubject, _: ContentTypeId) -> Option<ContentGrade> {
        Some(match subject {
            HostContentSubject::MusicalContext(_) => ContentGrade::Adjusted,
            _ => ContentGrade::Approved,
        })
    }

    fn reader(
        &mut self,
        request: HostContentRequest,
        content: ContentTypeId,
    ) -> Option<Box<dyn HostContentSource>> {
        let n = match request {
            HostContentRequest::MusicalContext { .. } => 1,
            _ => 2,
        };
        Some(Box::new(Events(
            (0..2).map(|i| event(content, n, i)).collect(),
        )))
    }
}

/// The script that has the plug-in read the app's content of every type, and offer its own of every type of every
/// object: one event of the source's at grade 1, two of the modification's at 2 and three of the region's at 3.
fn settings() -> Vec<u8> {
    let mut lines = String::from(
        "algorithms 2\n\
         algorithm 0 org.example.fast Fast\n\
         algorithm 1 org.example.fine Fine\n\
         algorithm_of 1 1\n\
         licensed 1\n",
    );
    for content in TYPES {
        for (of, n) in [("source", 1), ("modification", 2), ("region", 3)] {
            lines += &format!("content {of} 1 {content} 1 {n} {n} -1 0\n");
        }
    }
    for of in ["context", "source"] {
        for content in TYPES {
            lines += &format!("host_read {of} 1 {content} 0 0 0\n");
        }
    }
    script(&lines)
}

/// The calls of the run, as the test plug-in logs them, bar the content it was asked for ([`asked`]). A ref is the
/// plug-in's own, its kind times `0x10000` and its number, so a line names the object the call was of.
#[rustfmt::skip]
const CALLS: &[&str] = &[
    "initialize gen=6 struct_size=*",
    "createDocumentController name=doc host_struct_size=88 props_struct_size=16",
    "getFactory",
    "beginEditing",
    "createMusicalContext ref=* name=context order=3 color=0.25,0.5,0.75 struct_size=*",
    "createRegionSequence ref=* context=0x10001 name=sequence order=4 color=0.125,0.25,0.5 struct_size=*",
    "createAudioSource ref=* name=audio persistentID=source sampleCount=48000 sampleRate=48000 channels=2 merits64=0 arrangementType=0 arrangementNull=1 struct_size=*",
    "createAudioSource ref=* name=NULL persistentID=spare sampleCount=100 sampleRate=48000 channels=1 merits64=0 arrangementType=0 arrangementNull=1 struct_size=*",
    "createAudioModification ref=* source=0x30001 name=take persistentID=modification struct_size=*",
    "createPlaybackRegion ref=* modification=0x40001 sequence=0x20001 musicalContext=0x0 flags=1 mod=0.25,1.5 play=2,1.25 name=region color=0.5,0.25,0.125 struct_size=*",
    "cloneAudioModification ref=* from=0x40001 name=copy persistentID=clone",
    "restoreObjectsFromArchive filter=none archive_id=script size=1077",
    "hostRead subject=context#1 type=10 available=1 grade=2 events=2",
    "hostEvent index=0 note f=1000 pitch=70 vol=0.25 start=0",
    "hostEvent index=1 note f=1100 pitch=71 vol=0.25 start=1",
    "hostRead subject=context#1 type=20 available=1 grade=2 events=2",
    "hostEvent index=0 tempo time=0 quarter=0",
    "hostEvent index=1 tempo time=1 quarter=2",
    "hostRead subject=context#1 type=21 available=1 grade=2 events=2",
    "hostEvent index=0 bar 5/8 at=0",
    "hostEvent index=1 bar 6/8 at=2",
    "hostRead subject=context#1 type=31 available=1 grade=2 events=2",
    "hostEvent index=0 tuning concert=440 root=10 o1=1 name=tuning10",
    "hostEvent index=1 tuning concert=441 root=11 o1=1 name=tuning11",
    "hostRead subject=context#1 type=42 available=1 grade=2 events=2",
    "hostEvent index=0 key root=10 used=1 name=key10 at=0",
    "hostEvent index=1 key root=11 used=1 name=key11 at=2",
    "hostRead subject=context#1 type=45 available=1 grade=2 events=2",
    "hostEvent index=0 chord root=10 bass=11 i4=0 name=chord10 at=0",
    "hostEvent index=1 chord root=11 bass=12 i4=0 name=chord11 at=2",
    "hostRead subject=source#1 type=10 available=1 grade=3 events=2",
    "hostEvent index=0 note f=2000 pitch=80 vol=0.5 start=0",
    "hostEvent index=1 note f=2100 pitch=81 vol=0.5 start=2",
    "hostRead subject=source#1 type=20 available=1 grade=3 events=2",
    "hostEvent index=0 tempo time=0 quarter=0",
    "hostEvent index=1 tempo time=2 quarter=4",
    "hostRead subject=source#1 type=21 available=1 grade=3 events=2",
    "hostEvent index=0 bar 6/8 at=0",
    "hostEvent index=1 bar 7/8 at=4",
    "hostRead subject=source#1 type=31 available=1 grade=3 events=2",
    "hostEvent index=0 tuning concert=450 root=20 o1=2 name=tuning20",
    "hostEvent index=1 tuning concert=451 root=21 o1=2 name=tuning21",
    "hostRead subject=source#1 type=42 available=1 grade=3 events=2",
    "hostEvent index=0 key root=20 used=2 name=key20 at=0",
    "hostEvent index=1 key root=21 used=2 name=key21 at=4",
    "hostRead subject=source#1 type=45 available=1 grade=3 events=2",
    "hostEvent index=0 chord root=20 bass=21 i4=0 name=chord20 at=0",
    "hostEvent index=1 chord root=21 bass=22 i4=0 name=chord21 at=4",
    "endEditing",
    "notifyModelUpdates",
    "getProcessingAlgorithmsCount",
    "getProcessingAlgorithmForAudioSource ref=0x30001",
    "beginEditing",
    "updateDocumentProperties name=renamed",
    "updateMusicalContextProperties ref=0x10001 name=context again order=5 color=none struct_size=*",
    "updateRegionSequenceProperties ref=0x20001 context=0x10001 name=sequence again order=6 color=none struct_size=*",
    "updateAudioSourceProperties ref=0x30001 name=audio again persistentID=source again sampleCount=96000 sampleRate=96000 channels=1 merits64=0 arrangementType=0 arrangementNull=1 struct_size=*",
    "updateAudioModificationProperties ref=0x40001 name=take again persistentID=modification again",
    "updatePlaybackRegionProperties ref=0x50001 modification=n/a sequence=0x20001 musicalContext=0x0 flags=8 mod=0.5,3 play=4,3 name=region again color=none struct_size=*",
    "updateMusicalContextContent ref=0x10001 range=1.5,2.5 flags=6",
    "updateAudioSourceContent ref=0x30001 range=3.5,4.5 flags=17",
    "getProcessingAlgorithmsCount",
    "requestProcessingAlgorithmForAudioSource ref=0x30001 index=1 editing=1",
    "deactivateAudioModificationForUndoHistory ref=0x40002 deactivate=1",
    "deactivateAudioSourceForUndoHistory ref=0x30002 deactivate=1",
    "deactivateAudioSourceForUndoHistory ref=0x30002 deactivate=0",
    "deactivateAudioModificationForUndoHistory ref=0x40002 deactivate=0",
    "endEditing",
    "notifyModelUpdates",
    "enableAudioSourceSamplesAccess ref=0x30001 enable=1",
    "enableAudioSourceSamplesAccess ref=0x30001 enable=0",
    "requestAudioSourceContentAnalysis ref=0x30001 types=20,10",
    "isLicensedForCapabilities modal=0 count=2 null=0 types=10,20 flags=1",
    "isLicensedForCapabilities modal=1 count=1 null=0 types=10 flags=4",
    "bind controller=* known=7 assigned=7",
    "playbackRenderer.addPlaybackRegion instance=1 region=0x50001",
    "playbackRenderer.removePlaybackRegion instance=1 region=0x50001",
    "editorRenderer.addPlaybackRegion instance=1 region=0x50001",
    "editorRenderer.removePlaybackRegion instance=1 region=0x50001",
    "editorRenderer.addRegionSequence instance=1 sequence=0x20001",
    "editorRenderer.removeRegionSequence instance=1 sequence=0x20001",
    "editorView.notifySelection instance=1 struct_size=* regions=[0x50001] sequences=[0x20001] range=0.25,0.75 regions_null=0 sequences_null=0",
    "editorView.notifyHideRegionSequences instance=1 sequences=[0x20001] null=0",
    "beginEditing",
    "destroyPlaybackRegion ref=0x50001",
    "destroyAudioModification ref=0x40002",
    "destroyAudioModification ref=0x40001",
    "destroyAudioSource ref=0x30001",
    "destroyAudioSource ref=0x30002",
    "destroyRegionSequence ref=0x20001",
    "destroyMusicalContext ref=0x10001",
    "endEditing",
    "notifyModelUpdates",
    "destroyDocumentController",
    "uninitialize",
];

/// What the plug-in logs of the app's reading of its content: of each type, of the source, the modification and the
/// region, each with the range asked for.
fn asked() -> Vec<String> {
    let mut lines = Vec::new();
    for (of, plugin_ref, start) in [
        ("AudioSource", "0x30001", 0.25),
        ("AudioModification", "0x40001", 0.5),
        ("PlaybackRegion", "0x50001", 0.75),
    ] {
        for (i, content) in TYPES.into_iter().enumerate() {
            lines.push(format!(
                "is{of}ContentAvailable ref={plugin_ref} type={content}"
            ));
            lines.push(format!(
                "get{of}ContentGrade ref={plugin_ref} type={content}"
            ));
            lines.push(format!(
                "create{of}ContentReader ref=* type={content} range={start},{}",
                i + 1
            ));
        }
    }
    lines
}

/// The first event the plug-in offers of each type, in [`TYPES`]'s order: the script's figures for event 0.
const FIRST: [(&str, &str); 6] = [
    (
        "Note",
        "frequency: Some(Hz(440.0)), pitch: Some(Note { class: C, octave: 4 })",
    ),
    ("TempoEntry", "time: Seconds(0.0), quarter: Beat(0.0)"),
    (
        "BarSignature",
        "signature: TimeSignature { beats_per_bar: BeatsPerBar(3), note_value: NoteValue(4) }",
    ),
    ("Tuning", "concert_pitch: Hz(432.0), root: 0"),
    ("KeySignature", "root: -1"),
    ("Chord", "root: 0, bass: -1"),
];

/// What one hosting's run showed.
struct Seen {
    log: Vec<String>,
    /// What the app read of each target, of each type.
    content: Vec<String>,
}

fn create(document: &mut Document) {
    let mut edit = document.edit();
    edit.create_musical_context(
        CONTEXT,
        &MusicalContextProperties::new()
            .with_name("context")
            .with_order_index(3)
            .with_color(Rgb::new(0.25, 0.5, 0.75)),
    );
    edit.create_region_sequence(
        SEQUENCE,
        &RegionSequenceProperties::new(CONTEXT)
            .with_name("sequence")
            .with_order_index(4)
            .with_color(Rgb::new(0.125, 0.25, 0.5)),
    );
    edit.create_audio_source(
        SOURCE,
        &AudioSourceProperties::new(
            id("source"),
            Samples::new(48_000),
            SampleRate::HZ_48000,
            2,
            ChannelArrangement::Undefined,
        )
        .with_name("audio"),
    );
    edit.create_audio_source(
        SPARE,
        &AudioSourceProperties::new(
            id("spare"),
            Samples::new(100),
            SampleRate::HZ_48000,
            1,
            ChannelArrangement::Undefined,
        ),
    );
    edit.create_audio_modification(
        MODIFICATION,
        SOURCE,
        &AudioModificationProperties::new(id("modification")).with_name("take"),
    );
    edit.create_playback_region(
        REGION,
        MODIFICATION,
        &PlaybackRegionProperties::new(SEQUENCE, range(0.25, 1.5), range(2.0, 1.25))
            .with_name("region")
            .with_transformation(TransformationFlags::TIMESTRETCH)
            .with_color(Rgb::new(0.5, 0.25, 0.125)),
    );
    edit.clone_modification(
        MODIFICATION,
        CLONE,
        &AudioModificationProperties::new(id("clone")).with_name("copy"),
    );
    edit.restore(&settings());
    edit.finish();
}

fn update(document: &mut Document) {
    let algorithm = document.algorithm_for(SOURCE);
    let mut edit = document.edit();
    edit.update_document(&DocumentProperties::new().with_name("renamed"));
    edit.update_musical_context(
        CONTEXT,
        &MusicalContextProperties::new()
            .with_name("context again")
            .with_order_index(5),
    );
    edit.update_region_sequence(
        SEQUENCE,
        &RegionSequenceProperties::new(CONTEXT)
            .with_name("sequence again")
            .with_order_index(6),
    );
    edit.update_audio_source(
        SOURCE,
        &AudioSourceProperties::new(
            id("source again"),
            Samples::new(96_000),
            SampleRate::HZ_96000,
            1,
            ChannelArrangement::Undefined,
        )
        .with_name("audio again"),
    );
    edit.update_audio_modification(
        MODIFICATION,
        &AudioModificationProperties::new(id("modification again")).with_name("take again"),
    );
    edit.update_playback_region(
        REGION,
        &PlaybackRegionProperties::new(SEQUENCE, range(0.5, 3.0), range(4.0, 3.0))
            .with_name("region again")
            .with_transformation(TransformationFlags::CONTENT_BASED_FADE_AT_HEAD),
    );
    edit.musical_context_content_changed(
        CONTEXT,
        Some(range(1.5, 2.5)),
        ContentUpdateFlags::NOTE_REMAINS_UNCHANGED | ContentUpdateFlags::TIMING_REMAINS_UNCHANGED,
    );
    edit.audio_source_content_changed(
        SOURCE,
        Some(range(3.5, 4.5)),
        ContentUpdateFlags::SIGNAL_REMAINS_UNCHANGED
            | ContentUpdateFlags::HARMONIC_REMAINS_UNCHANGED,
    );
    edit.request_algorithm(SOURCE, algorithm);
    // What no playback region refers to may be deactivated: the copy, and a source with no modification.
    edit.set_audio_modification_deactivated(CLONE, true);
    edit.set_audio_source_deactivated(SPARE, true);
    edit.set_audio_source_deactivated(SPARE, false);
    edit.set_audio_modification_deactivated(CLONE, false);
    edit.finish();
}

fn read_content(document: &mut Document) -> Vec<String> {
    macro_rules! of {
        ($target:expr, $start:expr) => {
            [
                document.content::<Note, _, _>($target, range($start, 1.0)),
                document.content::<TempoEntry, _, _>($target, range($start, 2.0)),
                document.content::<BarSignature, _, _>($target, range($start, 3.0)),
                document.content::<Tuning, _, _>($target, range($start, 4.0)),
                document.content::<KeySignature, _, _>($target, range($start, 5.0)),
                document.content::<Chord, _, _>($target, range($start, 6.0)),
            ]
        };
    }
    [of!(SOURCE, 0.25), of!(MODIFICATION, 0.5), of!(REGION, 0.75)].concat()
}

fn run(hosting: &Hosting, init: Initialized, rig: &Rig) -> Vec<String> {
    let mut plugin = shell(hosting, rig, Format::Clap);
    let services = HostServices::builder(NoAudio)
        .with_content_access(Song)
        .build();
    let mut document =
        init.create_controller(services, &DocumentProperties::new().with_name("doc"));
    create(&mut document);
    update(&mut document);
    let content = read_content(&mut document);
    document.samples_access(SOURCE, true);
    document.samples_access(SOURCE, false);
    document.request_analysis(SOURCE, &[ContentTypeId::TempoEntries, ContentTypeId::Notes]);
    assert!(document.is_licensed(
        &[ContentTypeId::Notes, ContentTypeId::TempoEntries],
        TransformationFlags::TIMESTRETCH,
        false,
    ));
    assert!(document.is_licensed(
        &[ContentTypeId::Notes],
        TransformationFlags::CONTENT_BASED_FADE_AT_TAIL,
        true,
    ));
    let roles = Roles::PLAYBACK_RENDERER | Roles::EDITOR_RENDERER | Roles::EDITOR_VIEW;
    let mut bound = plugin.bind_ara(&document, roles, roles).expect("the bind");
    let mut playback = plugin.ara_playback_renderer(&mut bound).expect("assigned");
    playback.add_region(REGION).expect("added");
    playback.remove_region(REGION).expect("removed");
    let mut editor = bound.editor_renderer().expect("assigned");
    editor.add_region(REGION).expect("added");
    editor.remove_region(REGION).expect("removed");
    editor.add_sequence(SEQUENCE).expect("added");
    editor.remove_sequence(SEQUENCE).expect("removed");
    let mut view = bound.editor_view().expect("assigned");
    view.notify_selection(
        &ViewSelection::new()
            .with_regions([REGION])
            .with_sequences([SEQUENCE])
            .with_time_range(range(0.25, 0.75)),
    );
    view.notify_hide_sequences(&[SEQUENCE]);
    plugin.close();
    let mut edit = document.edit();
    edit.destroy_playback_region(REGION);
    edit.destroy_audio_modification(CLONE);
    edit.destroy_audio_modification(MODIFICATION);
    edit.destroy_audio_source(SOURCE);
    edit.destroy_audio_source(SPARE);
    edit.destroy_region_sequence(SEQUENCE);
    edit.destroy_musical_context(CONTEXT);
    edit.finish();
    drop(bound);
    assert!(document.close().is_ok(), "nothing keeps it");
    init.close();
    content
}

/// The log without what each process numbers for itself (the host's refs, which the plug-in is given at a creation, and
/// the controller's ref at a bind) and without the sizes of ARA's structs, which the header packs on x86 only.
fn masked(log: &[String]) -> Vec<String> {
    log.iter()
        .map(|line| {
            let creation = line.starts_with("create") || line.starts_with("clone");
            line.split(' ')
                .map(|word| {
                    if creation && word.starts_with("ref=") {
                        "ref=*"
                    } else if word.starts_with("controller=") {
                        "controller=*"
                    } else if word.starts_with("struct_size=") {
                        "struct_size=*"
                    } else {
                        word
                    }
                })
                .collect::<Vec<_>>()
                .join(" ")
        })
        .collect()
}

fn in_process() -> Seen {
    let rig = Rig::ara_shell();
    let hosting = Hosting::InProcess;
    // Open before the load, so that the log outlives what lets go of the library.
    // SAFETY: the ARA test shell, whose loading runs no code that asks anything of its loader.
    let library = unsafe { Library::new(rig.file(Format::Clap)) }.expect("the library opens");
    let plugin = shell(&hosting, &rig, Format::Clap);
    let init = plugin
        .ara_factory()
        .expect("readable")
        .expect("the test plugin has ARA")
        .initialize();
    plugin.close();
    let content = run(&hosting, init, &rig);
    Seen {
        log: crate::doors::lines(&library),
        content,
    }
}

fn in_a_server() -> Seen {
    let rig = Rig::ara_shell();
    let (server, dir) = logging_server();
    let hosting = Hosting::Server(server);
    let plugin = shell(&hosting, &rig, Format::Clap);
    let Hosting::Server(server) = &hosting else {
        unreachable!("it was made one");
    };
    // Opens the library for the log's reader before anything can let go of it.
    log_of(server, dir.path(), rig.file(Format::Clap));
    let init = plugin
        .ara_factory()
        .expect("readable")
        .expect("the test plugin has ARA")
        .initialize();
    plugin.close();
    let content = run(&hosting, init, &rig);
    Seen {
        log: log_of(server, dir.path(), rig.file(Format::Clap)),
        content,
    }
}

/// Whether `log` is [`CALLS`] with [`asked`]'s lines where the content is read, and nothing else of note. The calls on
/// a content reader's events are left to the comparison of the hostings.
fn assert_calls(log: &[String]) {
    let (content, calls): (Vec<&String>, Vec<&String>) = log
        .iter()
        .filter(|line| {
            !line.starts_with("note ")
                && !line.starts_with("getContentReader")
                && !line.starts_with("destroyContentReader")
        })
        .partition(|line| {
            line.contains("ContentAvailable ")
                || line.contains("ContentGrade ")
                || line.contains("ContentReader ")
        });
    assert_eq!(calls, CALLS);
    assert_eq!(content, asked().iter().collect::<Vec<_>>());
}

#[test]
fn every_call_reaches_the_plugin_with_its_arguments_in_both_hostings() {
    let (here, there) = (in_process(), in_a_server());
    assert_calls(&masked(&here.log));
    assert_calls(&masked(&there.log));
    // And line for line, the readers' events with them.
    assert_eq!(masked(&here.log), masked(&there.log));
    assert_eq!(here.content, there.content);
    // The source's one event, detected; the modification's two, adjusted; the region's three, approved.
    for (i, content) in there.content.iter().enumerate() {
        let (grade, events) = [("Detected", 1), ("Adjusted", 2), ("Approved", 3)][i / 6];
        let (name, first) = FIRST[i % 6];
        assert!(
            content.starts_with(&format!("{grade} [Ok({name} {{ {first}")),
            "{content}"
        );
        assert_eq!(content.matches("Ok(").count(), events, "{content}");
    }
    assert_eq!(there.content.len(), 18);
}
