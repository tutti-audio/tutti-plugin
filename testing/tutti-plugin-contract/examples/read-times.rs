//! A measurement, not a test: the time of one `readAudioSamples` of the ARA test plugin's, in process and through a
//! server, with an app whose reader only writes its samples.
//!
//! ```text
//! cargo build --release -p tutti-ara-test-shell --lib --examples
//! cargo build --release -p tutti-plugin-contract --examples
//! cargo run --release -p tutti-plugin-contract --example read-times
//! ```
//!
//! The server is the `ara-log-server` example, which has the plugin read when asked over a socket.

use std::net::SocketAddr;
use std::num::NonZeroUsize;
use std::path::Path;
use std::time::Duration;

use libloading::Library;
use tutti_buffers::ChannelCount;
use tutti_plugin_client as client;
use tutti_plugin_client::tutti_ara::{
    AssertMode, AudioAccess, AudioBuffers, AudioReader, AudioSourceId, AudioSourceProperties,
    DocumentProperties, Generation, HostServices, PersistentId, ReadError, ReaderFormat,
};
use tutti_plugin_contract::{Format, PluginFiles};
use tutti_plugin_db::{ClapId, PluginId};
use tutti_plugin_types::{Host, PluginSource};
use tutti_units::{FrameOffset, SampleRate, Samples};

mod doors;

use doors::Shape;

const LIMIT: Duration = Duration::from_secs(60);

/// Frames of a read, and how many reads are timed.
const SHAPES: [(i64, i64); 4] = [(64, 4000), (512, 4000), (4096, 2000), (65_536, 500)];

const SOURCE: u64 = 1;

struct App;

struct Reader;

impl AudioAccess for App {
    fn open(&self, _: AudioSourceId, _: ReaderFormat) -> Result<Box<dyn AudioReader>, ReadError> {
        Ok(Box::new(Reader))
    }
}

impl AudioReader for Reader {
    fn read(
        &mut self,
        position: FrameOffset,
        buffers: &mut AudioBuffers<'_>,
    ) -> Result<(), ReadError> {
        for channel in 0..buffers.channels().count() {
            if let Some(out) = buffers.channel_f32(channel) {
                for (frame, out) in out.iter_mut().enumerate() {
                    *out = (position.get() + frame as i64) as f32;
                }
            }
        }
        Ok(())
    }
}

fn source_properties(name: &str) -> AudioSourceProperties<'_> {
    AudioSourceProperties::new(
        PersistentId::new(name).expect("an id"),
        Samples::new(10_000_000),
        SampleRate::HZ_48000,
        ChannelCount::STEREO,
    )
}

/// The archive that makes the plugin take a reader of each source it is given access to.
fn hold_readers() -> Vec<u8> {
    let script = "hold_readers 1\n";
    let mut archive = format!("TARA1 {}\n", script.len()).into_bytes();
    archive.resize(32, 0);
    archive.extend_from_slice(script.as_bytes());
    archive
}

fn shell_id() -> PluginId {
    PluginId::Clap(ClapId::new("org.example.ara-test.clap".to_owned()).expect("an id"))
}

fn get<T, E: std::fmt::Display>(mut reply: client::Reply<T, E>) -> T {
    reply.recv_timeout(LIMIT).unwrap_or_else(|e| panic!("{e}"))
}

/// The command that times `reads` stereo reads of `frames` frames.
fn timing(frames: i64, reads: i64) -> String {
    let shape = Shape {
        reader: 0,
        position: 0,
        frames,
        channels: 2,
        is_64_bit: false,
    };
    format!("{} {reads}", doors::command("time", shape))
}

/// The median and the 99th percentile of a `time`'s answer, in microseconds; every read was answered.
fn micros(answer: &[u8], reads: i64) -> (f64, f64) {
    let text = std::str::from_utf8(answer).expect("text");
    let numbers: Vec<u64> = text
        .split_whitespace()
        .map(|word| word.parse().expect("a number"))
        .collect();
    let [answered, median, late] = numbers[..] else {
        panic!("not a `time`'s answer: {text}");
    };
    assert_eq!(i64::try_from(answered), Ok(reads), "a read failed");
    (median as f64 / 1000.0, late as f64 / 1000.0)
}

