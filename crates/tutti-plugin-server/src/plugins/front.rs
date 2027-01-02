//! What the [`Plugins`](super::Plugins) of a connection get from its front.

use crate::os;
use std::sync::mpsc::Sender;

use tutti_ipc_channel::Sender as Channel;
#[cfg(feature = "in-app")]
use tutti_plugin_host::{AudioUnitProcess, MainThreadMarker, Plugin};
use tutti_plugin_types::{Error, ErrorKind};
#[cfg(feature = "in-app")]
use tutti_plugin_types::{Host, PluginSource, Reply};
use tutti_plugin_wire::Ask;

use crate::audio::OnAudioPanic;

/// Where a connection's answers and notices go.
pub(crate) enum Outbox {
    /// Written here, on the main thread, which a server that is a process of its own may wait in.
    Channel(Channel),
    /// To a thread that writes them: the main thread of an app never waits for the client.
    #[cfg_attr(
        not(feature = "in-app"),
        expect(dead_code, reason = "the in-app front's alone")
    )]
    Queue(Sender<Vec<u8>>),
}

impl Outbox {
    /// Sends `message`, or queues it; false when it cannot be, the client being gone.
    pub(super) fn send(&mut self, message: Vec<u8>) -> bool {
        match self {
            Outbox::Channel(channel) => channel.send(&message).is_ok(),
            Outbox::Queue(queue) => queue.send(message).is_ok(),
        }
    }
}

/// Which plugins a connection loads.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Loads {
    Any,
    /// Audio Units, each in a process of Apple's: no plugin's sound code runs in this one.
    #[cfg(feature = "in-app")]
    SeparateAudioUnits,
}

/// What a front says of one connection.
pub(crate) struct Fronted {
    pub(crate) on_audio_panic: OnAudioPanic,
    pub(crate) loads: Loads,
    /// The editor windows, which the front that is a program of its own has: they make its process
    /// an application of their own and take the process that started it for the app. A front
    /// without them has no editors, and nothing of the core then reaches either.
    pub(crate) windows: Option<os::Windows>,
    pub(crate) has_ara: bool,
    /// Told each call's number as it is taken.
    pub(crate) on_take: Option<Box<dyn Fn(u64)>>,
}

impl Fronted {
    /// Why `ask` is not served here, if it is not.
    pub(super) fn refusal(&self, ask: &Ask<'_>) -> Option<Error> {
        let what = match ask {
            Ask::OpenEditor { .. }
            | Ask::OpenEditorIn { .. }
            | Ask::EditorSize
            | Ask::EditorCanResize
            | Ask::EditorAdjustSize { .. }
            | Ask::EditorSetSize { .. }
            | Ask::EditorSetScale { .. }
            | Ask::CloseEditor
                if self.windows.is_none() =>
            {
                "editor: the server in your app makes no window yet"
            }
            Ask::Ara(_) if !self.has_ara => "ara: the server in your app has no ARA yet",
            _ => return None,
        };
        Some(Error::new(ErrorKind::Unsupported, what))
    }
}

/// Loads an Audio Unit in a process of its own, and nothing else.
#[cfg(feature = "in-app")]
pub(super) fn load_separate(
    source: PluginSource,
    host: &Host,
    main: MainThreadMarker,
) -> Reply<Plugin> {
    use tutti_plugin_host::tutti_plugin_db::Format;

    match source.format() {
        Ok(Format::Au) => Plugin::load_in(source, host, AudioUnitProcess::Separate, main),
        Ok(_) => {
            let what = "load: the server in your app loads Audio Units alone";
            let error = Error::new(ErrorKind::Unsupported, what);
            Reply::ready(Err(error.with_plugin(&source)))
        }
        Err(error) => Reply::ready(Err(error)),
    }
}
