//! The app's audio access, each case in both hostings: the test plugin makes a reader of a source when the source's
//! access is enabled, and destroys it with the access or the source.

use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tutti_buffers::ChannelCount;
use tutti_plugin_contract::{Format, PluginFiles};
use tutti_plugin_host::tutti_ara::{
    AudioAccess, AudioReader, AudioSourceId, AudioSourceProperties, DocumentProperties,
    HostServices, PersistentId, ReadError, ReaderFormat,
};
use tutti_units::{SampleRate, Samples};

use crate::hosting::{Document, Hosting, Plugin, both_hostings};
use crate::support::shell;

both_hostings!(
    a_reader_is_opened_with_the_source_s_format_and_dropped_with_its_access,
    a_destroyed_source_s_reader_is_dropped_by_the_end_of_the_cycle,
    a_closed_document_s_readers_are_dropped,
    a_dropped_document_s_readers_are_dropped,
    the_app_s_error_is_a_read_failure,
    a_panic_of_the_app_s_open_is_counted,
);

/// Only a hang runs this out.
const LIMIT: Duration = Duration::from_secs(60);

const SOURCE: AudioSourceId = AudioSourceId::new(1);
/// A source the app refuses to open.
const MISSING: AudioSourceId = AudioSourceId::new(2);
/// A source the app panics on.
const BROKEN: AudioSourceId = AudioSourceId::new(3);

/// An open the app was asked for.
#[derive(Debug, PartialEq)]
struct Opened {
    source: u64,
    channels: u32,
    sample_rate: f64,
    frames: usize,
    is_64_bit: bool,
}

struct App {
    opened: Arc<Mutex<Vec<Opened>>>,
    dropped: Sender<u64>,
}

struct Reader {
    source: u64,
    dropped: Sender<u64>,
}

impl Drop for Reader {
    fn drop(&mut self) {
        // A case that is over listens no more.
        let _ = self.dropped.send(self.source);
    }
}

impl AudioReader for Reader {
    fn read(
        &mut self,
        _: tutti_units::FrameOffset,
        _: &mut tutti_plugin_host::tutti_ara::AudioBuffers<'_>,
    ) -> Result<(), ReadError> {
        Ok(())
    }
}

impl AudioAccess for App {
    fn open(
        &self,
        source: AudioSourceId,
        format: ReaderFormat,
    ) -> Result<Box<dyn AudioReader>, ReadError> {
        if source == MISSING {
            return Err(ReadError::new("the file is not there"));
        }
        assert!(source != BROKEN, "a test's panic");
        self.opened.lock().expect("the list").push(Opened {
            source: source.get(),
            channels: u32::try_from(format.channels.count()).expect("a count"),
            sample_rate: format.sample_rate.get(),
            frames: format.frames.get(),
            is_64_bit: format.is_64_bit,
        });
        Ok(Box::new(Reader {
            source: source.get(),
            dropped: self.dropped.clone(),
        }))
    }
}

/// A plugin and a document of it whose app's audio is an [`App`].
struct Case {
    document: Document,
    opened: Arc<Mutex<Vec<Opened>>>,
    /// The sources of the readers dropped.
    dropped: Receiver<u64>,
    _plugin: Plugin,
}

impl Case {
    fn new(hosting: &Hosting, plugin_files: &PluginFiles, format: Format) -> Case {
        let plugin = shell(hosting, plugin_files, format);
        let init = plugin
            .ara_factory()
            .expect("readable")
            .expect("the test plugin has ARA")
            .initialize();
        let opened = Arc::default();
        let (sender, dropped) = mpsc::channel();
        let app = App {
            opened: Arc::clone(&opened),
            dropped: sender,
        };
        let document = init.create_controller(
            HostServices::builder(app).build(),
            &DocumentProperties::new().with_name("doc"),
        );
        Case {
            document,
            opened,
            dropped,
            _plugin: plugin,
        }
    }

