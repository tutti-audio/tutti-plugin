//! The server the ARA order cases load into: `tutti-plugin-server`, and a thread that hands out the log of the ARA test
//! plugin loaded in it, which keeps its calls in memory.
//!
//! The log is asked for by a file `ask` beside the executable's name (the test starts it through a link in a folder of
//! its own), holding the path of the plugin's library; the lines are answered in a file `log` there. A case asks only
//! after the server has answered the calls it looks for, so the plugin is not logging while the lines are read.

use std::ffi::{CStr, c_char};
use std::fs::File;
use std::path::PathBuf;
use std::thread;
use std::time::Duration;

use libloading::{Library, Symbol};

fn lines(library: &Library) -> String {
    // SAFETY: the shell's doors, whose signatures these are; a line is NUL-terminated and lives until the log is
    // cleared, which nothing here does.
    unsafe {
        let len: Symbol<'_, extern "C" fn() -> usize> =
            library.get(b"ara_shell_log_len\0").expect("the door");
        let line: Symbol<'_, extern "C" fn(usize) -> *const c_char> =
            library.get(b"ara_shell_log_line\0").expect("the door");
        (0..len())
            .map(|i| format!("{}\n", CStr::from_ptr(line(i)).to_string_lossy()))
            .collect()
    }
}

fn answer(dir: PathBuf) {
    // Kept open, so that a library the server has let go of keeps its log.
    let mut open: Vec<(String, Library)> = Vec::new();
    loop {
        let ask = dir.join("ask");
        if let Ok(path) = std::fs::read_to_string(&ask) {
            std::fs::remove_file(&ask).expect("the ask is taken");
            if !open.iter().any(|(known, _)| *known == path) {
                // SAFETY: the ARA test shell, whose loading runs no code that asks anything of its loader.
                let library = unsafe { Library::new(&path) }.expect("the plugin's library opens");
                open.push((path.clone(), library));
            }
            let (_, library) = open.iter().find(|(known, _)| *known == path).expect("open");
            let new = dir.join("log.new");
            std::fs::write(&new, lines(library)).expect("the log is written");
            std::fs::rename(new, dir.join("log")).expect("the log is in place");
        }
        thread::sleep(Duration::from_millis(1));
    }
}

fn main() -> std::process::ExitCode {
    let name = std::env::args_os().next().map(PathBuf::from);
    let dir = name.as_deref().and_then(std::path::Path::parent);
    let dir = dir.expect("a path to be started under").to_owned();
    // Locked while this process runs: a case waits on the lock for the server's end.
    let alive = File::create(dir.join("alive")).expect("the file is made");
    alive.lock().expect("the file is locked");
    thread::spawn(move || answer(dir));
    let code = tutti_plugin_server::run();
    drop(alive);
    code
}
