use std::error::Error;
use std::fmt;
use std::path::Path;
use std::str::FromStr;

#[cfg(feature = "serde")]
use serde::{Deserialize, Serialize};

/// A plugin format. As text it is `clap`, `vst3` or `au`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "lowercase"))]
#[non_exhaustive]
pub enum Format {
    /// CLAP.
    Clap,
    /// VST 3.
    Vst3,
    /// Audio Unit, version 2 or 3.
    Au,
}

impl fmt::Display for Format {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Format::Clap => "clap",
            Format::Vst3 => "vst3",
            Format::Au => "au",
        })
    }
}

impl FromStr for Format {
    type Err = ParseIdError;

    fn from_str(s: &str) -> Result<Self, ParseIdError> {
        match s {
            "clap" => Ok(Format::Clap),
            "vst3" => Ok(Format::Vst3),
            "au" => Ok(Format::Au),
            _ => Err(ParseIdError::new("format (`clap`, `vst3` or `au`)", s)),
        }
    }
}

/// Names a plugin. It stays the same when the plugin's file is moved or updated, so it is what to
/// store in a project.
///
/// As text it is `clap:`, `vst3:` or `au:` and the id the plugin has in its format.
///
/// # Examples
///
/// ```
/// use tutti_plugin_db::{Format, PluginId};
///
/// let id: PluginId = "clap:com.example.synth".parse()?;
/// assert_eq!(id.format(), Format::Clap);
/// assert_eq!(id.to_string(), "clap:com.example.synth");
/// # Ok::<(), tutti_plugin_db::ParseIdError>(())
/// ```
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[cfg_attr(feature = "serde", serde(try_from = "String", into = "String"))]
pub enum PluginId {
    /// A CLAP plugin.
    Clap(ClapId),
    /// A VST 3 plugin.
    Vst3(ClassUid),
    /// An Audio Unit.
    Au(AuId),
}

impl Format {
    /// Returns the format that a file name stands for: `.clap` or `.vst3`. It does not open the
    /// file.
    ///
    /// No name stands for [`Au`](Self::Au): the system finds an Audio Unit by its id.
    ///
    /// On Windows upper and lower case are the same. On other systems the extension has to be in
    /// lower case.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use tutti_plugin_db::Format;
    ///
    /// assert_eq!(Format::from_path(Path::new("Synth.clap")), Some(Format::Clap));
    /// assert_eq!(Format::from_path(Path::new("Synth.vst3")), Some(Format::Vst3));
    /// assert_eq!(Format::from_path(Path::new("Synth.dll")), None);
    /// ```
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
    /// Returns the format of the plugin.
    pub fn format(&self) -> Format {
        match self {
            PluginId::Clap(_) => Format::Clap,
            PluginId::Vst3(_) => Format::Vst3,
            PluginId::Au(_) => Format::Au,
        }
    }
}

