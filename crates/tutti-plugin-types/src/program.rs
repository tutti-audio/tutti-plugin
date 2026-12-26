use tutti_param::ParamId;
use tutti_units::Normalized;

/// The programs one parameter of a plugin chooses among, such as the sounds of a synthesizer. You
/// get these from `programs`.
///
/// To choose a program, set the parameter [`param`](Self::param) to the program's
/// [`value`](Program::value).
///
/// # Examples
///
/// ```
/// use tutti_param::ParamId;
/// use tutti_plugin_types::ProgramList;
/// use tutti_units::Normalized;
///
/// /// What to set to choose the program called `name`.
/// fn choose(lists: &[ProgramList], name: &str) -> Option<(ParamId, Normalized)> {
///     lists.iter().find_map(|list| {
///         let program = list.programs.iter().find(|program| program.name == name)?;
///         Some((list.param, program.value))
///     })
/// }
/// assert_eq!(choose(&[], "Grand Piano"), None);
/// ```
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct ProgramList {
    /// The list's name.
    pub name: String,
    /// The parameter that chooses a program of this list.
    pub param: ParamId,
    /// The programs, in the plugin's order.
    pub programs: Vec<Program>,
}

/// One program of a [`ProgramList`].
///
/// # Examples
///
/// ```
/// use tutti_plugin_types::Program;
/// use tutti_units::Normalized;
///
/// let program = Program {
///     name: "Grand Piano".into(),
///     value: Normalized::MIN,
/// };
/// assert_eq!(program.value.get(), 0.0);
/// ```
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Program {
    /// The program's name.
    pub name: String,
    /// What to set the list's parameter to.
    pub value: Normalized,
}
