use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;

/// What the library does, as its sidecar names it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Mode {
    /// Enters and lists its plugin.
    Ok,
    /// Writes through an invalid address at the entry.
    Segfault,
    /// Calls `abort` at the entry.
    Abort,
    /// Exits the process with this code at the entry.
    Exit(i32),
    /// Blocks for ever at the entry.
    Hang,
    /// The entry answers false.
    Refuse,
    /// Sleeps this many milliseconds at the entry, then enters.
    Slow(u64),
    /// Blocks at the entry until the file exists, then enters.
    WaitForFile(PathBuf),
    /// Kills the process with SIGKILL at the entry (Unix).
    SigkillSelf,
    /// Closes the descriptor 0 at the entry, then enters (Unix).
    CloseFd0,
    /// Forks at the entry: the copy lives until the file exists. The entry returns (Unix).
    ForkAndLinger(PathBuf),
    /// Writes to standard output and standard error at the entry, then enters.
    Print,
    /// [`Print`](Mode::Print), then blocks for ever at the entry: the line says the entry was reached.
    PrintAndHang,
    /// Reads standard input to its end at the entry, then enters.
    ReadStdin,
    /// [`ForkAndLinger`](Mode::ForkAndLinger), with the copy in a session of its own, so that ending the process's
    /// group does not end it (Unix).
    ForkAndEscape(PathBuf),
    /// Lists its plugin twice.
    DuplicateId,
    /// Lists no plugin.
    Empty,
    /// Blocks for ever at the exit.
    HangInDeinit,
    /// Writes through an invalid address at the exit.
    CrashInDeinit,
    /// Lists a class that says what the plugin replaces, and blocks for ever when it is made (VST 3).
    HangInCompat,
    /// Lists a class that says what the plugin replaces, and writes through an invalid address when it is made (VST 3).
    CrashInCompat,
    /// Enters, and makes an instance that writes through an invalid address in `process` (CLAP).
    SegfaultInProcess,
    /// Enters, and makes an instance whose `process` blocks until the file exists, then writes one note on and ones to
    /// its output (CLAP). A file that is never made is a hang. The block makes the file with the extension
    /// `entered` as it begins to wait.
    WaitInProcess(PathBuf),
    /// Enters, and makes an instance that writes ones to its output while its thread is in an audio workgroup, and zeros
    /// while it is in none (CLAP, macOS).
    WorkgroupInProcess,
    /// Writes how many of the process's descriptors are sockets to a file of the folder that is
    /// named by the process's id, and enters. Windows has no such count, and writes 0.
    CountSockets(PathBuf),
}

impl Mode {
    /// The mode a sidecar's text names, `None` for text that names none.
    #[must_use]
    pub fn parse(text: &str) -> Option<Mode> {
        let text = text.trim();
        let argument = |name: &str| {
            text.strip_prefix(name)?
                .strip_prefix('(')?
                .strip_suffix(')')
        };
        Some(match text {
            "ok" => Mode::Ok,
            "segfault" => Mode::Segfault,
            "abort" => Mode::Abort,
            "hang" => Mode::Hang,
            "refuse" => Mode::Refuse,
            "sigkill-self" => Mode::SigkillSelf,
            "close-fd-0" => Mode::CloseFd0,
            "print" => Mode::Print,
            "print-and-hang" => Mode::PrintAndHang,
            "read-stdin" => Mode::ReadStdin,
            "duplicate-id" => Mode::DuplicateId,
            "empty" => Mode::Empty,
            "hang-in-deinit" => Mode::HangInDeinit,
            "crash-in-deinit" => Mode::CrashInDeinit,
            "hang-in-compat" => Mode::HangInCompat,
            "crash-in-compat" => Mode::CrashInCompat,
            "segfault-in-process" => Mode::SegfaultInProcess,
            "workgroup-in-process" => Mode::WorkgroupInProcess,
            _ if text.starts_with("count-sockets(") => {
                Mode::CountSockets(argument("count-sockets")?.into())
            }
            _ if text.starts_with("wait-in-process(") => {
                Mode::WaitInProcess(argument("wait-in-process")?.into())
            }
            _ if text.starts_with("exit(") => Mode::Exit(argument("exit")?.parse().ok()?),
            _ if text.starts_with("slow(") => Mode::Slow(argument("slow")?.parse().ok()?),
            _ if text.starts_with("wait-for-file(") => {
                Mode::WaitForFile(argument("wait-for-file")?.into())
            }
            _ if text.starts_with("fork-and-linger(") => {
                Mode::ForkAndLinger(argument("fork-and-linger")?.into())
            }
            _ if text.starts_with("fork-and-escape(") => {
                Mode::ForkAndEscape(argument("fork-and-escape")?.into())
            }
            _ => return None,
        })
    }

    /// The mode of the library at `module`: its sidecar's, `Refuse` when there is none or it reads as none: a test that
    /// forgot to script the plugin must not pass as a healthy one.
    fn of(module: &Path) -> Mode {
        let mut sidecar = module.as_os_str().to_owned();
        sidecar.push(".fault");
        match std::fs::read_to_string(sidecar) {
            Ok(text) => Mode::parse(&text).unwrap_or(Mode::Refuse),
            Err(_) => Mode::Refuse,
        }
    }

