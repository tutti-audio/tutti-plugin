//! Finds the plugins installed on this computer and lists them.
//!
//! ```bash
//! cargo run --example scan --features serde -- path/to/state/folder
//! ```
//!
//! The results are saved in the folder. Run it a second time and it leaves out nearly all plugins that have not changed.

use std::error::Error;
use std::fs;
use std::path::PathBuf;

use tutti_plugin::ChildProgram;
use tutti_plugin::scan::{Database, Scanned, Scanner, Status};

fn main() -> Result<(), Box<dyn Error>> {
    // Each plugin file is opened in a separate process, which is this same program started again. In that process, `init`
    // does the work and never returns, so it must come first.
    let program = ChildProgram::init()?;

    let folder = std::env::args_os()
        .nth(1)
        .map(PathBuf::from)
        .ok_or("usage: scan <state folder>")?;
    fs::create_dir_all(&folder)?;

    // Load the results of the last scan, or start with an empty database.
    let database_file = folder.join("plugins.json");
    let mut database = if database_file.exists() {
        serde_json::from_slice(&fs::read(&database_file)?)?
    } else {
        Database::new()
    };

    let scanner = Scanner::new(program, folder.join("scanning"))?.with_standard_folders();
    let mut scan = scanner.scan(&mut database);
    while let Some(step) = scan.wait_next() {
        // Save after every step, in case this program stops halfway. Renaming a finished file into place means that
        // `plugins.json` is never half written.
        let new_file = folder.join("plugins.json.new");
        fs::write(&new_file, serde_json::to_vec(scan.database())?)?;
        fs::rename(&new_file, &database_file)?;

        match step {
            Scanned::Folders { files } => println!("{files} files to open"),
            Scanned::File {
                path,
                result: Ok(status),
            } => {
                let outcome = match status {
                    Status::Failed(failure) => format!("failed ({})", failure.kind),
                    Status::Suspected(failure) => format!("suspected ({})", failure.kind),
                    _ => "scanned".to_owned(),
                };
                println!("{outcome}: {} ({} left)", path.display(), scan.remaining());
            }
            Scanned::File {
                path,
                result: Err(error),
            } => {
                println!("could not scan {}: {error}", path.display());
            }
            _ => {}
        }
    }

    // The scan counts its last step as saved, and gives the database back.
    drop(scan);

    println!("\nInstalled plugins:");
    for found in database.plugins() {
        println!("{} ({})", found.plugin.name, found.plugin.id);
    }
    Ok(())
}
