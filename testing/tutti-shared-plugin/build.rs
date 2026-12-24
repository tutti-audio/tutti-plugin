//! Rebuilds the library when any source changes, also one of another platform's: the contract refuses a library older
//! than the sources.

fn main() {
    println!("cargo::rerun-if-changed=src");
}
