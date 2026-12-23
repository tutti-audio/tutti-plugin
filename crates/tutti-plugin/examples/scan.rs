//! Scans the machine's plugins and keeps what it found: `scan <state folder>`.

use std::error::Error;
use std::fs;
use std::path::PathBuf;

use tutti_plugin::scan::{Database, Scanned, Scanner};

fn main() -> Result<(), Box<dyn Error>> {
    // In the children this program starts to open the plugins, this call does not return.
    let program = tutti_plugin::ChildProgram::init()?;
    let state = PathBuf::from(
        std::env::args_os()
            .nth(1)
            .ok_or("usage: scan <state folder>")?,
    );
    fs::create_dir_all(&state)?;
    let saved = state.join("plugins.json");
    let mut database: Database = match fs::read(&saved) {
        Ok(bytes) => serde_json::from_slice(&bytes)?,
        Err(_) => Database::new(),
    };

    let mut scan = Scanner::new(program, state.join("scanning"))?
        .with_standard_folders()
        .scan(&mut database);
    while let Some(step) = scan.next() {
        fs::write(&saved, serde_json::to_vec(scan.database())?)?;
        match step {
            Scanned::Folders { files } => println!("{files} files to open"),
            Scanned::File { path, result } => println!(
                "{} left, {}: {}",
                scan.left(),
                path.display(),
                if result.is_ok() {
                    "done"
                } else {
                    "not recorded"
                }
            ),
            _ => {}
        }
    }

    for found in database.plugins() {
        println!("{}  {}", found.plugin.name, found.plugin.id);
    }
    Ok(())
}
