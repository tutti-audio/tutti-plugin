//! [`ChildProgram`]: this test program is the server and the scan's child of its own cases.
//!
//! It opens the library of `tutti-shared-plugin`, which cargo builds on request (`cargo build -p tutti-shared-plugin`).

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use libtest_mimic::{Arguments, Failed, Trial};
use tutti_plugin::scan::{Database, Scanned, Scanner, Status};
use tutti_plugin::server::{Server, Timeouts};
use tutti_plugin::{ChildProgram, Host};

/// Only a hang runs this out.
const LIMIT: Duration = Duration::from_secs(60);

fn main() {
    let program = ChildProgram::init().expect("the running program's path");
    let (server, scan) = (program.clone(), program);
    let trials = vec![
        Trial::test("the_program_is_its_own_server", move || {
            is_a_server(&server)
        }),
        Trial::test("the_program_is_its_own_scan_child", move || {
            is_a_scan_child(&scan)
        }),
    ];
    libtest_mimic::run(&Arguments::from_args(), trials).exit();
}

fn is_a_server(program: &ChildProgram) -> Result<(), Failed> {
    let folder = tempfile::tempdir()?;
    let file = install(folder.path());
    let server = Server::spawn(program, Timeouts::new().with_spawn(LIMIT)).recv()?;
    let (mut plugin, _reports) = server
        .load(&file, &Host::new("test", "1"))
        .recv_timeout(LIMIT)?;
    let ports = plugin.ports().recv_timeout(LIMIT)?;
    assert!(!ports.audio_outputs.is_empty());
    assert!(server.exit_status().is_none());
    Ok(())
}

fn is_a_scan_child(program: &ChildProgram) -> Result<(), Failed> {
    let folder = tempfile::tempdir()?;
    install(&folder.path().join("plugins"));
    let mut database = Database::new();
    let steps: Vec<Scanned> = Scanner::new(program, folder.path().join("state"))?
        .with_folder(folder.path().join("plugins"))
        .scan(&mut database)
        .into_iter()
        .collect();
    assert_eq!(steps.first(), Some(&Scanned::Folders { files: 1 }));
    let record = database.records().next().ok_or("no record")?;
    assert!(matches!(record.status, Status::Listed(_)), "{record:?}");
    Ok(())
}

/// Puts the test plugin into `folder` as a CLAP file: a bundle on macOS, where a search takes nothing else.
fn install(folder: &Path) -> PathBuf {
    let file = folder.join("shared.clap");
    let module = if cfg!(target_os = "macos") {
        let contents = file.join("Contents");
        fs::create_dir_all(&contents).expect("a folder");
        fs::write(
            contents.join("Info.plist"),
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<plist version=\"1.0\"><dict>\n\
             <key>CFBundleExecutable</key><string>shared</string>\n\
             <key>CFBundleIdentifier</key><string>invalid.tutti.test</string>\n\
             <key>CFBundlePackageType</key><string>BNDL</string>\n</dict></plist>\n",
        )
        .expect("the plist");
        contents.join("MacOS").join("shared")
    } else {
        file.clone()
    };
    fs::create_dir_all(module.parent().expect("a folder")).expect("a folder");
    fs::copy(library(), module).expect("a copy of the plugin");
    file
}

/// The test plugin's library, in the profile directory above this program.
fn library() -> PathBuf {
    let name = format!(
        "{}tutti_shared_plugin{}",
        std::env::consts::DLL_PREFIX,
        std::env::consts::DLL_SUFFIX
    );
    let exe = std::env::current_exe().expect("the running program's path");
    exe.ancestors()
        .skip(1)
        .map(|dir| dir.join(&name))
        .find(|path| path.is_file())
        .unwrap_or_else(|| {
            panic!("{name} was not found: `cargo build -p tutti-shared-plugin` first")
        })
}
