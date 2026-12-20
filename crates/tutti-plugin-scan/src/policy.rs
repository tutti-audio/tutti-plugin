/// The revision of the scanner this crate is, written into [`FileRecord::scanner`](tutti_plugin_db::FileRecord::scanner)
/// by every row [`ProbeResult::outcome`](crate::ProbeResult::outcome) builds.
///
/// A failed or suspected row of another revision is probed again ([`Why::NewScanner`](crate::Why::NewScanner)): a
/// scanner that now reads more, or blames more carefully, should not be held to what an older one concluded.
pub const SCANNER: u32 = 1;

/// How many attempts blame needs, and how often a failure is tried again. Every number is a value of the caller's
/// choosing; the database holds none of them.
///
/// Struct update fills the rest: `Policy { confirmations: 3, ..Policy::default() }`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Policy {
    /// How many attempts that ran alone must end in the same kind of suspect failure (a crash, or a timeout) in a
    /// row before the file is `Failed`. Default 2: a confirmed crasher costs three launches, one shared and two alone.
    pub confirmations: u32,
    /// How many attempts a suspect file gets before it is left unscanned. Default 4.
    pub max_suspect_attempts: u32,
    /// How often each kind of deterministic failure is tried again.
    pub retries: Retries,
}

impl Default for Policy {
    fn default() -> Self {
        Policy {
            confirmations: 2,
            max_suspect_attempts: 4,
            retries: Retries::default(),
        }
    }
}

/// How many attempts a deterministic failure gets in all before the file is left unscanned: a `Failed` row is probed
/// again while its `attempts` are below the number of its kind. A crash or a timeout is confirmed already and gets
/// none; so does a refusal by the system, which only a changed file mends.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Retries {
    /// `Refused`: the module's initialisation said no. Default 2.
    pub refused: u32,
    /// `Malformed`: the plugin breaks its spec. Default 1.
    pub malformed: u32,
    /// `Incompatible`: the host cannot use it. Default 1.
    pub incompatible: u32,
    /// `Io`: a file or a library it needs was missing, say. Default 3: a missing dependency may be installed, and a
    /// wrong-architecture module is not foreign code in a child on every start for ever.
    pub io: u32,
}

impl Default for Retries {
    fn default() -> Self {
        Retries {
            refused: 2,
            malformed: 1,
            incompatible: 1,
            io: 3,
        }
    }
}
