//! A server that does not start, or does not speak what the client does, is refused by name.

use std::time::{Duration, Instant};

#[cfg(target_os = "linux")]
use tutti_plugin_client::load;
use tutti_plugin_client::{ErrorKind, Server, Timeouts, TryWaitError};
use tutti_plugin_db::Format;
use tutti_plugin_wire::PROTOCOL;

use crate::fault::example;
use crate::support::*;

/// The fake server under `name`, which is what it goes by. On Unix a link: a copy is open for
/// writing in the children that other trials start at that moment, until they run their own
/// programs, and no one can run it until then.
fn fake(plugin_files: &PluginFiles, name: &str) -> std::path::PathBuf {
    let path = plugin_files.path(&format!("{name}{}", std::env::consts::EXE_SUFFIX));
    let program = example("plugin-server-fake");
    #[cfg(unix)]
    std::os::unix::fs::symlink(program, &path).expect("a link");
    #[cfg(not(unix))]
    std::fs::copy(program, &path).expect("a copy");
    path
}

/// The fake server run under `name`, which says what it does.
fn spawn(plugin_files: &PluginFiles, name: &str, limit: Duration) -> (ErrorKind, String) {
    let path = fake(plugin_files, name);
    let error = Server::spawn(path, Timeouts::new().with_spawn(limit))
        .wait()
        .expect_err("not a server");
    (error.kind(), error.reason().to_owned())
}

#[test]
fn a_server_of_another_version_or_protocol_is_refused() {
    let plugin_files = PluginFiles::new();
    let version = env!("CARGO_PKG_VERSION");
    let (kind, reason) = spawn(&plugin_files, "fake-other-version", LIMIT);
    assert_eq!(kind, ErrorKind::Incompatible, "{reason}");
    assert!(reason.contains(&format!("{version}-other")), "{reason}");
    let (kind, reason) = spawn(&plugin_files, "fake-other-protocol", LIMIT);
    assert_eq!(kind, ErrorKind::Incompatible, "{reason}");
    let theirs = format!("speaks protocol {} ", PROTOCOL + 1);
    let ours = format!("this client protocol {PROTOCOL} ");
    assert!(reason.contains(&theirs), "{reason}");
    assert!(reason.contains(&ours), "{reason}");
}

#[test]
fn a_server_that_says_nothing_or_ends_is_refused() {
    let plugin_files = PluginFiles::new();
    let (kind, reason) = spawn(&plugin_files, "fake-silent", Duration::from_millis(200));
    assert_eq!(kind, ErrorKind::TimedOut, "{reason}");
    let (kind, reason) = spawn(&plugin_files, "fake-exits", LIMIT);
    assert_eq!(kind, ErrorKind::Gone, "{reason}");
    assert!(reason.contains('7'), "the exit status: {reason}");
    let missing = Server::spawn(
        plugin_files.path("nothing"),
        Timeouts::new().with_spawn(LIMIT),
    )
    .wait()
    .expect_err("no file");
    assert_eq!(missing.kind(), ErrorKind::NotFound, "{missing}");
}

/// A program that never speaks is not waited for for ever: unless the app says otherwise, a start
/// has 30 seconds.
#[test]
fn a_start_has_a_limit_unless_the_app_says_otherwise() {
    let limited = Timeouts::new().with_spawn(Duration::from_secs(30));
    assert_eq!(Timeouts::new(), limited);
    assert_eq!(Timeouts::default(), limited);
    assert_ne!(Timeouts::new().without_spawn(), limited);
}

/// Whether a running process holds the lock at `path`.
fn is_locked(path: &std::path::Path) -> bool {
    std::fs::File::open(path).is_ok_and(|lock| lock.try_lock().is_err())
}

