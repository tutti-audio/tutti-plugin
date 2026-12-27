//! Nothing outlives the client, or the server: the server, and what a plugin started, hold the client's standard
//! output, which the test reads to its end.

use std::io::{BufRead, BufReader, Read};
use std::process::{Child, ChildStdout, Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use tutti_plugin_db::Format;

use crate::fault::example;
use crate::support::*;

fn client(what: &str, format: Format, files: &[&File]) -> (Child, BufReader<ChildStdout>) {
    let mut child = Command::new(example("plugin-server-orphan"))
        .arg(what)
        .arg(SERVER)
        .arg(format.to_string())
        .args(files.iter().map(|file| &file.path))
        .stdout(Stdio::piped())
        .spawn()
        .expect("the client starts");
    let stdout = BufReader::new(child.stdout.take().expect("piped"));
    (child, stdout)
}

/// The guard of the wait for every process to end: under the minute a helper nothing ended would last by itself.
const GONE: Duration = Duration::from_secs(30);

/// Reads `stdout` to its end, which comes when every process that holds it has ended.
fn all_gone(mut stdout: BufReader<ChildStdout>) {
    let (done, ended) = mpsc::channel();
    thread::spawn(move || {
        let _ = stdout.read_to_end(&mut Vec::new());
        let _ = done.send(());
    });
    ended
        .recv_timeout(GONE)
        .expect("a process of the client's is still there");
}

#[test]
fn the_server_ends_when_its_client_dies_also_while_a_plugin_hangs() {
    for format in FORMATS {
        let plugin_files = PluginFiles::new();
        let fault = plugin_files.fault(format, "hangs", "print-and-hang");
        let (mut child, mut stdout) = client("die", format, &[&fault]);
        let mut line = String::new();
        // The plugin's own line: the server's main thread is in the hang now.
        stdout.read_line(&mut line).unwrap();
        assert_eq!(line.trim(), "tutti-fault-plugin was entered");
        child.kill().unwrap();
        child.wait().unwrap();
        all_gone(stdout);
    }
}

#[test]
fn the_server_ends_when_its_client_exits_with_a_menu_open() {
    for format in FORMATS {
        let plugin_files = PluginFiles::new();
        let plugin = plugin_files.shared(format);
        let (mut child, stdout) = client("menu", format, &[&plugin]);
        assert!(child.wait().unwrap().success(), "{format}");
        all_gone(stdout);
    }
}

/// A helper that would last a minute or more, which only the end of its group or job takes with it.
fn lingering(plugin_files: &PluginFiles, format: Format) -> File {
    let never = plugin_files.path("never");
    plugin_files.fault(
        format,
        "lingers",
        &format!("fork-and-linger({})", never.display()),
    )
}

#[test]
fn dropping_the_last_handle_ends_what_the_server_started() {
    for format in FORMATS {
        let plugin_files = PluginFiles::new();
        let fault = lingering(&plugin_files, format);
        let (mut child, stdout) = client("drop", format, &[&fault]);
        assert!(child.wait().unwrap().success());
        all_gone(stdout);
    }
}

#[test]
fn a_crash_ends_what_the_server_started() {
    for format in FORMATS {
        let plugin_files = PluginFiles::new();
        let fault = lingering(&plugin_files, format);
        let crash = plugin_files.fault(format, "crashes", "segfault");
        let (mut child, stdout) = client("crash", format, &[&fault, &crash]);
        assert!(child.wait().unwrap().success());
        all_gone(stdout);
    }
}
