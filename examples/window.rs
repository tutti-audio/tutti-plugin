//! Opens a plugin's own window and waits until you close it.
//!
//! ```bash
//! cargo run --example window -- path/to/plugin.clap
//! ```
//!
//! The plugin and its window are in a separate process, so this program needs no windows of its own. To show a plugin
//! inside one of your app's windows instead, use `Editor::open_in`.

use std::error::Error;
use std::thread;
use std::time::Duration;

use tutti_plugin::server::{Server, Timeouts};
use tutti_plugin::{ChildProgram, Host};

/// How long to wait for the plugin before giving up.
const TIMEOUT: Duration = Duration::from_secs(10);

fn main() -> Result<(), Box<dyn Error>> {
    // The server is this same program, started a second time. In that second process, `init` runs the server and never
    // returns, so it must come first.
    let program = ChildProgram::init()?;

    let path = std::env::args()
        .nth(1)
        .ok_or("usage: window <plugin file>")?;
    let server = Server::spawn(&program, Timeouts::new().with_spawn(TIMEOUT)).recv()?;
    let host = Host::new("window example", "1.0");
    let (mut plugin, _reports) = server.load(path, &host).recv_timeout(TIMEOUT)?;

    let mut editor = plugin.editor().ok_or("this plugin has no window")?;
    editor.open_window("My plugin").recv_timeout(TIMEOUT)?;
    println!("the window is open");

    // A real app would check this from its own event loop.
    while editor.is_open() {
        thread::sleep(Duration::from_millis(50));
    }
    println!("the window was closed");
    Ok(())
}