fn until(what: &str, mut ready: impl FnMut() -> bool) {
    let start = Instant::now();
    while !ready() {
        assert!(start.elapsed() < LIMIT, "waited for {what} for ever");
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn a_server_is_started_without_waiting_and_ends_with_a_reply_dropped_unread() {
    let plugin_files = PluginFiles::new();
    let path = fake(&plugin_files, "fake-silent");
    let lock = path.with_extension("lock");
    // Without the limit on a start, so that only the drop can end the server.
    let mut reply = Server::spawn(&path, Timeouts::new().without_spawn());
    assert!(matches!(reply.try_wait(), Err(TryWaitError::Pending)));
    until("the server", || is_locked(&lock));
    drop(reply);
    until("the server's end", || !is_locked(&lock));
}

/// A write lease on a program: whoever would run it waits in the system until this is dropped, as
/// for a program that the system is slow to start.
#[cfg(target_os = "linux")]
struct Lease(std::fs::File);

#[cfg(target_os = "linux")]
impl Lease {
    fn on(program: &std::path::Path) -> Lease {
        // SAFETY: to ignore a signal installs no handler. The system says with `SIGIO` that the
        // program is waited for, which would end this process.
        unsafe { libc::signal(libc::SIGIO, libc::SIG_IGN) };
        let lease = Lease(std::fs::File::open(program).expect("the program"));
        // Refused while another thread's child has the copy's file open, for the moment until it
        // runs its own program.
        until("the lease", || {
            lease.fcntl(libc::F_SETLEASE, libc::F_WRLCK) == 0
        });
        lease
    }

    fn fcntl(&self, command: libc::c_int, argument: libc::c_int) -> libc::c_int {
        use std::os::fd::AsRawFd;
        // SAFETY: an open descriptor, and a command whose argument is an integer.
        unsafe { libc::fcntl(self.0.as_raw_fd(), command, argument) }
    }

    /// Whether someone waits to run the program.
    fn is_waited_for(&self) -> bool {
        self.fcntl(libc::F_GETLEASE, 0) != libc::F_WRLCK
    }
}

#[cfg(target_os = "linux")]
impl Drop for Lease {
    fn drop(&mut self) {
        // By name, not by closing: a child that waits to run the program has the descriptor too,
        // until it does.
        self.fcntl(libc::F_SETLEASE, libc::F_UNLCK);
    }
}

/// The processes that run `program`.
#[cfg(target_os = "linux")]
fn processes_of(program: &std::path::Path) -> Vec<std::path::PathBuf> {
    use std::os::unix::ffi::OsStrExt;
    let runs_it = |folder: &std::path::PathBuf| {
        std::fs::read(folder.join("cmdline")).is_ok_and(|line| {
            line.split(|&b| b == 0).next() == Some(program.as_os_str().as_bytes())
        })
    };
    let processes = std::fs::read_dir("/proc").expect("the processes");
    processes
        .filter_map(|entry| Some(entry.ok()?.path()))
        .filter(runs_it)
        .collect()
}

/// Whether a thread of this process is still making a server's process.
#[cfg(target_os = "linux")]
fn is_starting() -> bool {
    let threads = std::fs::read_dir("/proc/self/task").expect("the threads");
    threads.filter_map(Result::ok).any(|thread| {
        std::fs::read_to_string(thread.path().join("comm"))
            .is_ok_and(|name| name.trim() == "tp-server-start")
    })
}

/// A copy of `program` that only this case runs.
#[cfg(target_os = "linux")]
fn copy(plugin_files: &PluginFiles, program: &std::path::Path, name: &str) -> std::path::PathBuf {
    let path = plugin_files.path(name);
    std::fs::copy(program, &path).unwrap();
    path
}

/// A program that takes long to become a process holds up no call that starts it.
#[cfg(target_os = "linux")]
#[test]
fn a_program_that_is_slow_to_start_holds_up_no_caller() {
    let plugin_files = PluginFiles::new();
    let path = copy(&plugin_files, &example("plugin-server-fake"), "fake-deaf");
    let lease = Lease::on(&path);
    let limits = Timeouts::new().with_spawn(LIMIT);
    let since = Instant::now();
    let mut spawning = Server::spawn(&path, limits);
    let mut loading = load(&path, "no.clap", &host(), limits);
    // The system breaks a lease itself after 45 seconds, by which a call that waited returns.
    assert!(
        since.elapsed() < Duration::from_secs(20),
        "a call waited for the process"
    );
    until("the start", || lease.is_waited_for());
    assert!(matches!(spawning.try_wait(), Err(TryWaitError::Pending)));
    assert!(matches!(loading.try_wait(), Err(TryWaitError::Pending)));
    drop(lease);
    answer(spawning).expect("it starts then");
}

/// A reply dropped while the process is being made ends that process once it is there.
#[cfg(target_os = "linux")]
#[test]
fn a_server_ends_if_its_reply_is_dropped_while_it_is_made() {
    let plugin_files = PluginFiles::new();
    let path = copy(&plugin_files, &example("plugin-server-fake"), "fake-silent");
    let lease = Lease::on(&path);
    // Without the limit on a start, so that only the drop can end a server.
    let limits = Timeouts::new().without_spawn();
    let spawning = Server::spawn(&path, limits);
    let loading = load(&path, "no.clap", &host(), limits);
    until("the start", || lease.is_waited_for());
    drop((spawning, loading));
    drop(lease);
    until("the processes' end", || {
        !is_starting() && processes_of(&path).is_empty()
    });
}

/// A `load` dropped while its plugin loads ends the server it started.
#[cfg(target_os = "linux")]
#[test]
fn a_load_dropped_while_the_plugin_loads_ends_its_server() {
    let plugin_files = PluginFiles::new();
    // A link, not a copy: a copy is open for writing in the children that other trials start at
    // that moment, until they run their own programs, and no one can run it until then.
    let path = plugin_files.path("server");
    std::os::unix::fs::symlink(SERVER, &path).expect("a link");
    let fault = plugin_files.fault(Format::Clap, "hangs", "hang");
    let mut loading = load(
        &path,
        fault.source(),
        &host(),
        Timeouts::new().with_spawn(LIMIT),
    );
    let library = fault.path.to_str().expect("a path of text");
    until("the load", || {
        assert!(matches!(loading.try_wait(), Err(TryWaitError::Pending)));
        processes_of(&path).iter().any(|process| {
            std::fs::read_to_string(process.join("maps")).is_ok_and(|maps| maps.contains(library))
        })
    });
    drop(loading);
    until("the server's end", || processes_of(&path).is_empty());
}

/// Servers started at once from `program`, each with the fault plugin that counts its sockets loaded.
fn started_at_once(count: usize, file: &File) -> Vec<Server> {
    let limits = Timeouts::new().with_spawn(LIMIT);
    let starting: Vec<_> = (0..count).map(|_| Server::spawn(SERVER, limits)).collect();
    let servers: Vec<_> = starting.into_iter().map(get).collect();
    for server in &servers {
        answer(server.load(file.source(), &host())).expect_err("it makes no instance");
    }
    servers
}

/// What each server wrote into `folder`: its process's id, and its sockets.
fn counted(folder: &std::path::Path) -> Vec<(u32, usize)> {
    let files = std::fs::read_dir(folder).expect("the counts");
    files
        .map(|file| {
            let path = file.expect("a count").path();
            let id = path
                .file_name()
                .and_then(|name| name.to_str()?.parse().ok());
            let sockets = std::fs::read_to_string(&path).expect("a count");
            (id.expect("an id"), sockets.parse().expect("a number"))
        })
        .collect()
}

/// Starts made at once give no server anything of another: each holds as many sockets as one that
/// is started alone, and each ends with its own client while the others run.
#[test]
fn servers_started_at_once_hold_nothing_of_each_other() {
    let plugin_files = PluginFiles::new();
    let counting = |name: &str| {
        let folder = plugin_files.path(&format!("{name}-counts"));
        std::fs::create_dir(&folder).expect("a folder");
        let mode = format!("count-sockets({})", folder.display());
        (plugin_files.fault(Format::Clap, name, &mode), folder)
    };
    let (file, folder) = counting("alone");
    drop(started_at_once(1, &file));
    let alone = counted(&folder)[0].1;

    let (file, folder) = counting("together");
    let mut servers = started_at_once(16, &file);
    let counts = counted(&folder);
    assert_eq!(counts.len(), servers.len(), "{counts:?}");
    assert!(
        counts.iter().all(|&(_, sockets)| sockets == alone),
        "one started alone holds {alone} sockets, and these: {counts:?}"
    );

    while let Some(server) = servers.pop() {
        drop(server);
        // Which process was the dropped server's is not to be asked, so they are counted.
        #[cfg(unix)]
        until("the server's end", || {
            let runs = counts.iter().filter(|&&(id, _)| is_running(id)).count();
            runs == servers.len()
        });
        for other in &servers {
            answer(other.load(file.source(), &host())).expect_err("it answers");
        }
    }
}

#[cfg(unix)]
fn is_running(id: u32) -> bool {
    let id = libc::pid_t::try_from(id).expect("a process's id");
    // SAFETY: signal 0 sends nothing: the call says whether the process is there.
    unsafe { libc::kill(id, 0) == 0 }
}

/// A socket that the app leaves to be inherited, as macOS makes each one before it is marked, does
/// not reach a server. Linux marks a socket as it is made, and the client does nothing there.
#[cfg(target_os = "macos")]
#[test]
fn a_server_gets_no_socket_that_the_app_leaves_open() {
    use std::os::fd::AsRawFd;

    let plugin_files = PluginFiles::new();
    let counting = |name: &str| {
        let folder = plugin_files.path(&format!("{name}-counts"));
        std::fs::create_dir(&folder).expect("a folder");
        let mode = format!("count-sockets({})", folder.display());
        (plugin_files.fault(Format::Clap, name, &mode), folder)
    };
    let (file, folder) = counting("before");
    drop(started_at_once(1, &file));
    let before = counted(&folder)[0].1;

    let (open, _other) = std::os::unix::net::UnixStream::pair().expect("a pair");
    // SAFETY: an open descriptor, and a command whose argument is an integer.
    assert_eq!(
        unsafe { libc::fcntl(open.as_raw_fd(), libc::F_SETFD, 0) },
        0
    );
    let (file, folder) = counting("after");
    drop(started_at_once(1, &file));
    assert_eq!(counted(&folder)[0].1, before);
}
