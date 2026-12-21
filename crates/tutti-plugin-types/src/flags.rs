use bitflags::bitflags;

bitflags! {
    /// What a plugin says a parameter is, beyond its range.
    ///
    /// The six flags are the ones CLAP (`IS_AUTOMATABLE`, `IS_READONLY`, `IS_HIDDEN`, `IS_BYPASS`, `IS_ENUM`,
    /// `IS_PERIODIC`) and VST 3 (`kCanAutomate`, `kIsReadOnly`, `kIsHidden`, `kIsBypass`, `kIsList`, `kIsWrapAround`)
    /// share. Whether a parameter is stepped is its range's [`steps`](tutti_param::ParamRange::steps), not a flag.
    ///
    /// With the `serde` feature the serde form is bitflags' own: flag names joined by ` | ` in a human-readable format, the bits as a `u8` in a binary one.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
    #[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
    pub struct ParamFlags: u8 {
        /// The app may automate the parameter.
        const AUTOMATABLE = 1 << 0;
        /// The plugin alone writes the parameter; the app reads it.
        const READ_ONLY = 1 << 1;
        /// The plugin does not mean the parameter to be shown.
        const HIDDEN = 1 << 2;
        /// The parameter bypasses the plugin.
        const BYPASS = 1 << 3;
        /// The values are the entries of a list (the parameter is stepped and each step has a name).
        const ENUM = 1 << 4;
        /// The value wraps around from its end to its start (a phase, an angle).
        const PERIODIC = 1 << 5;
    }
}
