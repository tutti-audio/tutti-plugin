use std::fmt;

/// A plugin format the contract runs against: one per feature that is on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    /// CLAP.
    #[cfg(feature = "clap")]
    Clap,
    /// VST 3.
    #[cfg(feature = "vst3")]
    Vst3,
}

impl Format {
    /// Every format that is on.
    pub const ALL: &'static [Format] = &[
        #[cfg(feature = "clap")]
        Format::Clap,
        #[cfg(feature = "vst3")]
        Format::Vst3,
    ];

    /// The db's name for the format.
    pub fn db(self) -> tutti_plugin_db::Format {
        match self {
            #[cfg(feature = "clap")]
            Format::Clap => tutti_plugin_db::Format::Clap,
            #[cfg(feature = "vst3")]
            Format::Vst3 => tutti_plugin_db::Format::Vst3,
        }
    }
}

impl fmt::Display for Format {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.db().fmt(f)
    }
}
