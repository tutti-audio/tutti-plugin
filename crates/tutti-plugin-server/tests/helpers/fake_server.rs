//! A server that is not one, to test what the client makes of it. What it does is the name it is run under (a test
//! copies it): `fake-other-version`, `fake-other-protocol`, `fake-silent`, `fake-exits` or `fake-deaf`.

use std::process::ExitCode;

use tutti_ipc_channel::{Handles, open};
use tutti_plugin_client::wire::{self, Hello, MAX_MESSAGE, PROTOCOL, VERSION};

fn main() -> ExitCode {
    let mut line = String::new();
    std::io::stdin().read_line(&mut line).expect("the handles");
    let handles: Handles = line.trim().parse().expect("handles");
    let (mut sender, _receiver) = open(handles, MAX_MESSAGE).expect("the channel");
    let name = std::env::current_exe()
        .expect("a path")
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
        "fake-silent" => park(),
        "fake-exits" => return ExitCode::from(7),
        // Says hello as a server does, and reads nothing after.
        "fake-deaf" => {}
        other => panic!("no such fake: {other}"),
    }
    sender
        .send(&wire::encode("hello", &hello).expect("a short message"))
        .expect("the client listens");
    park()
}

fn park() -> ! {
    loop {
        std::thread::park();
    }
}
