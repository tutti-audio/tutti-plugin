//! Where a server's own window is on macOS, by which app is in front: [`mac_app`] run as a command
//! line program, and as an app from a bundle made for the run, so that the system can bring it to
//! the front. The test of the app fails where the system does not.
//!
//! On a machine someone is using, the test of the app takes the keyboard's focus, brings Finder
//! forward, and fails if they click elsewhere meanwhile. Each run leaves LaunchServices a record of
//! a bundle whose directory is gone.
//!
//! [`mac_app`]: ../helpers/mac_app.rs

use std::fs;
use std::path::Path;
use std::process::Command;

use tutti_plugin_db::Format;

use crate::fault::example;
use crate::support::*;

/// Each format's name and the shared plugin's file in it.
fn each_format(mut run: impl FnMut(&str, &Path)) {
    let plugin_files = PluginFiles::new();
    for format in FORMATS {
        let file = plugin_files.shared(format);
        let format = match format {
            Format::Clap => "CLAP",
            _ => "VST3",
        };
        run(format, &file.path);
    }
}

#[test]
fn a_command_line_programs_editor_is_shown_as_any_window() {
    each_format(|format, file| {
        let output = Command::new(example("plugin-server-mac-app"))
            .args(["command-line", SERVER, format])
            .arg(file)
            .output()
            .expect("the program runs");
        let said = String::from_utf8_lossy(&output.stdout);
        println!("{format}\n{said}");
        assert!(
            output.status.success(),
            "{format}: {said}{}",
            String::from_utf8_lossy(&output.stderr)
        );
    });
}

/// The app bundle `directory/MacApp.app`, of an ordinary app that runs `program`.
fn bundle(directory: &Path, program: &Path, format: &str) -> std::path::PathBuf {
    let bundle = directory.join("MacApp.app");
    let programs = bundle.join("Contents/MacOS");
    fs::create_dir_all(&programs).expect("the bundle's directories");
    fs::copy(program, programs.join("mac-app")).expect("the program is copied");
    // One identifier for each run, so that the system takes none for another's app.
    let identifier = format!("dev.tutti.test.mac-app.{}.{format}", std::process::id());
    let plist = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0">
<dict>
    <key>CFBundleExecutable</key><string>mac-app</string>
    <key>CFBundleIdentifier</key><string>{identifier}</string>
    <key>CFBundleName</key><string>MacApp</string>
    <key>CFBundlePackageType</key><string>APPL</string>
</dict>
</plist>
"#
    );
    fs::write(bundle.join("Contents/Info.plist"), plist).expect("the property list");
    let signed = Command::new("/usr/bin/codesign")
        .args(["--force", "--sign", "-"])
        .arg(&bundle)
        .status()
        .expect("codesign runs");
    assert!(signed.success(), "the bundle is signed");
    bundle
}

#[test]
fn an_apps_editor_floats_while_it_is_in_front_and_is_hidden_while_it_is_not() {
    each_format(|format, file| {
        let directory = tempfile::tempdir().expect("a directory");
        let app = bundle(directory.path(), &example("plugin-server-mac-app"), format);
        let (out, errors) = (
            directory.path().join("out"),
            directory.path().join("errors"),
        );
        // `open` starts it as a user would, with no parent of ours, and waits for it to end.
        let status = Command::new("/usr/bin/open")
            .args(["-n", "-W", "--stdout"])
            .arg(&out)
            .arg("--stderr")
            .arg(&errors)
            .arg(&app)
            .args(["--args", "gui", SERVER, format])
            .arg(file)
            .status()
            .expect("open runs");
        let said = fs::read_to_string(&out).unwrap_or_default();
        let errors = fs::read_to_string(&errors).unwrap_or_default();
        println!("{format}\n{said}{errors}");
        assert!(
            status.success() && said.lines().last() == Some("passed"),
            "{format}: {said}{errors}"
        );
    });
}
