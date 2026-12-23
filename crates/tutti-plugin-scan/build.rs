//! Writes the build id the sentinel's frames carry: a hash of this crate's version, manifest and sources and of
//! the database and types crates', whose values the frames hold.
//!
//! A frame written by another build (a stale child executable beside the app, a sentinel an earlier build left
//! behind) carries another id and is refused: the payload is not self-describing, so it could not be read safely.
//! Inside a workspace checkout those crates' manifests and sources sit beside this crate's. From a registry they do
//! not, and they enter the id by the versions this crate's manifest asks for: a weaker id, which still tells apart
//! releases.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

fn main() -> io::Result<()> {
    let own =
        PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").expect("cargo sets the manifest dir"));
    let mut files = sources(&own.join("src"))?;
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=Cargo.toml");
    println!("cargo:rerun-if-changed=src");
    files.push(own.join("Cargo.toml"));
    for name in ["tutti-plugin-db", "tutti-plugin-types"] {
        let other = own.join("..").join(name);
        if other.join("src").is_dir() {
            println!(
                "cargo:rerun-if-changed={}",
                other.join("Cargo.toml").display()
            );
            println!("cargo:rerun-if-changed={}", other.join("src").display());
            files.push(other.join("Cargo.toml"));
            files.extend(sources(&other.join("src"))?);
        }
    }

    let mut hash = Fnv::new();
    // The version this crate resolves to: the workspace's, which `Cargo.toml` names only as `version.workspace`.
    hash.write(
        std::env::var("CARGO_PKG_VERSION")
            .unwrap_or_default()
            .as_bytes(),
    );
    for file in &files {
        // The path relative to the crate's folder, so a checkout in another directory hashes alike.
        let name = file.strip_prefix(&own).unwrap_or(file);
        hash.write(name.to_string_lossy().as_bytes());
        hash.write(&fs::read(file)?);
    }
    println!("cargo:rustc-env=TUTTI_PLUGIN_SCAN_BUILD_ID={:016x}", hash.0);
    Ok(())
}

/// Every `.rs` file under `dir`, in path order.
fn sources(dir: &Path) -> io::Result<Vec<PathBuf>> {
    let mut found = Vec::new();
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        if path.is_dir() {
            found.extend(sources(&path)?);
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            found.push(path);
        }
    }
    found.sort();
    Ok(found)
}

/// FNV-1a, 64 bits: stable, and nothing here needs more.
struct Fnv(u64);

impl Fnv {
    fn new() -> Self {
        Fnv(0xcbf2_9ce4_8422_2325)
    }

    fn write(&mut self, bytes: &[u8]) {
        for byte in bytes {
            self.0 ^= u64::from(*byte);
            self.0 = self.0.wrapping_mul(0x0100_0000_01b3);
        }
        // A separator, so the end of one file is not the start of the next.
        self.0 ^= 0xff;
        self.0 = self.0.wrapping_mul(0x0100_0000_01b3);
    }
}
