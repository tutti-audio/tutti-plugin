//! What a server keeps of a plugin that was loaded and closed. It reads the server's size from Linux's `/proc`.

use std::fs;
use std::path::Path;

use tutti_plugin_client::tutti_buffers::MaxBlock;
use tutti_plugin_client::tutti_plugin_types::{Layout, Setup};
use tutti_plugin_client::tutti_units::{SampleRate, Samples};
use tutti_plugin_db::Format;

use crate::support::*;

/// The status file of the server that has `plugin` loaded: the child of this process that has the file mapped.
/// Other tests of this process may have servers of their own, which load other files.
fn status_of_the_server_with(plugin: &Path) -> String {
    let parent = format!("PPid:\t{}", std::process::id());
    let plugin = plugin.to_str().expect("a path that is text");
    let mut found: Vec<_> = fs::read_dir("/proc")
        .expect("the processes")
        .filter_map(|entry| Some(entry.ok()?.path()))
        .filter(|process| {
            fs::read_to_string(process.join("status"))
                .is_ok_and(|status| status.lines().any(|line| line == parent))
        })
        .filter(|process| {
            fs::read_to_string(process.join("maps")).is_ok_and(|maps| maps.contains(plugin))
        })
        .collect();
    assert_eq!(found.len(), 1, "one server has {plugin}");
    found
        .swap_remove(0)
        .join("status")
        .to_str()
        .expect("text")
        .to_owned()
}

/// The writable memory of the process of `status`, in KiB, whether or not it has been touched.
fn data_kib(status: &str) -> u64 {
    let status = fs::read_to_string(status).expect("the server's status");
    let line = status
        .lines()
        .find_map(|line| line.strip_prefix("VmData:"))
        .expect("VmData");
    let kib = line.trim().strip_suffix(" kB").expect("in kB");
    kib.parse().expect("a number")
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

/// A VST 3 plugin's blocks of audio, values and events are freed when it is closed. Kept, they would add some
/// 250 MiB to the server's memory over these loads, most of it never touched.
#[test]
fn a_server_does_not_keep_the_memory_of_a_closed_vst3_plugin() {
    let (plugin_files, server) = (PluginFiles::new(), server());
    let file = plugin_files.shared(Format::Vst3);
    // Loaded throughout, so that the file stays mapped.
    let _held = load(&server, &file);
    let status = status_of_the_server_with(&file.path);
    // What the first loads allocate once, and what the allocator keeps to use again.
    for _ in 0..4 {
        load_and_close(&server, &file);
    }
    let before = data_kib(&status);
    for _ in 0..20 {
        load_and_close(&server, &file);
    }
    let after = data_kib(&status);
    println!("the server held {before} KiB, and after 20 more loads {after} KiB");
    assert!(
        after.saturating_sub(before) < 32 * 1024,
        "{before} KiB, then {after} KiB"
    );
}
