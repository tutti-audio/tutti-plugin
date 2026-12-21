use clap_sys::ext::latency::{CLAP_EXT_LATENCY, clap_plugin_latency};
use clap_sys::ext::tail::{CLAP_EXT_TAIL, clap_plugin_tail};
use tutti_shared_plugin::transcript::{self, Saved};

use crate::host::Plugin;

/// A state with this script word and these normalized values, no records.
pub(crate) fn blob(word: u32, values: [f64; 6]) -> Vec<u8> {
    transcript::encode(&Saved {
        word,
        values,
        dropped: 0,
        records: Vec::new(),
    })
}

fn latency(plugin: &Plugin) -> u32 {
    let ext: &clap_plugin_latency = plugin.ext(CLAP_EXT_LATENCY).expect("latency");
    // SAFETY: the instance is live.
    unsafe { ext.get.expect("get")(plugin.raw()) }
}

fn tail(plugin: &Plugin) -> u32 {
    let ext: &clap_plugin_tail = plugin.ext(CLAP_EXT_TAIL).expect("tail");
    // SAFETY: the instance is live.
    unsafe { ext.get.expect("get")(plugin.raw()) }
}

#[test]
fn a_saved_state_restores_in_a_second_instance_with_the_same_script_and_values() {
    let first = Plugin::new();
    // Script word: mode 1 (Delay), tail 1 (infinite): 1 | 1 << 4.
    assert!(first.restore(&blob(0x11, [0.25, 2.0 / 3.0, 0.0, 0.5, 0.0, 0.75])));
    let saved = first.saved();
    let second = Plugin::new();
    assert!(second.restore(&first.save()));
    let again = second.saved();
    assert_eq!((again.word, again.values), (saved.word, saved.values));
    assert_eq!(saved.word, 0x11);
    assert_eq!(saved.values, [0.25, 2.0 / 3.0, 0.0, 0.5, 0.0, 0.75]);
}

#[test]
fn the_script_word_sets_what_the_plugin_reports() {
    let plugin = Plugin::new();
    assert_eq!((latency(&plugin), tail(&plugin)), (0, 8191));
    // mode Delay, tail infinite.
    assert!(plugin.restore(&blob(0x11, [0.5; 6])));
    assert_eq!((latency(&plugin), tail(&plugin)), (137, i32::MAX as u32));
    // mode Tag, tail 61 s at 48 kHz.
    assert!(plugin.restore(&blob(0x20, [0.5; 6])));
    assert_eq!((latency(&plugin), tail(&plugin)), (0, 61 * 48_000));
}

#[test]
fn a_script_that_refuses_activation_makes_activate_fail() {
    let plugin = Plugin::new();
    assert!(plugin.activate(48_000.0, 1, 512));
    assert!(plugin.restore(&blob(0x40, [0.5; 6])));
    assert!(!plugin.activate(48_000.0, 1, 512));
}

#[test]
fn an_unknown_script_word_is_refused_and_changes_nothing() {
    let plugin = Plugin::new();
    assert!(plugin.restore(&blob(0x01, [0.25; 6])));
    // Mode 5, tail 3 and reserved bit 12 are each unknown.
    for word in [0x05, 0x30, 0x1000, u32::MAX] {
        assert!(!plugin.restore(&blob(word, [0.75; 6])), "word {word:#x}");
    }
    let saved = plugin.saved();
    assert_eq!((saved.word, saved.values[0]), (0x01, 0.25));
}

#[test]
fn a_malformed_blob_is_refused() {
    let plugin = Plugin::new();
    let good = blob(0, [0.5; 6]);
    assert!(!plugin.restore(&[]));
    assert!(!plugin.restore(&good[..good.len() - 1]));
    let mut bad_magic = good.clone();
    bad_magic[0] ^= 0xff;
    assert!(!plugin.restore(&bad_magic));
    let mut trailing = good.clone();
    trailing.push(0);
    assert!(!plugin.restore(&trailing));
    let nan = blob(0, [f64::NAN; 6]);
    assert!(!plugin.restore(&nan));
    assert!(plugin.restore(&good));
}

#[test]
fn restoring_does_not_import_the_transcript() {
    let first = Plugin::new();
    first.activate(44_100.0, 1, 256);
    let second = Plugin::new();
    assert!(second.restore(&first.save()));
    // Init, then the restore: the first plugin's Activate is not carried over.
    let kinds: Vec<_> = second.saved().records.iter().map(|r| r.kind).collect();
    assert_eq!(kinds, [transcript::Kind::Init, transcript::Kind::Restore]);
}
