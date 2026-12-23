use std::error::Error;
use std::fmt;
use std::path::Path;
use std::str::FromStr;

#[cfg(feature = "serde")]
use serde::{Deserialize, Serialize};

/// A plugin format. The text form is `clap` or `vst3`: `Display`, `FromStr` and serde agree.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "lowercase"))]
#[non_exhaustive]
pub enum Format {
    /// CLAP.
    Clap,
    /// VST 3.
    Vst3,
}

impl fmt::Display for Format {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Format::Clap => "clap",
            Format::Vst3 => "vst3",
        })
    }
}

impl FromStr for Format {
    type Err = ParseIdError;

    fn from_str(s: &str) -> Result<Self, ParseIdError> {
        match s {
            "clap" => Ok(Format::Clap),
            "vst3" => Ok(Format::Vst3),
            _ => Err(ParseIdError::new("format (`clap` or `vst3`)", s)),
        }
    }
}

/// The persisted identity of a plugin: its format and the id that format gives it.
///
/// The text form is `clap:<id>` or `vst3:<32 HEX>`; it is what `Display`, `FromStr` and serde use. A path is not
/// part of an identity: a plugin that moves keeps its id.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[cfg_attr(feature = "serde", serde(try_from = "String", into = "String"))]
pub enum PluginId {
    /// A CLAP plugin: the descriptor's `id`.
    Clap(ClapId),
    /// A VST 3 plugin: the class id of its processor class.
    Vst3(ClassUid),
}

impl Format {
    /// The format a file's name says: `.clap` or `.vst3`, in any letter case on Windows and exactly elsewhere, as the
    /// formats' own hosts compare it. It does not look at the file.
    pub fn from_path(path: &Path) -> Option<Format> {
        let extension = path.extension()?;
        let is = |text: &str| match cfg!(windows) {
            true => extension.eq_ignore_ascii_case(text),
            false => extension == text,
        };
        [(Format::Clap, "clap"), (Format::Vst3, "vst3")]
            .into_iter()
            .find_map(|(format, text)| is(text).then_some(format))
    }
}

impl PluginId {
    /// The format this id belongs to.
    pub fn format(&self) -> Format {
        match self {
            PluginId::Clap(_) => Format::Clap,
            PluginId::Vst3(_) => Format::Vst3,
        }
    }
}

impl fmt::Display for PluginId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PluginId::Clap(id) => write!(f, "clap:{id}"),
            PluginId::Vst3(uid) => write!(f, "vst3:{uid}"),
        }
    }
}

impl FromStr for PluginId {
    type Err = ParseIdError;

    fn from_str(s: &str) -> Result<Self, ParseIdError> {
        if let Some(id) = s.strip_prefix("clap:") {
            id.parse().map(PluginId::Clap)
        } else if let Some(uid) = s.strip_prefix("vst3:") {
            uid.parse().map(PluginId::Vst3)
        } else {
            Err(ParseIdError::new(
                "plugin id (`clap:<id>` or `vst3:<32 hex digits>`)",
                s,
            ))
        }
    }
}

impl From<ClapId> for PluginId {
    fn from(id: ClapId) -> Self {
        PluginId::Clap(id)
    }
}

impl From<ClassUid> for PluginId {
    fn from(uid: ClassUid) -> Self {
        PluginId::Vst3(uid)
    }
}

impl From<PluginId> for String {
    fn from(id: PluginId) -> String {
        id.to_string()
    }
}

impl TryFrom<String> for PluginId {
    type Error = ParseIdError;

    fn try_from(s: String) -> Result<Self, ParseIdError> {
        s.parse()
    }
}

/// A CLAP plugin id: the descriptor's `id` string.
///
/// It is compared bytewise and never trimmed or case-folded: the spec gives no equivalence, so an id with a
/// trailing space is a different id. It is not blank (empty or only whitespace) and holds no NUL.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[cfg_attr(feature = "serde", serde(try_from = "String", into = "String"))]
pub struct ClapId(String);

impl ClapId {
    /// The id, or `None` when `id` is blank or holds a NUL.
    pub fn new(id: String) -> Option<Self> {
        usable(&id).then_some(ClapId(id))
    }

    /// The id's text.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

fn usable(id: &str) -> bool {
    !id.trim().is_empty() && !id.contains('\0')
}

impl AsRef<str> for ClapId {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ClapId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl FromStr for ClapId {
    type Err = ParseIdError;

    fn from_str(s: &str) -> Result<Self, ParseIdError> {
        ClapId::new(s.to_owned()).ok_or_else(|| ParseIdError::new("CLAP id (not blank, no NUL)", s))
    }
}

impl From<ClapId> for String {
    fn from(id: ClapId) -> String {
        id.0
    }
}

impl TryFrom<String> for ClapId {
    type Error = ParseIdError;