    /// The mode of this library, read once.
    pub(crate) fn current() -> &'static Mode {
        static MODE: OnceLock<Mode> = OnceLock::new();
        MODE.get_or_init(|| crate::os::module_path().map_or(Mode::Ok, |path| Mode::of(&path)))
    }

    /// Does what the mode does when the module is entered; false when the entry refuses.
    pub(crate) fn enter(&self) -> bool {
        match self {
            Mode::Segfault => crate::os::segfault(),
            Mode::Abort => std::process::abort(),
            Mode::Exit(code) => std::process::exit(*code),
            Mode::Hang => crate::os::hang(),
            Mode::Refuse => return false,
            Mode::Print => crate::os::print(),
            Mode::PrintAndHang => {
                crate::os::print();
                crate::os::hang()
            }
            Mode::ReadStdin => crate::os::read_stdin(),
            Mode::Slow(millis) => std::thread::sleep(Duration::from_millis(*millis)),
            Mode::WaitForFile(path) => crate::os::wait_for(path),
            Mode::SigkillSelf => crate::os::sigkill_self(),
            Mode::CloseFd0 => crate::os::close_fd_0(),
            Mode::ForkAndLinger(path) => crate::os::fork_and_linger(path, false),
            Mode::ForkAndEscape(path) => crate::os::fork_and_linger(path, true),
            Mode::CountSockets(folder) => crate::os::count_sockets(folder),
            Mode::Ok
            | Mode::DuplicateId
            | Mode::Empty
            | Mode::HangInDeinit
            | Mode::CrashInDeinit
            | Mode::HangInCompat
            | Mode::CrashInCompat
            | Mode::SegfaultInProcess
            | Mode::WorkgroupInProcess
            | Mode::WaitInProcess(_) => {}
        }
        true
    }

    /// Does what the mode does when the module is exited.
    pub(crate) fn exit(&self) {
        match self {
            Mode::HangInDeinit => crate::os::hang(),
            Mode::CrashInDeinit => crate::os::segfault(),
            _ => {}
        }
    }

    /// Whether the VST 3 factory has a class that says what the plugin replaces.
    pub(crate) fn lists_compat(&self) -> bool {
        matches!(self, Mode::HangInCompat | Mode::CrashInCompat)
    }

    /// Does what the mode does when that class is made.
    pub(crate) fn make_compat(&self) {
        match self {
            Mode::HangInCompat => crate::os::hang(),
            Mode::CrashInCompat => crate::os::segfault(),
            _ => {}
        }
    }

    /// How many plugins the factory lists.
    pub(crate) fn listed(&self) -> usize {
        match self {
            Mode::Empty => 0,
            Mode::DuplicateId => 2,
            _ => 1,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_mode_reads_from_its_text() {
        for (text, mode) in [
            ("ok", Mode::Ok),
            ("segfault\n", Mode::Segfault),
            ("abort", Mode::Abort),
            ("exit(7)", Mode::Exit(7)),
            ("exit(0)", Mode::Exit(0)),
            ("hang", Mode::Hang),
            ("refuse", Mode::Refuse),
            ("slow(250)", Mode::Slow(250)),
            ("wait-for-file(/a b/c)", Mode::WaitForFile("/a b/c".into())),
            ("sigkill-self", Mode::SigkillSelf),
            ("close-fd-0", Mode::CloseFd0),
            ("fork-and-linger(x)", Mode::ForkAndLinger("x".into())),
            ("print", Mode::Print),
            ("print-and-hang", Mode::PrintAndHang),
            ("read-stdin", Mode::ReadStdin),
            ("fork-and-escape(x)", Mode::ForkAndEscape("x".into())),
            ("duplicate-id", Mode::DuplicateId),
            ("empty", Mode::Empty),
            ("hang-in-deinit", Mode::HangInDeinit),
            ("crash-in-deinit", Mode::CrashInDeinit),
            ("hang-in-compat", Mode::HangInCompat),
            ("crash-in-compat", Mode::CrashInCompat),
            ("segfault-in-process", Mode::SegfaultInProcess),
            ("workgroup-in-process", Mode::WorkgroupInProcess),
            ("wait-in-process(x)", Mode::WaitInProcess("x".into())),
        ] {
            assert_eq!(Mode::parse(text), Some(mode), "{text:?}");
        }
    }

    #[test]
    fn text_that_names_no_mode_is_none() {
        for text in [
            "",
            "OK",
            "exit",
            "exit(x)",
            "slow(-1)",
            "wait-for-file",
            "hang)",
        ] {
            assert_eq!(Mode::parse(text), None, "{text:?}");
        }
    }

    #[test]
    fn only_listing_modes_change_the_plugin_count() {
        assert_eq!(Mode::Empty.listed(), 0);
        assert_eq!(Mode::DuplicateId.listed(), 2);
        assert_eq!(Mode::Segfault.listed(), 1);
    }
}
