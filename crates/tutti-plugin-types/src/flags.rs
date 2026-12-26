use bitflags::bitflags;

bitflags! {
    /// What kind of parameter this is.
    ///
    /// Whether a parameter has steps is not a flag: see
    /// [`ParamRange::steps`](tutti_param::ParamRange::steps).
    ///
    /// An Audio Unit's parameters never have [`HIDDEN`](Self::HIDDEN), [`PERIODIC`](Self::PERIODIC)
    /// or [`BYPASS`](Self::BYPASS).
    ///
    /// With the `serde` feature, the flags are saved as their names joined by ` | ` in a text
    /// format, and as a `u8` in a binary one.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
    #[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
    pub struct ParamFlags: u8 {
        /// Your app can automate the parameter.
        const AUTOMATABLE = 1 << 0;
        /// Only the plugin can change the parameter, for example a level meter.
        const READ_ONLY = 1 << 1;
        /// The plugin does not want your app to show the parameter.
        const HIDDEN = 1 << 2;
        /// The parameter switches the plugin's effect off.
        const BYPASS = 1 << 3;
        /// The parameter is a choice from a list, and each step has a name.
        const ENUM = 1 << 4;
        /// The end of the range is next to its start, as for an angle.
        const PERIODIC = 1 << 5;
        /// The parameter can be [modulated](crate::ParamModulation). VST 3 and Audio Unit
        /// parameters never have this flag.
        const MODULATABLE = 1 << 6;
    }
}
