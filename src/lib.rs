//! Runs audio plugins in your app. It supports [CLAP](https://cleveraudio.org), VST 3 and, on
//! macOS, Audio Units.
//!
//! With this crate you can:
//!
//! - **find** the plugins installed on the computer, with [`scan`]
//! - **list** the presets installed for a plugin, with [`Scanner::presets`](scan::Scanner::presets)
//! - **run** a plugin inside your app, with [`in_process`]
//! - **run** plugins in a separate process, so that a crash does not take your app with it, with
//!   [`server`]
//! - **send** MIDI 2.0 to a plugin, with [`ump`]
//! - **read and write** VST 3's `.vstpreset` files, with `vstpreset` (feature `vst3`)
//! - **use** ARA plugins, such as pitch editors, with the feature `ara`:
//!   `in_process::Plugin::ara_factory` in your process or `server::ara` in a server, both with the
//!   values of the `ara` crate
//!
//! # Getting started
//!
//! Load an instrument with one stereo output, activate it, and ask it for one block of audio:
//!
//! ```no_run
//! use tutti_plugin::buffers::{ChannelCount, MaxBlock, PlanesMut};
//! use tutti_plugin::in_process::Plugin;
//! use tutti_plugin::units::{SampleRate, Samples};
//! use tutti_plugin::{Host, Layout, MainThreadMarker, Output, Process, Setup};
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! // Plugins must be loaded on the main thread. The marker proves that this is it.
//! let main_thread = MainThreadMarker::new().ok_or("not on the main thread")?;
//! let mut plugin = Plugin::load("Synth.clap", &Host::new("my app", "1.0"), main_thread).try_wait()?;
//!
//! // Prepare it for 48 kHz and blocks of 512 samples.
//! let block_size = Samples::new(512);
//! let layout = Layout::default_for(&plugin.ports()?);
//! let setup = Setup::new(SampleRate::HZ_48000, MaxBlock::new(block_size).unwrap(), layout);
//! let mut output = Output::new(&setup.capacity);
//!
//! // The controller is for the main thread, the processor for the audio thread.
//! let (controller, mut processor) = plugin.activate::<f32>(setup)?;
//!
//! let mut samples = [0.0; 2 * 512];
//! let stereo = PlanesMut::new(&mut samples, ChannelCount::STEREO)?;
//! processor.process(Process::new(block_size).audio_out(&mut [stereo]), &mut output)?;
//!
//! controller.close(processor)?;
//! # Ok(())
//! # }
//! ```
//!
//! The repository has complete programs in
//! [`examples`](https://github.com/tutti-audio/tutti-plugin/tree/main/examples).
//!
//! The items below come from the crates this one is made of, and examples on their pages use those
//! paths: `tutti_plugin_host::X` there is `tutti_plugin::in_process::X` or `tutti_plugin::X` here,
//! `tutti_plugin_client::X` is `server::X`, `tutti_plugin_scan` and `tutti_plugin_db` are [`scan`],
//! `tutti_plugin_ump` is [`ump`], `tutti_plugin_types::X` is `tutti_plugin::X`, and a crate such as
//! `tutti_units` is the module without the prefix.
//!
//! # In your process or in a server?
//!
//! | | [`in_process`] | [`server`] |
//! |---|---|---|
//! | A plugin crashes | your app crashes, but see below | you get an error |
//! | Delay | none | none, if the plugin is done before your deadline |
//! | Calls to the plugin | return the answer; `load` and opening a window return a [`Reply`](in_process::Reply) | return a [`Reply`](server::Reply) to wait for |
//! | The plugin's window | inside your window | in a window of its own, or inside yours on Windows and X11 |
//!
//! Both have a `Plugin`, `Controller`, `Processor` and `Editor`. A [`Plugin`](in_process::Plugin)
//! is loaded but not playing, and [`activate`](in_process::Plugin::activate) splits it into a
//! [`Controller`](in_process::Controller) and a [`Processor`](in_process::Processor). In a server a
//! call returns a [`Reply`](server::Reply), a block takes two calls, `send` and `recv_deadline`,
//! instead of `process`, and there are fewer things you can do.
//!
//! An Audio Unit version 3 that runs in a process of its own does not take your app with it when it
//! crashes: in `in_process` too its blocks then fail with [`ErrorKind::Gone`], and you get
//! [`RestartReasons::RELOAD`]. Loading an Audio Unit and opening its view need the main thread's
//! run loop to turn, also in a command-line app.
//!
//! Scans and servers start another process. That can be your own app, started a second time: see
//! [`ChildProgram`].
//!
//! # What only `in_process` can do
//!
//! What the formats have in common, such as parameters, state, audio and MIDI, and the editor,
//! works in both places. What only one of them has is reached with `as_clap_mut`, `as_vst3_mut` and
//! `as_au_mut` on an [`in_process`] plugin, which a server does not have. Remote controls and VST 3
//! units are among them. If your app needs one of these, run that plugin in your process.
//!
//! See [`in_process::limits`] for the list and for what neither can do, and [`server::limits`] for
//! what else a server leaves out.
//!
//! # Features
//!
//! - `clap` and `vst3` (both on by default): the plugin formats. You need at least one.
//! - `au`: Audio Units, versions 2 and 3, on macOS. You need `clap` or `vst3` with it. It does
//!   nothing on other systems.
//! - `ara`: Audio Random Access, for plugins such as pitch editors that read a whole recording.
//! - `serde`: lets you save the plugin database and a plugin's state.
//! - `rtkit` (on by default): on Linux, a [`server`] that the system refuses real-time priority
//!   asks the RealtimeKit system service for it. RealtimeKit ends a server, with every plugin in
//!   it, when a plugin runs for longer than 0.2 s (its default) on an audio thread without pausing,
//!   and it gives one user a limited number of real-time threads, so a large project can be refused
//!   some: [`Controller::realtime_error`](server::Controller::realtime_error) tells you, and says
//!   how to allow your user real-time priority without it. It does nothing on other systems. Turn
//!   it off with `default-features = false`, which turns `clap` and `vst3` off too: name the ones
//!   you want.
#![forbid(unsafe_code)]

