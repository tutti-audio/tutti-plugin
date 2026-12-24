//! The server the ARA order cases load into: `tutti-plugin-server`, and a thread that hands out the log of the ARA test
//! plugin loaded in it, which keeps its calls in memory.
//!
//! The log is asked for by a file `ask` beside the executable's name (the test starts it through a link in a folder of
//! its own), holding the path of the plugin's library; the lines are answered in a file `log` there. A case asks only
//! after the server has answered the calls it looks for, so the plugin is not logging while the lines are read. A
//! second line, `<head> <tail>`, is first told to the plugin as what it answers for a region's head and tail time.
//!
//! The calls the plugin makes into the app are asked for over a socket (`doors::serve`), whose address is in a file
//! `doors` beside the name, written before the server answers anything.

use std::fs::File;
use std::path::PathBuf;
use std::thread;
use std::time::Duration;

use libloading::Library;

mod doors;

fn answer(dir: PathBuf) {
    // Kept open, so that a library the server has let go of keeps its log.
    let mut open: Vec<(String, Library)> = Vec::new();
    loop {
        let ask = dir.join("ask");
        if let Ok(asked) = std::fs::read_to_string(&ask) {
            let mut lines = asked.lines();
            let path = lines.next().unwrap_or_default().to_owned();
            let times = lines.next().map(str::to_owned);
            std::fs::remove_file(&ask).expect("the ask is taken");
            if !open.iter().any(|(known, _)| *known == path) {
                // SAFETY: the ARA test shell, whose loading runs no code that asks anything of its loader.
                let library = unsafe { Library::new(&path) }.expect("the plugin's library opens");
                open.push((path.clone(), library));
            }
            let (_, library) = open.iter().find(|(known, _)| *known == path).expect("open");
            if let Some(times) = times {
                let (head, tail) = times.split_once(' ').expect("a head and a tail");
                let number = |text: &str| text.parse().expect("a number");
                doors::set_head_tail(library, number(head), number(tail));
            }
            let new = dir.join("log.new");
            let text: String = doors::lines(library)
                .iter()
                .map(|line| format!("{line}\n"))
                .collect();
            std::fs::write(&new, text).expect("the log is written");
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
    tutti_plugin_contract::register_audio_units();
    let address = doors::serve();
    std::fs::write(dir.join("doors"), address.to_string()).expect("the address is written");
    thread::spawn(move || answer(dir));
    let code = tutti_plugin_server::run();
    drop(alive);
    code.into()
}
