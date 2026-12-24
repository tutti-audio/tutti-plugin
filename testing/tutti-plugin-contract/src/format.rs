use std::fmt;

/// A plugin format the contract runs against.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    /// CLAP.
    Clap,
    /// VST 3.
    Vst3,
    /// Audio Units, in this process, on macOS alone.
    Au,
}

impl Format {
    /// Every format this platform has.
    pub const ALL: &'static [Format] = if cfg!(target_os = "macos") {
        &[Format::Clap, Format::Vst3, Format::Au]
    } else {
        &[Format::Clap, Format::Vst3]
    };

    /// The formats of the ARA cases, which have a shell of their own: an Audio Unit has none yet.
    pub const WITH_ARA: &'static [Format] = &[Format::Clap, Format::Vst3];

    /// The db's name for the format.
    pub fn db(self) -> tutti_plugin_db::Format {
        match self {
            Format::Clap => tutti_plugin_db::Format::Clap,
            Format::Vst3 => tutti_plugin_db::Format::Vst3,
            Format::Au => tutti_plugin_db::Format::Au,
        }
    }
}

impl fmt::Display for Format {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.db().fmt(f)
    }
}
