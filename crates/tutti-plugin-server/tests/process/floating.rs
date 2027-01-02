//! Where a server's own window is on macOS, by which app is in front: [`mac_app`] run as a command
//! line program and as an app. What an app in front looks like needs the system to let a program
//! come to the front, so the program checks each window against who is in front at that moment.
//!
//! [`mac_app`]: ../helpers/mac_app.rs

use std::process::Command;

use tutti_plugin_db::Format;

use crate::fault::example;
use crate::support::*;

fn run(what: &str) {
    let plugin_files = PluginFiles::new();
    for format in FORMATS {
        let file = plugin_files.shared(format);
        let format = match format {
            Format::Clap => "CLAP",
            _ => "VST3",
        };
        let output = Command::new(example("plugin-server-mac-app"))
            .args([what, SERVER, format])
            .arg(&file.path)
            .output()
            .expect("the program runs");
        let said = String::from_utf8_lossy(&output.stdout);
        println!("{format}\n{said}");
        assert!(
            output.status.success(),
            "{format}: {said}{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

#[test]
fn a_command_line_programs_editor_is_shown_as_any_window() {
    run("command-line");
}

#[test]
fn an_apps_editor_floats_while_it_is_in_front_and_is_hidden_while_it_is_not() {
    run("gui");
}
