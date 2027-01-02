//! A server that is not one, to test what the client makes of it. What it does is the name it is run under (a test
//! links it): `fake-other-version`, `fake-other-protocol`, `fake-silent`, `fake-exits` or `fake-deaf`.

use std::process::ExitCode;

use tutti_ipc_channel::{Handles, open};
use tutti_plugin_wire::{Hello, MAX_MESSAGE, PROTOCOL, VERSION};

fn main() -> ExitCode {
    let mut line = String::new();
    std::io::stdin().read_line(&mut line).expect("the handles");
    let handles: Handles = line.trim().parse().expect("handles");
    let (mut sender, _receiver) = open(handles, MAX_MESSAGE).expect("the channel");
    // The path it was started by, which for a link is not that of its own file.
    let program = std::path::PathBuf::from(std::env::args_os().next().expect("a program"));
    let name = program
        .file_stem()
        .expect("a name")
        .to_string_lossy()
        .into_owned();
    let mut hello = Hello {
        protocol: PROTOCOL,
        version: VERSION.to_owned(),
    };
    match name.as_str() {
        "fake-other-version" => hello.version.push_str("-other"),
        "fake-other-protocol" => hello.protocol += 1,
        // Holds a lock for as long as it runs, for a test to see that it has ended.
        "fake-silent" => {
            let lock = program.with_extension("lock");
            let lock = std::fs::File::create(lock).expect("the lock file");
            lock.lock().expect("locked");
            park()
        }
        "fake-exits" => return ExitCode::from(7),
        // Says hello as a server does, and reads nothing after.
        "fake-deaf" => {}
        other => panic!("no such fake: {other}"),
    }
    sender
        .send(&tutti_plugin_wire::encode("hello", &hello).expect("a short message"))
        .expect("the client listens");
    park()
}

fn park() -> ! {
    loop {
        std::thread::park();
    }
}