impl fmt::Display for PluginId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PluginId::Clap(id) => write!(f, "clap:{id}"),
            PluginId::Vst3(uid) => write!(f, "vst3:{uid}"),
            PluginId::Au(id) => write!(f, "au:{id}"),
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
        } else if let Some(id) = s.strip_prefix("au:") {
            id.parse().map(PluginId::Au)
        } else {
            Err(ParseIdError::new(
                "plugin id (`clap:<id>`, `vst3:<32 hex digits>` or `au:<type>/<subtype>/<manufacturer>`)",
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

impl From<AuId> for PluginId {
    fn from(id: AuId) -> Self {
        PluginId::Au(id)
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

/// The id of a CLAP plugin, such as `com.example.synth`.
///
/// Two ids are equal only if they are exactly the same text, including spaces and upper case.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[cfg_attr(feature = "serde", serde(try_from = "String", into = "String"))]
pub struct ClapId(String);

impl ClapId {
    /// Creates an id, or returns `None` if the text is blank or contains a NUL character.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_plugin_db::ClapId;
    ///
    /// let id = ClapId::new("com.example.synth").unwrap();
    /// assert_eq!(id.as_str(), "com.example.synth");
    /// assert_eq!(ClapId::new(" "), None);
    /// ```
    pub fn new(id: impl Into<String>) -> Option<Self> {
        let id = id.into();
        usable(&id).then_some(ClapId(id))
    }

    /// Returns the id as text.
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
        ClapId::new(s).ok_or_else(|| ParseIdError::new("CLAP id (not blank, no NUL)", s))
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

/// The id of a VST 3 plugin: 16 bytes, written as 32 hexadecimal digits.
///
/// The digits are in the order that Steinberg's own tools print them, on every operating system.
/// They are printed in upper case, and read in either.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[cfg_attr(feature = "serde", serde(try_from = "String", into = "String"))]
pub struct ClassUid([u8; 16]);

impl ClassUid {
    /// Returns the bytes, in the order in which they are printed.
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

/// The id of an Audio Unit: the three four-character codes it is registered under.
///
/// As text it is the codes with a slash between them. A code with a byte that is not printable
/// ASCII is written as `0x` and eight hexadecimal digits.
///
/// # Examples
///
/// ```
/// use tutti_plugin_db::AuId;
///
/// let id: AuId = "aufx/dely/appl".parse()?;
/// assert_eq!(id.manufacturer, *b"appl");
/// assert_eq!(id.to_string(), "aufx/dely/appl");
/// # Ok::<(), tutti_plugin_db::ParseIdError>(())
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[cfg_attr(feature = "serde", serde(try_from = "String", into = "String"))]
pub struct AuId {
    /// What the unit is, such as `aufx` for an effect.
    pub kind: [u8; 4],
    /// The manufacturer's code for the unit.
    pub subtype: [u8; 4],
    /// The manufacturer's own code.
    pub manufacturer: [u8; 4],
}

impl fmt::Display for AuId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (index, code) in [self.kind, self.subtype, self.manufacturer]
            .iter()
            .enumerate()
        {
            if index > 0 {
                f.write_str("/")?;
            }
            match str::from_utf8(code) {
                Ok(text) if code.iter().all(|c| matches!(c, b' '..=b'~')) => f.write_str(text)?,
                _ => write!(f, "0x{:08X}", u32::from_be_bytes(*code))?,
            }
        }
        Ok(())
    }
}

impl FromStr for AuId {
    type Err = ParseIdError;

    fn from_str(s: &str) -> Result<Self, ParseIdError> {
        let parse = || {
            let (kind, rest) = split_code(s.as_bytes())?;
            let (subtype, rest) = split_code(rest.strip_prefix(b"/")?)?;
            let (manufacturer, rest) = split_code(rest.strip_prefix(b"/")?)?;
            rest.is_empty().then_some(AuId {
                kind,
                subtype,
                manufacturer,
            })
        };
        parse().ok_or_else(|| ParseIdError::new("Audio Unit id (`type/subtype/manufacturer`)", s))
    }
}

/// The code at the start of `text`, and what follows it. A code may hold a slash, so it is cut by
/// its length.
fn split_code(text: &[u8]) -> Option<([u8; 4], &[u8])> {
    if let Some((digits, rest)) = text
        .strip_prefix(b"0x")
        .and_then(|digits| digits.split_at_checked(8))
        && digits.iter().all(u8::is_ascii_hexdigit)
    {
        let number = u32::from_str_radix(str::from_utf8(digits).ok()?, 16).ok()?;
        return Some((number.to_be_bytes(), rest));
    }
    let (code, rest) = text.split_first_chunk::<4>()?;
    code.iter()
        .all(|c| matches!(c, b' '..=b'~'))
        .then_some((*code, rest))
}

impl From<AuId> for String {
    fn from(id: AuId) -> String {
        id.to_string()
    }
}

impl TryFrom<String> for AuId {
    type Error = ParseIdError;

    fn try_from(s: String) -> Result<Self, ParseIdError> {
        s.parse()
    }
}

/// Names one attempt to open a plugin file. As text it is 32 hexadecimal digits.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[cfg_attr(feature = "serde", serde(try_from = "String", into = "String"))]
pub struct AttemptId([u8; 16]);

impl AttemptId {
    /// Returns the bytes.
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

/// The text is not a valid id or format.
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
