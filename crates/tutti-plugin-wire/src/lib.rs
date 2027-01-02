//! The messages that a plugin server and the app that started it send each other.
//!
//! It is for `tutti-plugin-client` (the app's side) and `tutti-plugin-server` (the other process)
//! alone. An app has no need for it: use
//! [`tutti-plugin`](https://github.com/tutti-audio/tutti-plugin).
//!
//! Each message is one value, encoded with `postcard` and sent over `tutti-ipc-channel`. The two
//! crates are built from one revision. The server's first message says which [`PROTOCOL`] and
//! [`VERSION`] it was built with, and no other is spoken with.

#![forbid(unsafe_code)]
#![allow(
    missing_docs,
    reason = "the fields are named by what the two crates do with them"
)]

use std::borrow::Cow;
use std::ffi::OsString;
use std::ops::Deref;

use serde::{Deserialize, Serialize};
use tutti_plugin_db::PluginId;
use tutti_plugin_types::rgb::RGBA8;
use tutti_plugin_types::{
    Accepts, Activation, AutomationState, Closed, ControlMapping, ControlPage, ControllerCounts,
    EditorSize, Error, ErrorKind, InstanceId, MenuAction, MenuItem, NoteName, Notice, ParamId,
    ParamInfo, PortConfig, PortConfigId, Ports, PresetLocation, ProgramList, Setup, State,
    StatePurpose, TrackInfo,
};
use tutti_units::Normalized;

#[cfg(feature = "ara")]
pub mod ara;
/// Without ARA no ARA message is read or written, and a server built so answers that it was.
#[cfg(not(feature = "ara"))]
pub mod ara {
    use std::marker::PhantomData;

    use serde::{Deserialize, Serialize};

    /// A request, which is not read: it takes none of the message's bytes.
    #[derive(Debug, Serialize, Deserialize)]
    pub struct Ask<'a>(PhantomData<&'a ()>);

    /// An answer, which there is none of.
    #[derive(Debug, Serialize, Deserialize)]
    pub enum Reply {}

    /// News of a document, which there is none of.
    #[derive(Debug, Serialize, Deserialize)]
    pub enum Notify {}

    #[cfg(test)]
    mod tests {
        use tutti_plugin_types::InstanceId;

        use super::*;
        use crate::{Request, decode, encode};

        /// A server built without ARA reads the request of a client built with it, whatever follows
        /// the call's number, and so can answer it.
        #[test]
        fn a_request_is_read_without_its_content() {
            let request = Request {
                call: 3,
                plugin: InstanceId(2),
                ask: crate::Ask::Ara(Ask(PhantomData)),
            };
            let mut bytes = encode("ara", &request).expect("encoded");
            bytes.extend([0xff; 16]);
            let read: Request<'_> = decode(&bytes).expect("read");
            assert_eq!(read.call, 3);
            assert!(matches!(read.ask, crate::Ask::Ara(_)));
        }
    }
}
#[cfg(feature = "ara")]
pub mod audio;
pub mod block;
pub mod table;

/// The number of this protocol.
pub const PROTOCOL: u32 = 27;

/// The version of this crate, which a server must be built with.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The first argument of a program the client starts as its server.
pub const SERVER_FLAG: &str = "--tutti-plugin-server";

/// The longest message either side sends or takes, in bytes. A plugin's state is the one thing that
/// comes near it.
pub const MAX_MESSAGE: usize = 1 << 30;

/// The server's first message. Its form never changes, so that any client can read what any server
/// speaks.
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

/// The longest a call's number is once encoded.
const NUMBER_ROOM: usize = 10;

/// A [`Request`] that is encoded but for its call's number, which the sender gives it where it
/// queues it. So a long request is encoded before the sender takes its lock.
#[derive(Debug)]
pub struct Unnumbered(Vec<u8>);

impl Unnumbered {
    /// Encodes `ask` about `plugin`.
    ///
    /// # Errors
    ///
    /// As [`encode`]'s, of the request under any number.
    pub fn new(plugin: InstanceId, ask: &Ask<'_>) -> Result<Unnumbered, Error> {
        let call = ask.name();
        check_len(call, &(u64::MAX, plugin, ask))?;
        // A request is its fields one after another, and the number is the first.
        postcard::to_extend(&(plugin, ask), vec![0; NUMBER_ROOM])
            .map(Unnumbered)
            .map_err(|e| not_encoded(call, e))
    }