use std::io;
use std::path::{Path, PathBuf};

// The crates whose types the API has, each under its name without the `tutti_` prefix. `tutti_ump` would be `ump`,
// which is the module of the conversions, so its items are in that module. `ara` is the values both `in_process` and
// `server::ara` take.
#[cfg(feature = "ara")]
pub use tutti_ara as ara;
#[cfg(all(feature = "au", target_os = "macos"))]
pub use tutti_au as au;
pub use tutti_buffers as buffers;
#[cfg(feature = "clap")]
pub use tutti_clap as clap;
pub use tutti_events as events;
pub use tutti_events::Timed;
pub use tutti_midi1 as midi1;
pub use tutti_music as music;
pub use tutti_plugin_host::{keyboard_types, raw_window_handle, web_time};
pub use tutti_plugin_types::tutti_param as param;
pub use tutti_plugin_types::{bitflags, dpi, rgb};
pub use tutti_units as units;
#[cfg(feature = "vst3")]
pub use tutti_vst3 as vst3;

/// Reads and writes `.vstpreset` files, the files VST 3 hosts and plugins exchange presets in.
///
/// # Examples
///
/// ```no_run
/// use std::fs::File;
///
/// use tutti_plugin::in_process::Plugin;
/// use tutti_plugin::{PluginId, StatePurpose, vstpreset};
///
/// fn save_preset(plugin: &mut Plugin) -> Result<(), Box<dyn std::error::Error>> {
///     let PluginId::Vst3(class) = plugin.plugin_id() else {
///         return Err("not a VST 3 plugin".into());
///     };
///     let state = plugin.save(StatePurpose::Preset)?;
///     vstpreset::write(File::create("Warm.vstpreset")?, &class, &state)?;
///     Ok(())
/// }
/// ```
#[cfg(feature = "vst3")]
pub use tutti_plugin_host::vstpreset;

