//! The plugins the ARA tests load, and a small ARA model.

use tutti_plugin_contract::{Format, Rig, spec};
use tutti_plugin_host::tutti_ara::{
    AssertMode, AudioAccess, AudioModificationId, AudioModificationProperties, AudioReader,
    AudioSourceId, AudioSourceProperties, ChannelArrangement, DocumentController,
    DocumentProperties, Generation, HostServices, Initialized, MusicalContextId,
    MusicalContextProperties, PersistentId, PlaybackRegionId, PlaybackRegionProperties, ReadError,
    ReaderFormat, RegionSequenceId, RegionSequenceProperties, TimeRange,
};
#[cfg(feature = "clap")]
use tutti_plugin_host::tutti_plugin_db::ClapId;
#[cfg(feature = "vst3")]
use tutti_plugin_host::tutti_plugin_db::ClassUid;
use tutti_plugin_host::tutti_plugin_db::PluginId;
use tutti_plugin_host::{Host, Load, MainThreadMarker, Plugin};
use tutti_plugin_types::{Layout, Setup};
use tutti_units::{SampleRate, Samples, Seconds};

/// The `factoryID` of the test plugin's `ARAFactory`.
pub(crate) const FACTORY_ID: &str = "org.example.ara-test.factory.v1";

pub(crate) const REGION: PlaybackRegionId = PlaybackRegionId::new(1);
pub(crate) const FRAMES: usize = 64;

pub(crate) fn main_thread() -> MainThreadMarker {
    // SAFETY: each test runs its plugins on the one thread it loads them on.
    unsafe { MainThreadMarker::new_unchecked() }
}

fn shell_id(format: Format) -> PluginId {
    match format {
        #[cfg(feature = "clap")]
        Format::Clap => PluginId::Clap(
            ClapId::new("org.example.ara-test.clap".to_owned()).expect("a usable id"),
        ),
        // The shell's audio class, in the printed order.
        #[cfg(feature = "vst3")]
        Format::Vst3 => PluginId::Vst3(ClassUid::from(*b"ARATESTV3AUDIO\0\x01")),
    }
}

fn load(rig: &Rig, format: Format, id: &PluginId) -> Plugin {
    Load::new(rig.file(format), id, Host::new("ara", "1"))
        .run(main_thread())
        .unwrap_or_else(|e| panic!("{format}: the plugin does not load: {e}"))
}

/// The ARA test plugin, loaded; `rig` is [`Rig::ara_shell`].
pub(crate) fn shell(rig: &Rig, format: Format) -> Plugin {
    load(rig, format, &shell_id(format))
}

/// The witness, which has no ARA; `rig` is [`Rig::new`].
pub(crate) fn witness(rig: &Rig, format: Format) -> Plugin {
    load(rig, format, &spec::plugin_id(format))
}

pub(crate) fn close(plugin: Plugin) {
    plugin
        .close()
        .unwrap_or_else(|e| panic!("the plugin does not close: {e}"));
}

/// These tests read no audio.
struct NoAudio;

impl AudioAccess for NoAudio {
    fn open(
        &self,
        _source: AudioSourceId,
        _format: ReaderFormat,
    ) -> Result<Box<dyn AudioReader>, ReadError> {
        Err(ReadError::new("these tests read no audio"))
    }
}

/// The initialization and a document with one playback region, made from `plugin`'s own factory.
pub(crate) fn document(plugin: &Plugin) -> (Initialized, DocumentController) {
    let init = plugin
        .ara_factory(main_thread())
        .expect("a factory that can be read")
        .expect("the test plugin has ARA")
        .initialize(main_thread(), Generation::V2_3Final, AssertMode::Count)
        .expect("initialize");
    let mut document = init
        .create_controller(
            main_thread(),
            HostServices::builder(NoAudio).build(),
            &DocumentProperties::new().with_name("doc"),
        )
        .expect("a document controller");
    let (context, sequence) = (MusicalContextId::new(1), RegionSequenceId::new(1));
    let (source, modification) = (AudioSourceId::new(1), AudioModificationId::new(1));
    let mut edit = document.edit().expect("an edit cycle");
    edit.create_musical_context(context, &MusicalContextProperties::new())
        .expect("a context");
    edit.create_region_sequence(sequence, &RegionSequenceProperties::new(context))
        .expect("a sequence");
    edit.create_audio_source(
        source,
        &AudioSourceProperties::new(
            PersistentId::new("source").expect("an id"),
            Samples::new(48_000),
            SampleRate::HZ_48000,
            2,
            ChannelArrangement::Undefined,
        ),
    )
    .expect("a source");
    edit.create_audio_modification(
        modification,
        source,
        &AudioModificationProperties::new(PersistentId::new("modification").expect("an id")),
    )
    .expect("a modification");
    edit.create_playback_region(
        REGION,
        modification,
        &PlaybackRegionProperties::new(
            sequence,
            TimeRange::new(Seconds::new(0.0), Seconds::new(1.0)),
            TimeRange::new(Seconds::new(0.0), Seconds::new(1.0)),
        ),
    )
    .expect("a region");
    edit.finish();
    (init, document)
}

/// Each port at the channels the plugin declares. Reads the ports, so a bind comes before it.
pub(crate) fn setup(plugin: &mut Plugin) -> Setup {
    let ports = plugin.ports().expect("the plugin's ports");
    let declared =
        |ports: &[tutti_plugin_types::AudioPort]| ports.iter().map(|p| Some(p.channels)).collect();
    let layout = Layout::new(
        &ports,
        declared(&ports.audio_inputs),
        declared(&ports.audio_outputs),
    )
    .expect("one entry per audio port");
    let block = tutti_buffers::MaxBlock::new(Samples::new(FRAMES)).expect("a block");
    Setup::new(SampleRate::HZ_48000, block, layout)
}