    /// A source of `channels` channels, which the plugin reads at 32 bits, or 64.
    fn source(&mut self, id: AudioSourceId, channels: u32, is_64_bit: bool) {
        let mut edit = self.document.edit();
        let name = format!("source {}", id.get());
        edit.create_audio_source(
            id,
            &AudioSourceProperties::new(
                PersistentId::new(&name).expect("an id"),
                Samples::new(48_000),
                SampleRate::HZ_48000,
                ChannelCount::try_from(channels).expect("a count"),
            ),
        );
        let script = format!("hold_readers {}\n", 1 + u8::from(is_64_bit));
        edit.restore(&crate::server::script(&script));
        edit.finish();
    }
}

fn a_reader_is_opened_with_the_source_s_format_and_dropped_with_its_access(hosting: &Hosting) {
    let plugin_files = PluginFiles::ara_shell();
    for &format in Format::ALL {
        let mut case = Case::new(hosting, &plugin_files, format);
        for (id, channels, is_64_bit) in [(1, 2, false), (4, 6, true)] {
            let source = AudioSourceId::new(id);
            case.source(source, channels, is_64_bit);
            case.document.samples_access(source, true);
            let asked = std::mem::take(&mut *case.opened.lock().expect("the list"));
            assert_eq!(
                asked,
                [Opened {
                    source: id,
                    channels,
                    sample_rate: 48_000.0,
                    frames: 48_000,
                    is_64_bit,
                }]
            );
            assert!(case.dropped.try_recv().is_err(), "dropped while in use");
            case.document.samples_access(source, false);
            // Dropped before the access was answered to be off.
            assert_eq!(case.dropped.try_recv(), Ok(id));
        }
        assert_eq!(case.document.read_failures(), []);
    }
}

fn a_destroyed_source_s_reader_is_dropped_by_the_end_of_the_cycle(hosting: &Hosting) {
    let plugin_files = PluginFiles::ara_shell();
    let mut case = Case::new(hosting, &plugin_files, Format::Clap);
    case.source(SOURCE, 2, false);
    case.document.samples_access(SOURCE, true);
    let mut edit = case.document.edit();
    edit.destroy_audio_source(SOURCE);
    edit.finish();
    assert_eq!(case.dropped.try_recv(), Ok(SOURCE.get()));
}

fn a_closed_document_s_readers_are_dropped(hosting: &Hosting) {
    let plugin_files = PluginFiles::ara_shell();
    let mut case = Case::new(hosting, &plugin_files, Format::Clap);
    case.source(SOURCE, 2, false);
    case.document.samples_access(SOURCE, true);
    assert!(case.document.close().is_ok());
    assert_eq!(case.dropped.try_recv(), Ok(SOURCE.get()));
}

fn a_dropped_document_s_readers_are_dropped(hosting: &Hosting) {
    let plugin_files = PluginFiles::ara_shell();
    let mut case = Case::new(hosting, &plugin_files, Format::Clap);
    case.source(SOURCE, 2, false);
    case.document.samples_access(SOURCE, true);
    drop(case.document);
    assert_eq!(case.dropped.recv_timeout(LIMIT), Ok(SOURCE.get()));
}

fn the_app_s_error_is_a_read_failure(hosting: &Hosting) {
    let plugin_files = PluginFiles::ara_shell();
    let mut case = Case::new(hosting, &plugin_files, Format::Clap);
    case.source(MISSING, 2, false);
    case.document.samples_access(MISSING, true);
    let failures = case.document.read_failures();
    let [failure] = &failures[..] else {
        panic!("{failures:?}");
    };
    assert_eq!(failure.audio_source, MISSING);
    assert!(failure.error.to_string().contains("the file is not there"));
    case.document.samples_access(MISSING, false);
}

fn a_panic_of_the_app_s_open_is_counted(hosting: &Hosting) {
    let plugin_files = PluginFiles::ara_shell();
    let mut case = Case::new(hosting, &plugin_files, Format::Clap);
    case.source(BROKEN, 2, false);
    assert_eq!(case.document.counts().panics, 0);
    case.document.samples_access(BROKEN, true);
    assert_eq!(case.document.counts().panics, 1);
    assert_eq!(case.document.read_failures(), []);
    case.document.samples_access(BROKEN, false);
}
