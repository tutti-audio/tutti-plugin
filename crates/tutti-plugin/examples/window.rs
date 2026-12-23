//! Shows a plugin's window, which a server process makes and runs: `window <plugin file>`.
//!
//! An app with windows of its own can put the editor in one of them instead, with `Editor::open_in`.

use std::error::Error;
use std::thread;
use std::time::Duration;

use tutti_plugin::Host;
use tutti_plugin::server::Server;

const LIMIT: Duration = Duration::from_secs(10);

fn main() -> Result<(), Box<dyn Error>> {
    let program = tutti_plugin::ChildProgram::init()?;
    let file = std::env::args()
        .nth(1)
        .ok_or("usage: window <plugin file>")?;

    let server = Server::spawn(&program, LIMIT)?;
    let mut plugin = server
        .load(file.as_str(), &Host::new("window", "1.0"))
        .recv_timeout(LIMIT)?;
    let mut editor = plugin.editor().ok_or("the plugin has no window")?;
    editor.open_window("My plugin").recv_timeout(LIMIT)?;
    println!("open");
    // An app has its own loop, and the host's wake to tell it that the window closed.
    while editor.is_open() {
        thread::sleep(Duration::from_millis(50));
    }
    println!("closed");
    Ok(())
}
