//! The messages between a client and its server: `postcard` over `tutti-ipc-channel`, one value per message.
//!
//! It is `tutti-plugin-client`'s and `tutti-plugin-server`'s alone: the two are built from one revision, the server's
//! first message says which, and no other is spoken with.
#![forbid(unsafe_code)]
#![allow(
    missing_docs,
    reason = "the fields are named by what the two crates do with them"
)]

use std::borrow::Cow;
use std::ffi::OsString;

use serde::{Deserialize, Serialize};
use tutti_plugin_db::PluginId;
use tutti_plugin_types::{
    Activation, Closed, ControllerCounts, EditorSize, Error, ErrorKind, InstanceId, Notice,
    ParamId, ParamInfo, Ports, Setup, State,
};
use tutti_units::Normalized;

#[cfg(feature = "ara")]
pub mod ara;
#[cfg(feature = "ara")]
pub mod audio;
pub mod block;

/// The number of this protocol.
pub const PROTOCOL: u32 = 7;

/// The version of this crate, which a server must be built with.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The first argument of a program the client starts as its server.
pub const SERVER_FLAG: &str = "--tutti-plugin-server";

/// The longest message either side sends or takes, in bytes. A plugin's state is the one thing that comes near it.
pub const MAX_MESSAGE: usize = 1 << 30;

/// The server's first message. Its form never changes, so that any client can read what any server speaks.
#[derive(Debug, Serialize, Deserialize)]
pub struct Hello {
    pub protocol: u32,
    pub version: String,
}

/// From the client: `ask` about `plugin`, answered under the number `call`.
#[derive(Debug, Serialize, Deserialize)]
pub struct Request<'a> {
    pub call: u64,
    pub plugin: InstanceId,
    #[serde(borrow)]
    pub ask: Ask<'a>,
}

/// A window of the app's, by the id its window system knows it by.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Parent {
    /// An X11 window.
    X11(u32),
    /// A Win32 `HWND`.
    Win32(u64),
}

#[derive(Debug, Serialize, Deserialize)]
pub enum Ask<'a> {
    Load {
        file: OsString,
        id: Option<PluginId>,
        host_name: String,
        host_version: String,
    },
    Ports,
    Params,
    Save,
    Restore(Cow<'a, State>),
    /// Activates the plugin and runs its blocks on a thread of its own. The exchange's handles travel with this
    /// message; its slots are those of [`block::Shape`] for `setup` and the sample width.
    Activate {
        setup: Setup,
        /// `f64` samples, or `f32`.
        wide: bool,
        /// The values of the edits of the inactive plugin's user that no take of the app's has had.
        edits: Vec<(ParamId, Normalized)>,
    },
    /// Stops the audio thread and deactivates.
    Deactivate,
    /// The app dropped the controller of an active plugin.
    Abandon,
    /// The app set a value: a VST 3 edit controller is told at once.
    Tell {
        id: ParamId,
        value: Normalized,
    },
    Value {
        id: ParamId,
    },
    ValueToText {
        id: ParamId,
        value: Normalized,
    },
    TextToValue {
        id: ParamId,
        text: Cow<'a, str>,
    },
    ToPlain {
        id: ParamId,
        value: Normalized,
    },
    ToNormalized {
        id: ParamId,
        plain: f64,
    },
    /// Opens the editor in a window of the server's titled `title`.
    OpenEditor {
        title: Cow<'a, str>,
    },
    /// Opens the editor in a window of the server's inside `parent`, at `scale`.
    OpenEditorIn {
        parent: Parent,
        scale: f64,
    },
    CloseEditor,
    /// The size of the editor.
    EditorSize,
    EditorCanResize,
    EditorAdjustSize {
        size: EditorSize,
    },
    /// The app resized its window.
    EditorSetSize {
        size: EditorSize,
    },
    EditorSetScale {
        scale: f64,
    },
    Close,
    /// An ARA request: the bytes of a `wire::ara::Ask`, about the object `Request::plugin` numbers. A server built
    /// without ARA answers that it was. The exchanges of a document's audio travel with the request that makes it.
    Ara(#[serde(borrow, with = "serde_bytes")] Cow<'a, [u8]>),
}

impl Ask<'_> {
    /// The call's name, as an error's reason starts with it.
    pub fn name(&self) -> &'static str {
        match self {
            Ask::Load { .. } => "load",
            Ask::Ports => "ports",
            Ask::Params => "params",
            Ask::Save => "save",
            Ask::Restore(_) => "restore",
            Ask::Activate { .. } => "activate",
            Ask::Deactivate => "deactivate",
            Ask::Abandon => "abandon",
            Ask::Tell { .. } => "set",
            Ask::Value { .. } => "value",
            Ask::ValueToText { .. } => "value_to_text",
            Ask::TextToValue { .. } => "text_to_value",
            Ask::ToPlain { .. } => "to_plain",
            Ask::ToNormalized { .. } => "to_normalized",
            Ask::OpenEditor { .. } | Ask::OpenEditorIn { .. } => "open",
            Ask::CloseEditor => "close",
            Ask::EditorSize => "size",
            Ask::EditorCanResize => "can_resize",
            Ask::EditorAdjustSize { .. } => "adjust_size",
            Ask::EditorSetSize { .. } => "set_size",
            Ask::EditorSetScale { .. } => "set_scale",
            Ask::Close => "close",
            Ask::Ara(_) => "ara",
        }
    }
}