pub use tutti_plugin_db::{AuId, ClapId, ClassUid, Format, ParseIdError, PluginId};
pub use tutti_plugin_types::{
    Accepts, Activation, AudioPort, AutomationState, Capacity, Closed, ControlMapping, ControlPage,
    ControlPageId, ControllerCounts, Deactivated, Direction, EditKind, EditorSize, Error,
    ErrorKind, Event, EventPort, Expression, Failed, Host, InstanceId, Layout, LayoutError,
    LogSeverity, MAX_SYSEX_BYTES, MenuAction, MenuItem, MenuPosition, MenuRequest, MidiAccepts,
    NoteId, NoteName, Notice, Notify, OutEvent, OutEvents, OutNoteId, OutOfRange, Output,
    ParamAccepts, ParamChange, ParamFlags, ParamId, ParamInfo, ParamInfoError, ParamModulation,
    ParamRange, PluginLog, PluginSource, PortAccepts, PortConfig, PortConfigId, PortRole, Ports,
    PresetLocation, Process, ProcessError, ProcessMode, ProcessStatus, ProcessorCounts, Program,
    ProgramList, PushError, PushErrorKind, RangeError, RestartReasons, Setup, State, StatePurpose,
    TrackInfo, Transport, TryFromOutEventError, TryWaitError,
};
pub use tutti_rt_main_thread::MainThreadMarker;

/// Runs plugins inside your app.
///
/// This is the simplest way to use a plugin. If the plugin crashes, your app crashes too; to avoid
/// that, use [`server`]. An Audio Unit version 3 that runs in a process of its own does not take
/// your app with it.
///
/// [`Plugin::load`](in_process::Plugin::load) and opening an editor return a
/// [`Reply`](in_process::Reply); the other calls return the answer. Loading an Audio Unit and
/// opening its view need the main thread's run loop to turn, also in a command-line app.
///
/// Start with [`Plugin::load`](in_process::Plugin::load). For ARA, start with `Plugin::ara_factory`
/// (feature `ara`). What it cannot do is in [`limits`](in_process::limits).
///
/// # Examples
///
/// ```no_run
/// use tutti_plugin::in_process::Plugin;
/// use tutti_plugin::{Host, MainThreadMarker, StatePurpose};
///
/// fn main() -> Result<(), Box<dyn std::error::Error>> {
///     let main_thread = MainThreadMarker::new().ok_or("not on the main thread")?;
///     let mut plugin = Plugin::load("Synth.clap", &Host::new("my app", "1.0"), main_thread).try_wait()?;
///     println!("{}", plugin.name());
///     for parameter in plugin.params()? {
///         println!("{}", parameter?.name());
///     }
///     let state = plugin.save(StatePurpose::Project)?;
///     println!("{} bytes of state", state.component.len());
///     plugin.close()?;
///     Ok(())
/// }
/// ```
pub mod in_process {
    #[cfg(unix)]
    pub use tutti_plugin_host::FdEvents;
    /// Here, [`ump`](crate::ump) converts MIDI 2.0, and
    /// [`Scanner::presets`](crate::scan::Scanner::presets) lists the presets installed for a
    /// plugin.
    ///
    #[doc(inline)]
    pub use tutti_plugin_host::limits;
    pub use tutti_plugin_host::{
        AudioUnitProcess, Controller, Editor, Plugin, Processor, Reply, RunLoop,
        then_on_this_thread,
    };
}

