//! Hosts CLAP and VST 3 plugins.
//!
//! - [`scan`] finds the plugins of the machine and keeps a database of them.
//! - [`in_process`] runs a plugin in the app's own process.
//! - [`server`] runs plugins in another process, so that one that crashes does not take the app with it.
//! - [`ump`] turns MIDI 2.0 messages into plugin events and back.
//!
//! The two ways to run a plugin have the same types under the same names: a `Plugin` is loaded and inactive, and its
//! `activate` splits it into a `Controller` for the main thread and a `Processor` for the audio thread. They differ
//! where a process boundary makes them: what asks a plugin in a server answers with a [`Reply`](server::Reply). The
//! values both take and give are at the root of this crate. The crates of the quantities, buffers and messages among them
//! are here too, as [`units`], [`buffers`], [`events`], [`midi`] and [`music`].
//!
//! ```no_run
//! use tutti_plugin::in_process::Plugin;
//! use tutti_plugin::{Host, MainThreadMarker};
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let main = MainThreadMarker::new().ok_or("not the main thread")?;
//! let mut plugin = Plugin::load("Dexed.clap", &Host::new("my app", "1.0"), main)?;
//! println!("{:?}", plugin.ports()?);
//! # Ok(())
//! # }
//! ```
#![forbid(unsafe_code)]

use std::io;
use std::path::{Path, PathBuf};

pub use dpi;
pub use keyboard_types;
pub use raw_window_handle;
#[cfg(feature = "ara")]
pub use tutti_ara;
pub use tutti_buffers as buffers;
#[cfg(feature = "clap")]
pub use tutti_clap;
pub use tutti_events as events;
pub use tutti_midi1 as midi;
pub use tutti_music as music;
pub use tutti_plugin_db::{ClapId, ClassUid, Format, ParseIdError, PluginId};
pub use tutti_plugin_types::{
    Activation, AudioPort, Capacity, Closed, ControllerCounts, Deactivated, Direction, EditKind,
    EditorSize, Error, ErrorKind, Event, EventPort, Expression, Failed, Host, InstanceId, Layout,
    LayoutError, LogSeverity, NoteId, Notice, OutEvent, OutNoteId, OutOfRange, Output, ParamChange,
    ParamFlags, ParamId, ParamInfo, ParamInfoError, ParamModulation, ParamRange, PluginLog,
    PluginSource, Ports, Process, ProcessError, ProcessMode, ProcessorCounts, PushError,
    PushErrorKind, RangeError, RestartReasons, Role, Setup, State, Transport, Wake,
};
pub use tutti_rt_main_thread::MainThreadMarker;
pub use tutti_units as units;
#[cfg(feature = "vst3")]
pub use tutti_vst3;

/// Running plugins in the app's own process.
pub mod in_process {
    #[cfg(unix)]
    pub use tutti_plugin_host::FdEvents;
    pub use tutti_plugin_host::{Controller, Editor, Plugin, Processor, RunLoop};
}

/// Running plugins in a server process.
pub mod server {
    pub use tutti_plugin_client::{
        Activate, Close, Controller, Deactivate, Editor, Plugin, Processor, RecvTimeoutError,
        Reply, Server, TryRecvError,
    };

    /// ARA on the plugins of a server: `tutti_ara`'s document, whose answers arrive as replies.
    #[cfg(feature = "ara")]
    pub mod ara {
        pub use tutti_plugin_client::{
            AraFactory, Bound, CloseError, Content, ContentEvent, ContentTarget,
            DocumentController, Edit, EditOutcome, EditorRenderer, EditorView, Events,
            HeadTailTimes, Initialized, Notices, PlaybackRenderer,
        };
    }
}

/// Finding the machine's plugins.
pub mod scan {
    pub use tutti_plugin_db::{
        AttemptId, Contents, Crash, Database, Failure, FailureKind, FileRecord, FileStamp,
        Fingerprint, Interruption, InvalidKind, InvalidRecord, IoKind, MalformedKind, Note,
        Observation, PluginFile, PluginInFile, PluginRecord, SearchRoot, Skipped, SkippedKind,
        Status, Timestamp,
    };
    pub use tutti_plugin_probe::{CancelHandle, Limits, NotScanned, Scan, Scanned, Scanner};
}

/// MIDI 2.0 messages as plugin events.
pub mod ump {
    pub use tutti_plugin_ump::{Converter, Counts, MAX_EVENTS, ToUmpError, to_ump};
    pub use tutti_ump;
}

/// The running program, as the one that [scans](scan::Scanner::new) and [servers](server::Server::spawn) start as their
/// child.
#[derive(Clone, Debug)]
pub struct ChildProgram(PathBuf);

impl ChildProgram {
    /// Lets this program be its own child. Call it first in `main`.
    ///
    /// Scans and servers start this program again as their child, and in such a child this call does the child's work
    /// and ends the process: it does not return.
    ///
    /// An app whose own start is slow, or whose plugins are built for another processor, ships a small program whose
    /// `main` calls this and nothing else, and gives scans and servers that program's path.
    ///
    /// # Errors
    ///
    /// The OS does not say where the running program is.
    pub fn init() -> io::Result<ChildProgram> {
        if tutti_plugin_server::started_as_server() {
            std::process::exit(tutti_plugin_server::run().into());
        }
        if tutti_plugin_probe::started_as_probe() {
            std::process::exit(tutti_plugin_probe::run().into());
        }
        std::env::current_exe().map(ChildProgram)
    }
}

impl AsRef<Path> for ChildProgram {
    fn as_ref(&self) -> &Path {
        &self.0
    }
}
