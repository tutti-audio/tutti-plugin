use std::fmt;

/// A plugin format the contract runs against.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    /// CLAP.
    Clap,
    /// VST 3.
    Vst3,
}

impl Format {
    /// Every format.
    pub const ALL: &'static [Format] = &[Format::Clap, Format::Vst3];

    /// The db's name for the format.
    pub fn db(self) -> tutti_plugin_db::Format {
        match self {
            Format::Clap => tutti_plugin_db::Format::Clap,
            Format::Vst3 => tutti_plugin_db::Format::Vst3,
        }
    }
}

impl fmt::Display for Format {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.db().fmt(f)
    }
}
