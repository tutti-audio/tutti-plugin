//! The plugins the ARA tests load, and a small ARA model.

use tutti_buffers::ChannelCount;
use tutti_plugin_contract::{Format, PluginFiles, spec};
use tutti_plugin_host::MainThreadMarker;
use tutti_plugin_host::tutti_ara::{
    AudioAccess, AudioModificationId, AudioModificationProperties, AudioReader, AudioSourceId,
    AudioSourceProperties, DocumentProperties, HostServices, MusicalContextId,
    MusicalContextProperties, PersistentId, PlaybackRegionId, PlaybackRegionProperties, ReadError,
    ReaderFormat, RegionSequenceId, RegionSequenceProperties, TimeRange,
};
use tutti_plugin_host::tutti_plugin_db::{ClapId, ClassUid, PluginId};
use tutti_units::{SampleRate, Samples, Seconds};

use crate::hosting::{Document, Hosting, Initialized, Plugin};

/// The `factoryID` of the test plugin's `ARAFactory`.
pub(crate) const FACTORY_ID: &str = "org.example.ara-test.factory.v1";

pub(crate) const REGION: PlaybackRegionId = PlaybackRegionId::new(1);
pub(crate) const FRAMES: usize = 64;

pub(crate) fn main_thread() -> MainThreadMarker {
    MainThreadMarker::new().expect("a trial runs on the main thread")
}

pub(crate) fn shell_id(format: Format) -> PluginId {
    match format {
        Format::Clap => PluginId::Clap(
            ClapId::new("org.example.ara-test.clap".to_owned()).expect("a usable id"),
        ),
        // The shell's audio class, in the printed order.
        Format::Vst3 => PluginId::Vst3(ClassUid::from(*b"ARATESTV3AUDIO\0\x01")),
        Format::Au => "au:aumf/araT/tuTT".parse().expect("an id"),
    }
}

/// The ARA test plugin, loaded; `plugin_files` is [`PluginFiles::ara_shell`].
pub(crate) fn shell(hosting: &Hosting, plugin_files: &PluginFiles, format: Format) -> Plugin {
    hosting.load(plugin_files.file(format), &shell_id(format))
}

/// The test plugin, which has no ARA; `plugin_files` is [`PluginFiles::new`].
pub(crate) fn test_plugin(hosting: &Hosting, plugin_files: &PluginFiles, format: Format) -> Plugin {
    hosting.load(plugin_files.file(format), &spec::plugin_id(format))
}

/// These tests read no audio.
pub(crate) struct NoAudio;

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
pub(crate) fn document(plugin: &Plugin) -> (Initialized, Document) {
    document_with(plugin, HostServices::builder(NoAudio).build())
}

/// As [`document`], with `services`.
pub(crate) fn document_with(plugin: &Plugin, services: HostServices) -> (Initialized, Document) {
    let init = plugin
        .ara_factory()
        .expect("a factory that can be read")
        .expect("the test plugin has ARA")
        .initialize();
    let mut document =
        init.create_controller(services, &DocumentProperties::new().with_name("doc"));
    let (context, sequence) = (MusicalContextId::new(1), RegionSequenceId::new(1));
    let (source, modification) = (AudioSourceId::new(1), AudioModificationId::new(1));
    let mut edit = document.edit();
    edit.create_musical_context(context, &MusicalContextProperties::new());
    edit.create_region_sequence(sequence, &RegionSequenceProperties::new(context));
    edit.create_audio_source(
        source,
        &AudioSourceProperties::new(
            PersistentId::new("source").expect("an id"),
            Samples::new(48_000),
            SampleRate::HZ_48000,
            ChannelCount::STEREO,
        ),
    );
    edit.create_audio_modification(
        modification,
        source,
        &AudioModificationProperties::new(PersistentId::new("modification").expect("an id")),
    );
    edit.create_playback_region(
        REGION,
        modification,
        &PlaybackRegionProperties::new(
            sequence,
            TimeRange::new(Seconds::new(0.0), Seconds::new(1.0)),
            TimeRange::new(Seconds::new(0.0), Seconds::new(1.0)),
        ),
    );
    edit.finish();
    (init, document)
}