    /// The request under the number `call`. Copies no more than the number.
    pub fn number(self, call: u64) -> Numbered {
        let mut bytes = self.0;
        let mut number = [0; NUMBER_ROOM];
        // A `u64` takes at most `NUMBER_ROOM` bytes, so it is never refused.
        let len = postcard::to_slice(&call, &mut number).map_or(0, |number| number.len());
        let start = NUMBER_ROOM - len;
        bytes[start..NUMBER_ROOM].copy_from_slice(&number[..len]);
        Numbered { bytes, start }
    }
}

/// The bytes of a [`Request`] that has its number, from [`Unnumbered::number`].
#[derive(Debug)]
pub struct Numbered {
    bytes: Vec<u8>,
    start: usize,
}

impl Deref for Numbered {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        &self.bytes[self.start..]
    }
}

/// A window of the app's, by the id its window system knows it by.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Parent {
    /// An X11 window.
    X11(u32),
    /// A Win32 `HWND`.
    Win32(u64),
    /// An `NSView` that the server in the app's process keeps, by the number it gave for it. It
    /// means nothing to a server that is a process of its own.
    AppKit(u64),
}

#[derive(Debug, Serialize, Deserialize)]
pub enum Ask<'a> {
    /// The plugin of a file, or without one, that the system finds by its id.
    Load {
        file: Option<OsString>,
        id: Option<PluginId>,
        host_name: String,
        host_version: String,
    },
    /// The audio threads of every plugin join the workgroup of this name (macOS), or leave the one
    /// they are in.
    SetWorkgroup(Option<Cow<'a, str>>),
    Ports,
    Params,
    Save(StatePurpose),
    /// The last is the turn of this act, which the values it replaces are older than.
    Restore(Cow<'a, State>, StatePurpose, u64),
    PortConfigs,
    CurrentPortConfig,
    SelectPortConfig(PortConfigId),
    NoteNames,
    /// The parameter that does what `param` did in the plugin `replaced`.
    CompatibleParam {
        replaced: Cow<'a, PluginId>,
        param: ParamId,
    },
    Programs,
    ControlPages,
    ShowAutomation {
        param: ParamId,
        state: AutomationState,
        color: Option<RGBA8>,
    },
    ShowMapping {
        param: ParamId,
        mapping: Option<Cow<'a, ControlMapping>>,
    },
    LoadPreset {
        location: Cow<'a, PresetLocation>,
        key: Option<Cow<'a, str>>,
        turn: u64,
    },
    /// The plugin's items for a menu of the app's.
    MenuItems {
        param: Option<ParamId>,
    },
    RunMenuItem(MenuAction),
    /// Bypasses a plugin that has no parameter for it.
    SetBypass(bool),
    IsBypassed,
    /// The track the plugin is on.
    SetTrack(Cow<'a, TrackInfo>),
    /// Activates the plugin and runs its blocks on a thread of its own. The exchange's handles
    /// travel with this message; its slots are those of [`block::Shape`] for `setup` and the sample
    /// width.
    Activate {
        setup: Setup,
        /// `f64` samples, or `f32`.
        wide: bool,
        /// The parameters whose values the plugin's user edited, that no take of the app's has had.
        edits: Vec<ParamId>,
        /// How many parameters the table sent with this has room for: its handle is the last.
        room: u32,
    },
    /// Stops the audio thread and deactivates. `pending` are the values the client does not know
    /// the plugin to have, each with its turn: the server may never have had them, and the
    /// deactivated plugin keeps those the server has nothing newer than.
    Deactivate {
        pending: Vec<(ParamId, Normalized, u64)>,
    },
    /// The app dropped the controller of an active plugin.
    Abandon,
    /// The app set a value: a VST 3 edit controller or an Audio Unit is told at once.
    /// Values for an active plugin's controller, each with its turn. `mark` is the client's count
    /// of the values it has given, up to these.
    SetValues {
        mark: u64,
        values: Vec<(ParamId, Normalized, u64)>,
    },
    /// Every value of an active plugin's controller.
    ReadValues,
    /// How long the server's audio threads have been in a block.
    Blocked,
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
    /// An ARA request about the object `Request::plugin` numbers. A server built without ARA
    /// answers that it was. The exchanges of a document's audio travel with the request that makes
    /// it.
    Ara(#[serde(borrow)] ara::Ask<'a>),
}

impl Ask<'_> {
    /// The call's name, as an error's reason starts with it.
    pub fn name(&self) -> &'static str {
        match self {
            Ask::Load { .. } => "load",
            Ask::SetWorkgroup(_) => "set_workgroup",
            Ask::Ports => "ports",
            Ask::Params => "params",
            Ask::Save(_) => "save",
            Ask::Restore(..) => "restore",
            Ask::SetBypass(_) => "set_bypass",
            Ask::IsBypassed => "is_bypassed",
            Ask::SetTrack(_) => "set_track",
            Ask::PortConfigs => "port_configs",
            Ask::CurrentPortConfig => "current_port_config",
            Ask::SelectPortConfig(_) => "select_port_config",
            Ask::NoteNames => "note_names",
            Ask::CompatibleParam { .. } => "compatible_param",
            Ask::Programs => "programs",
            Ask::ControlPages => "control_pages",
            Ask::ShowAutomation { .. } => "show_automation",
            Ask::ShowMapping { .. } => "show_mapping",
            Ask::LoadPreset { .. } => "load_preset",
            Ask::MenuItems { .. } => "menu_items",
            Ask::RunMenuItem(_) => "run_menu_item",
            Ask::Activate { .. } => "activate",
            Ask::Deactivate { .. } => "deactivate",
            Ask::Abandon => "abandon",
            Ask::SetValues { .. } => "set",
            Ask::ReadValues => "read_values",
            Ask::Blocked => "blocked",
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
        /// Of each [`Notice::Edit`] with a value among them, in order: the turn of the value.
        turns: Vec<u64>,
    },
    /// The counts of an active plugin's controller changed.
    Status {
        plugin: InstanceId,
        counts: ControllerCounts,
    },
    /// The editor of `plugin` opened or closed, sent before what follows from it.
    /// The plugin has every value up to `mark`, and what it reported before it had them has been
    /// sent ahead of this.
    Reached { plugin: InstanceId, mark: u64 },
    Editor {
        plugin: InstanceId,
        open: bool,
        /// Of one that closed: the CLAP gestures its end ended, by parameter and number.
        ended: Vec<(ParamId, u32)>,
    },
    /// What an ARA document has to say.
    Ara {
        target: InstanceId,
        news: ara::Notify,
    },
}

/// A value a VST 3 controller refused.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct Refused {
    pub id: ParamId,
    /// The turn of the refused value.
    pub turn: u64,
    /// The value that still waits for the plugin, with its turn.
    pub before: Option<(Normalized, u64)>,
}

#[derive(Debug, Serialize, Deserialize)]
pub enum Answer {
    /// What [`Ask::SetValues`] answers.
    ValuesSet {
        refused: Vec<Refused>,
    },
    Loaded {
        /// Whether the plugin has an editor, as far as that is known without making one: true for
        /// VST 3.
        editor: bool,
        /// Which plugin was loaded.
        plugin_id: PluginId,
        /// The plugin's own name.
        name: String,
        /// Who made it, when it says.
        vendor: Option<String>,
        /// Its version, when it says.
        version: Option<String>,
    },
    Ports(Ports),
    Params(Vec<Result<ParamInfo, Error>>),
    /// `turn_table` is what the table of an active plugin had of each parameter, in id order,
    /// before the state was read.
    Saved {
        state: State,
        turns: Vec<u64>,
    },
    PortConfigs(Vec<PortConfig>),
    CurrentPortConfig(Option<PortConfigId>),
    NoteNames(Vec<NoteName>),
    CompatibleParam(Option<ParamId>),
    Programs(Vec<ProgramList>),
    ControlPages(Vec<ControlPage>),
    MenuItems(Vec<MenuItem>),
    /// Of a request that answers nothing else.
    Done,
    /// Of [`Ask::Restore`] and [`Ask::LoadPreset`]: the plugin has the state.
    Replaced {
        /// Those of [`State::pending`] the plugin takes no value for, each with why. Empty for a
        /// preset.
        refused: Vec<(ParamId, Error)>,
    },
    Activated {
        activation: Box<Activation>,
        /// Every parameter, with what `set` answers for it whatever the value.
        params: Vec<(ParamId, Option<Error>)>,
        /// The parameter that bypasses the plugin.
        bypass_param: Option<ParamId>,
        /// Why the audio thread does not have real-time priority.
        realtime: Option<Error>,
        /// What the processor accepts, for the client's pushes.
        accepts: Box<Accepts>,
        /// Those of the request's `edits` whose values the processor was given, each with its
        /// turn: not one that a restore or a change of the plugin's values came after.
        edits: Vec<(ParamId, u64)>,
    },
    Deactivated {
        stop_error: Option<Error>,
        pending: Vec<(ParamId, Normalized)>,
    },
    /// Of [`Ask::Value`], [`Ask::TextToValue`] and [`Ask::ToNormalized`].
    Value(Normalized),
    Values(Vec<(ParamId, Normalized)>),
    /// Of [`Ask::Activate`]: the plugin has this many parameters, more than the table sent has
    /// room for. Nothing was activated.
    NeedsRoom(u32),
    /// The longest any audio thread has been in the block it is in, in nanoseconds.
    Blocked(Option<u64>),
    Bypassed(bool),
    Text(String),
    Plain(f64),
    /// Of [`Ask::OpenEditorIn`], [`Ask::EditorSize`] and [`Ask::EditorAdjustSize`].
    EditorSize(EditorSize),
    EditorCanResize(bool),
    Closed(Closed),
    /// Of [`Ask::Ara`].
    Ara(ara::Reply),
}

#[cfg(all(test, unix))]
mod tests {
    use std::borrow::Cow;
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;

    use tutti_plugin_types::{InstanceId, Notice, PresetLocation, StatePurpose};

    use super::{Ask, Request, Unnumbered, decode, encode};

    /// A number is a `postcard` varint of one to ten bytes before the request's other fields.
    #[test]
    fn a_request_numbered_where_it_is_queued_is_read_as_one() {
        for call in [0, 127, 128, u64::MAX] {
            let request = Unnumbered::new(InstanceId(7), &Ask::Save(StatePurpose::Preset))
                .expect("encoded")
                .number(call);
            let read: Request<'_> = decode(&request).expect("read");
            assert_eq!((read.call, read.plugin), (call, InstanceId(7)));
            assert!(matches!(read.ask, Ask::Save(StatePurpose::Preset)));
        }
    }

    /// A path need not be UTF-8, and a notice that names one must not be lost on the way.
    #[test]
    fn a_path_that_is_not_utf8_crosses() {
        let path = OsString::from_vec(b"/presets/\xff.fxp".to_vec());
        let notice = Notice::PresetLoaded {
            location: PresetLocation::File(path.into()),
            key: None,
        };
        let bytes = encode("notices", &Cow::Borrowed(&notice)).expect("encoded");
        assert_eq!(decode::<Notice>(&bytes).expect("decoded"), notice);
    }
}

/// The bytes of `message`, the one place the length of a message is limited.
///
/// # Errors
///
/// [`ErrorKind::InvalidInput`] for a message longer than [`MAX_MESSAGE`], found before any of it is
/// written out, with a reason that starts with `call`. [`ErrorKind::Malformed`] for a value that
/// has no encoding.
pub fn encode(call: &str, message: &impl Serialize) -> Result<Vec<u8>, Error> {
    check_len(call, message)?;
    postcard::to_stdvec(message).map_err(|e| not_encoded(call, e))
}

/// Checks that `message` can be sent, without writing it out.
///
/// # Errors
///
/// As [`encode`]'s.
pub fn check_len(call: &str, message: &impl Serialize) -> Result<(), Error> {
    let len = postcard::experimental::serialized_size(message).map_err(|e| not_encoded(call, e))?;
    if len > MAX_MESSAGE {
        return Err(Error::new(
            ErrorKind::InvalidInput,
            format!("{call}: a message of {len} bytes is longer than the {MAX_MESSAGE} one may be"),
        ));
    }
    Ok(())
}

fn not_encoded(call: &str, error: postcard::Error) -> Error {
    Error::new(ErrorKind::Malformed, format!("{call}: not encoded")).with_source(error)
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