fn source(plugin: &Path) -> PluginSource {
    PluginSource::new(plugin).with_id(shell_id())
}

fn host() -> Host {
    Host::new("read times", "1")
}

/// The times of each of [`SHAPES`] with the plugin in this process.
fn in_process(plugin: &Path) -> Vec<(f64, f64)> {
    // SAFETY: the ARA test shell, whose loading runs no code that asks anything of its loader.
    let library = unsafe { Library::new(plugin) }.expect("the library opens");
    let main = tutti_plugin_host::MainThreadMarker::new().expect("the main thread");
    let loaded = tutti_plugin_host::Plugin::load(source(plugin), &host(), main)
        .try_recv()
        .expect("loads");
    let factory = loaded.ara_factory(main).expect("readable").expect("ARA");
    let initialized = factory
        .initialize(main, Generation::V2_3Final, AssertMode::Count)
        .expect("initialized");
    let services = HostServices::builder(App).build();
    let mut document = initialized
        .create_controller(main, services, &DocumentProperties::new())
        .expect("a document");
    let id = AudioSourceId::new(SOURCE);
    let mut edit = document.edit().expect("a cycle");
    edit.create_audio_source(id, &source_properties("source"))
        .expect("a source");
    let script_id = PersistentId::new("script").expect("an id");
    edit.restore(std::io::Cursor::new(hold_readers()), script_id, None)
        .expect("restored");
    edit.finish();
    document.enable_samples_access(id).expect("enabled");
    SHAPES
        .iter()
        .map(|&(frames, reads)| micros(&doors::run(&library, &timing(frames, reads)), reads))
        .collect()
}

/// The times of each of [`SHAPES`] with the plugin in a server started in `dir`.
fn through_a_server(dir: &Path, plugin: &Path) -> Vec<(f64, f64)> {
    let name = |name: &str| format!("{name}{}", std::env::consts::EXE_SUFFIX);
    // The examples are beside each other.
    let built = std::env::current_exe()
        .expect("this program")
        .with_file_name(name("ara-log-server"));
    let exe = dir.join(name("ara-log-server"));
    std::fs::copy(built, &exe).expect("`cargo build -p tutti-plugin-contract --examples` first");
    let server = client::Server::spawn(exe, client::Timeouts::new().with_spawn(LIMIT))
        .recv()
        .expect("starts");
    let (loaded, _reports) = get(server.load(source(plugin), &host()));
    let factory = get(loaded.ara_factory()).expect("ARA");
    let initialized = get(factory.initialize(Generation::V2_3Final, AssertMode::Count))
        .with_audio_threads(NonZeroUsize::MIN);
    let services = HostServices::builder(App).build();
    let mut document = get(initialized.create_controller(services, &DocumentProperties::new()));
    let id = AudioSourceId::new(SOURCE);
    let mut edit = document.edit();
    edit.create_audio_source(id, &source_properties("source"));
    let script_id = PersistentId::new("script").expect("an id");
    edit.restore(&hold_readers(), script_id, None);
    assert!(get(edit.finish()).is_ok());
    get(document.enable_samples_access(id));
    // Written before the server answered anything.
    let address: SocketAddr = std::fs::read_to_string(dir.join("doors"))
        .expect("the address")
        .parse()
        .expect("an address");
    SHAPES
        .iter()
        .map(|&(frames, reads)| {
            let answer = doors::ask(address, plugin, &timing(frames, reads));
            micros(&answer.expect("the server answers"), reads)
        })
        .collect()
}

fn main() {
    let plugin_files = PluginFiles::ara_shell();
    let plugin = plugin_files.file(Format::Clap);
    let dir = tempfile::tempdir().expect("a folder");
    let near = in_process(plugin);
    let far = through_a_server(dir.path(), plugin);
    println!("stereo f32   | in process median / p99 (us) | through a server median / p99 (us)");
    for ((&(frames, _), near), far) in SHAPES.iter().zip(near).zip(far) {
        println!(
            "{frames:>6} frames | {:>12.1} / {:>12.1} | {:>14.1} / {:>14.1}",
            near.0, near.1, far.0, far.1
        );
    }
}