/// Runs plugins in a separate process, so that a crash does not take your app with it.
///
/// Start with [`Server::spawn`](server::Server::spawn). For ARA, see `ara` below (feature `ara`).
/// What a server cannot do is in [`limits`](server::limits), and what cannot be done in any host in
/// [`in_process::limits`].
///
/// # Examples
///
/// ```no_run
/// use std::time::Duration;
///
/// use tutti_plugin::server::{Server, Timeouts};
/// use tutti_plugin::{ChildProgram, Host};
///
/// fn main() -> Result<(), Box<dyn std::error::Error>> {
///     // Must come first in `main`.
///     let program = ChildProgram::init()?;
///
///     let timeout = Duration::from_secs(10);
///     let server = Server::spawn(&program, Timeouts::new().with_spawn(timeout)).wait()?;
///     let (plugin, _reports) = server
///         .load("Synth.clap", &Host::new("my app", "1.0"))
///         .wait_timeout(timeout)?;
///     plugin.close().wait_timeout(timeout)?;
///     Ok(())
/// }
/// ```
pub mod server {
    #[cfg(target_os = "macos")]
    pub use tutti_plugin_client::Workgroup;
    pub use tutti_plugin_client::{
        Activate, Close, Controller, Deactivate, Editor, Exit, ExitCause, Plugin, Processor, Reply,
        Report, Reports, Server, ServerKiller, Timeouts, ValueMark, ValueSetter, WaitTimeoutError,
    };
    /// The server on your app's own main thread, on macOS, for Audio Units (feature `in-app`):
    /// [`Server::connect`] with its connector is to it what [`Server::spawn`] is to a process.
    #[cfg(feature = "in-app")]
    pub use tutti_plugin_server::{InAppConnector, InAppServer};
    // What a plugin's reports are read and waited for with.
    pub use tutti_plugin_client::{futures_core, tutti_rt_notify};

    #[doc(inline)]
    pub use tutti_plugin_client::limits;

    /// The guide below imports from `tutti_plugin_client`. From this crate, `Server` is in
    /// [`server`](crate::server), `tutti_ara` is [`ara`](mod@crate::ara) and `tutti_units` is
    /// [`units`](crate::units).
    ///
    #[cfg(feature = "ara")]
    #[doc(inline)]
    pub use tutti_plugin_client::ara;
}

/// Finds the plugins installed on the computer, and their presets.
///
/// A [`Scanner`](scan::Scanner) searches the plugin folders, and on macOS the system's list of
/// Audio Units, and records what it finds in a [`Database`](scan::Database).
///
/// # Examples
///
/// ```no_run
/// use tutti_plugin::ChildProgram;
/// use tutti_plugin::scan::{Database, Scanner};
///
/// fn main() -> Result<(), Box<dyn std::error::Error>> {
///     // Must come first in `main`.
///     let program = ChildProgram::init()?;
///
///     let mut database = Database::new();
///     let scanner = Scanner::new(program, "/home/me/.cache/my-app/scan")?.with_standard_folders();
///     for step in scanner.scan(&mut database) {
///         println!("{step:?}");
///     }
///     for found in database.plugins() {
///         println!("{}", found.plugin.name);
///     }
///     Ok(())
/// }
/// ```
///
/// A real app also saves the database, so that the next scan is faster. The `scan` example shows
/// how.
///
/// List only the instruments of a database:
///
/// ```no_run
/// use tutti_plugin::scan::{Database, PluginRole};
///
/// fn list_instruments(database: &Database) {
///     let instruments = database
///         .plugins()
///         .filter(|found| found.plugin.role() == PluginRole::Instrument);
///     for found in instruments {
///         println!("{}", found.plugin.name);
///     }
/// }
/// # list_instruments(&Database::new());
/// ```
///
/// List the presets of a plugin, to show in a preset browser.
/// [`Scanner::presets`](scan::Scanner::presets) says where they come from, and
/// [`Preset`](scan::Preset) how to load one.
///
/// ```no_run
/// use tutti_plugin::scan::{Database, Scanner};
/// use tutti_plugin::PluginId;
///
/// # fn example(scanner: &Scanner, database: &Database) -> Result<(), Box<dyn std::error::Error>> {
/// let id: PluginId = "clap:com.example.synth".parse()?;
/// let synth = database.preferred(&id).ok_or("not installed")?;
/// for preset in scanner.presets(&synth).wait()?.presets {
///     println!("{}", preset.name);
/// }
/// # Ok(())
/// # }
/// ```
pub mod scan {
    pub use tutti_plugin_db::{
        AttemptId, Contents, Crash, Database, Failure, FailureKind, FileRecord, FileStamp,
        Fingerprint, FoundPlugin, Interruption, InvalidKind, InvalidRecord, IoKind, MalformedKind,
        Note, Observation, PluginFile, PluginRecord, PluginRole, SearchFolder, Skipped,
        SkippedKind, Status, Timestamp,
    };
    pub use tutti_plugin_scan::{
        CancelHandle, Limits, NotScanned, Preset, PresetLimit, Presets, PresetsError, Scan,
        ScanIter, Scanned, Scanner, SkippedPreset,
    };
    // What a scan is read with as a stream, and what a list of presets comes as.
    pub use tutti_plugin_scan::futures_core;
    pub use tutti_plugin_types::{Reply, TryWaitError, WaitTimeoutError};
}