    fn try_from(s: String) -> Result<Self, ParseIdError> {
        if usable(&s) {
            Ok(ClapId(s))
        } else {
            Err(ParseIdError::new("CLAP id (not blank, no NUL)", &s))
        }
    }
}

/// A VST 3 class id, as 16 bytes in Steinberg's printed order.
///
/// That is the order of the 32 hex digits that `moduleinfo.json`'s `CID` strings and the SDK's `FUID::toString` use:
/// the same text on every OS, whatever the in-memory layout of a binding's class id is. `Display` is those 32
/// digits in uppercase; `FromStr` accepts either case. Converting a binding's class id is done through its text.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[cfg_attr(feature = "serde", serde(try_from = "String", into = "String"))]
pub struct ClassUid([u8; 16]);

impl ClassUid {
    /// The 16 bytes in printed order.
    pub fn as_bytes(&self) -> &[u8; 16] {
        &self.0
    }
}

impl From<[u8; 16]> for ClassUid {
    fn from(bytes: [u8; 16]) -> Self {
        ClassUid(bytes)
    }
}

impl fmt::Display for ClassUid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write_hex(f, &self.0, true)
    }
}

impl FromStr for ClassUid {
    type Err = ParseIdError;

    fn from_str(s: &str) -> Result<Self, ParseIdError> {
        parse_hex(s)
            .map(ClassUid)
            .ok_or_else(|| ParseIdError::new("class id (32 hex digits)", s))
    }
}

impl From<ClassUid> for String {
    fn from(uid: ClassUid) -> String {
        uid.to_string()
    }
}

impl TryFrom<String> for ClassUid {
    type Error = ParseIdError;

    fn try_from(s: String) -> Result<Self, ParseIdError> {
        s.parse()
    }
}

/// The id of one attempt to describe a plugin file: 16 bytes a scanner generates.
///
/// `Display`, `FromStr` and serde use 32 lowercase hex digits (`FromStr` accepts either case).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[cfg_attr(feature = "serde", serde(try_from = "String", into = "String"))]
pub struct AttemptId([u8; 16]);

impl AttemptId {
    /// The 16 bytes.
    pub fn as_bytes(&self) -> &[u8; 16] {
        &self.0
    }
}

impl From<[u8; 16]> for AttemptId {
    fn from(bytes: [u8; 16]) -> Self {
        AttemptId(bytes)
    }
}

impl fmt::Display for AttemptId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write_hex(f, &self.0, false)
    }
}

impl FromStr for AttemptId {
    type Err = ParseIdError;

    fn from_str(s: &str) -> Result<Self, ParseIdError> {
        parse_hex(s)
            .map(AttemptId)
            .ok_or_else(|| ParseIdError::new("attempt id (32 hex digits)", s))
    }
}

impl From<AttemptId> for String {
    fn from(id: AttemptId) -> String {
        id.to_string()
    }
}

impl TryFrom<String> for AttemptId {
    type Error = ParseIdError;

    fn try_from(s: String) -> Result<Self, ParseIdError> {
        s.parse()
    }
}

fn write_hex(f: &mut fmt::Formatter<'_>, bytes: &[u8; 16], upper: bool) -> fmt::Result {
    for byte in bytes {
        if upper {
            write!(f, "{byte:02X}")?;
        } else {
            write!(f, "{byte:02x}")?;
        }
    }
    Ok(())
}

/// 32 hex digits of either case, or `None`.
fn parse_hex(s: &str) -> Option<[u8; 16]> {
    let digits = s.as_bytes();
    if digits.len() != 32 {
        return None;
    }
    let mut bytes = [0u8; 16];
    let (pairs, _) = digits.as_chunks::<2>();
    for (byte, [high, low]) in bytes.iter_mut().zip(pairs) {
        let high = char::from(*high).to_digit(16)?;
        let low = char::from(*low).to_digit(16)?;
        *byte = u8::try_from(high << 4 | low).ok()?;
    }
    Some(bytes)
}

/// The error of every `FromStr` and `TryFrom<String>` of an id.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParseIdError {
    expected: &'static str,
    input: String,
}

impl ParseIdError {
    fn new(expected: &'static str, input: &str) -> Self {
        // A long input is cut so an error stays a line.
        ParseIdError {
            expected,
            input: input.chars().take(80).collect(),
        }
    }
}

impl fmt::Display for ParseIdError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "not a {}: {:?}", self.expected, self.input)
    }
}

impl Error for ParseIdError {}