/// From the server, after its [`Hello`].
#[derive(Debug, Serialize, Deserialize)]
pub enum Message {
    Answer {
        call: u64,
        plugin: InstanceId,
        answer: Result<Answer, Error>,
    },
    /// What `plugin` told its host, sent before the answer of the call that raised it.
    Notices {
        plugin: InstanceId,
        notices: Vec<Notice>,
    },
    /// What an active plugin's controller reads changed.
    Status {
        plugin: InstanceId,
        activation: Activation,
        counts: ControllerCounts,
    },
    /// The editor of `plugin` opened or closed, sent before what follows from it.
    Editor { plugin: InstanceId, open: bool },
    /// What an ARA document has to say: the bytes of a `wire::ara::Notify`.
    Ara {
        target: InstanceId,
        #[serde(with = "serde_bytes")]
        body: Vec<u8>,
    },
}

#[derive(Debug, Serialize, Deserialize)]
pub enum Answer {
    Loaded,
    Ports(Ports),
    Params(Vec<Result<ParamInfo, Error>>),
    Saved(State),
    Restored,
    Activated {
        activation: Activation,
        /// Every parameter, with what `set` answers for it whatever the value.
        params: Vec<(ParamId, Option<Error>)>,
        /// Why the audio thread does not have real-time priority.
        realtime: Option<Error>,
    },
    Deactivated {
        refused: Option<Error>,
        pending: Vec<(ParamId, Normalized)>,
    },
    Abandoned,
    Told,
    /// Of [`Ask::Value`], [`Ask::TextToValue`] and [`Ask::ToNormalized`].
    Value(Normalized),
    Text(String),
    Plain(f64),
    EditorOpened,
    /// Of [`Ask::OpenEditorIn`], with the editor's size.
    Embedded(EditorSize),
    EditorClosed,
    EditorSize(EditorSize),
    EditorCanResize(bool),
    /// Of [`Ask::EditorSetSize`] and [`Ask::EditorSetScale`].
    EditorSet,
    Closed(Closed),
    /// Of [`Ask::Ara`]: the bytes of a `Result<wire::ara::Answer, tutti_ara::Error>`.
    Ara(#[serde(with = "serde_bytes")] Vec<u8>),
}

/// The bytes of `message`, the one place the length of a message is limited.
///
/// # Errors
///
/// [`ErrorKind::InvalidInput`] for a message longer than [`MAX_MESSAGE`], found before any of it is written out, with
/// a reason that starts with `call`. [`ErrorKind::Malformed`] for a value that has no encoding.
pub fn encode(call: &str, message: &impl Serialize) -> Result<Vec<u8>, Error> {
    let failed = |e: postcard::Error| {
        Error::new(ErrorKind::Malformed, format!("{call}: not encoded")).with_source(e)
    };
    let len = postcard::experimental::serialized_size(message).map_err(failed)?;
    if len > MAX_MESSAGE {
        return Err(Error::new(
            ErrorKind::InvalidInput,
            format!("{call}: a message of {len} bytes is longer than the {MAX_MESSAGE} one may be"),
        ));
    }
    postcard::to_stdvec(message).map_err(failed)
}

/// The value a message's bytes are.
///
/// # Errors
///
/// [`ErrorKind::Malformed`] for bytes that are no such value.
pub fn decode<'a, T: Deserialize<'a>>(message: &'a [u8]) -> Result<T, Error> {
    postcard::from_bytes(message).map_err(|e| {
        Error::new(ErrorKind::Malformed, "a message that cannot be read").with_source(e)
    })
}