/// Converts between MIDI 2.0 messages and plugin events.
///
/// A [`Converter`](ump::Converter) turns the messages of a MIDI input into events for a plugin, and
/// [`to_ump`](ump::to_ump) turns a plugin's events back into messages, SysEx messages and note
/// expressions included.
///
/// # Examples
///
/// ```
/// use tutti_plugin::Event;
/// use tutti_plugin::midi1::MidiChannel;
/// use tutti_plugin::midi1::channel_voice::NoteNumber;
/// use tutti_plugin::ump::function_block::GroupsSpanned;
/// use tutti_plugin::ump::midi2::{Attribute, ChannelVoice, Velocity};
/// use tutti_plugin::ump::{Address, Converter, Group, Message, Ump};
/// use tutti_plugin::units::Semitones;
///
/// // A full pitch bend moves a note by 48 semitones, unless the MIDI device says otherwise.
/// let mut converter = Converter::new(GroupsSpanned::MIN, Semitones::new(48.0));
///
/// let note_on = ChannelVoice::NoteOn {
///     note: NoteNumber::new(60).unwrap(),
///     velocity: Velocity::MAX,
///     attribute: Attribute::NoAttributeData,
/// };
/// let address = Address {
///     group: Group::new(0).unwrap(),
///     channel: MidiChannel::new(0).unwrap(),
/// };
/// let packet = Ump::from(Message::midi2(address, note_on));
///
/// // Push each event to the plugin, at the time of the packet.
/// let events = converter.convert(0, packet);
/// assert!(matches!(events.collect::<Vec<_>>()[..], [Event::NoteOn { .. }]));
/// ```
pub mod ump {
    pub use tutti_plugin_ump::{
        Converter, Counts, Events, MAX_EVENTS, Packets, ToUmpError, to_ump,
    };
    /// The crate of the packets and messages themselves, `tutti_ump`.
    #[doc(no_inline)]
    pub use tutti_ump::*;
}

/// Your own app, used as the program that scans and servers start.
///
/// Scans and servers run plugins in another process, and that process needs a program. Instead of
/// shipping a second one, your app can start itself again: [`init`](Self::init) notices when that
/// has happened and does the work of the child process.
///
/// # Examples
///
/// ```no_run
/// use tutti_plugin::ChildProgram;
///
/// fn main() -> Result<(), Box<dyn std::error::Error>> {
///     let program = ChildProgram::init()?;
///
///     // Only your app gets here. Pass `program` to `Server::spawn` or `Scanner::new`.
///     # let _ = program;
///     Ok(())
/// }
/// ```
#[derive(Clone, Debug)]
pub struct ChildProgram(PathBuf);

impl ChildProgram {
    /// Does the work of a child process if this is one, and otherwise returns your app's program.
    ///
    /// Call this first in `main`. In a child process it never returns, so anything before it also
    /// runs in every child.
    ///
    /// If your app starts slowly, you can use a small program of your own instead, whose `main`
    /// only calls this function. Give its path to scans and servers. You also need one to run
    /// plugins built for another processor than your app.
    ///
    /// # Errors
    ///
    /// The system does not say where your app's program is.
    pub fn init() -> io::Result<ChildProgram> {
        if tutti_plugin_server::started_as_server() {
            std::process::exit(tutti_plugin_server::run().into());
        }
        if tutti_plugin_scan::started_as_child() {
            std::process::exit(tutti_plugin_scan::run_child().into());
        }
        std::env::current_exe().map(ChildProgram)
    }
}

impl AsRef<Path> for ChildProgram {
    fn as_ref(&self) -> &Path {
        &self.0
    }
}

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;
