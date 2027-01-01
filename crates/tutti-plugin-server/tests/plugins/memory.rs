//! What a server keeps of a plugin that was loaded and closed. It reads the server's size from Linux's `/proc`.

use std::fs;

use tutti_plugin_client::tutti_buffers::MaxBlock;
use tutti_plugin_client::tutti_plugin_types::{Layout, Setup};
use tutti_plugin_client::tutti_units::{SampleRate, Samples};
use tutti_plugin_db::Format;

use crate::support::*;

/// The memory the server holds, in KiB. The server is the one child of this process: nextest runs each test in a
/// process of its own.
fn server_kib() -> u64 {
    let parent = format!("PPid:\t{}", std::process::id());
    let sizes: Vec<u64> = fs::read_dir("/proc")
        .expect("the processes")
        .filter_map(|entry| fs::read_to_string(entry.ok()?.path().join("status")).ok())
        .filter(|status| status.lines().any(|line| line == parent))
        .filter_map(|status| {
            let line = status
                .lines()
                .find_map(|line| line.strip_prefix("VmRSS:"))?;
            line.trim().strip_suffix(" kB")?.parse().ok()
        })
        .collect();
    assert_eq!(sizes.len(), 1, "one server");
    sizes[0]
}

/// Loads, activates and closes a VST 3 plugin whose blocks are large.
fn load_and_close(server: &tutti_plugin_client::Server, file: &File) {
    let mut plugin = load(server, file);
    let ports = get(plugin.ports());
    let setup = Setup::new(
        SampleRate::HZ_48000,
        MaxBlock::new(Samples::new(4096)).expect("a block size"),
        Layout::default_for(&ports),
    );
    let (controller, processor) = get(plugin.activate::<f32>(setup));
    get(controller.close(processor));
}

/// A VST 3 plugin's blocks of audio, values and events are freed when it is closed. Kept, they would grow the
/// server by some 45 MiB of resident memory over these loads, most of what is allocated for them never being
/// touched.
#[test]
fn a_server_does_not_keep_the_memory_of_a_closed_vst3_plugin() {
    let (plugin_files, server) = (PluginFiles::new(), server());
    let file = plugin_files.shared(Format::Vst3);
    // What the first loads allocate once, and what the allocator keeps to use again.
    for _ in 0..4 {
        load_and_close(&server, &file);
    }
    let before = server_kib();
    for _ in 0..20 {
        load_and_close(&server, &file);
    }
    let after = server_kib();
    println!("the server held {before} KiB, and after 20 more loads {after} KiB");
    assert!(
        after.saturating_sub(before) < 8 * 1024,
        "{before} KiB, then {after} KiB"
    );
}
