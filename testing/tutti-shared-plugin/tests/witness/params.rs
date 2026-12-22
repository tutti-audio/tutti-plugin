use clap_sys::ext::params::{
    CLAP_EXT_PARAMS, CLAP_PARAM_IS_AUTOMATABLE, CLAP_PARAM_IS_HIDDEN, CLAP_PARAM_IS_MODULATABLE,
    CLAP_PARAM_IS_READONLY, CLAP_PARAM_IS_STEPPED, clap_param_info, clap_plugin_params,
};
use clap_sys::process::CLAP_PROCESS_CONTINUE;

use crate::host::{Plugin, text};
use crate::state::blob;

const GAIN: u32 = 0;
const MODE: u32 = 1;
const METER: u32 = 2;
const SCRIPT: u32 = 4;
const TONE: u32 = 5;

fn params(plugin: &Plugin) -> &clap_plugin_params {
    plugin.ext(CLAP_EXT_PARAMS).expect("the plugin has params")
}

fn info(plugin: &Plugin, index: u32) -> clap_param_info {
    // SAFETY: a zeroed `clap_param_info` is valid to fill: integers, floats, a null pointer and char arrays.
    let mut info: clap_param_info = unsafe { std::mem::zeroed() };
    // SAFETY: the instance is live and `info` is writable.
    assert!(unsafe { params(plugin).get_info.expect("get_info")(plugin.raw(), index, &mut info) });
    info
}

fn value(plugin: &Plugin, id: u32) -> f64 {
    let mut out = f64::NAN;
    // SAFETY: the instance is live and `out` is writable.
    assert!(unsafe { params(plugin).get_value.expect("get_value")(plugin.raw(), id, &mut out) });
    out
}

#[test]
fn the_list_holds_the_spec_ids_ranges_flags_and_groups() {
    let plugin = Plugin::new();
    // SAFETY: the instance is live.
    let count = unsafe { params(&plugin).count.expect("count")(plugin.raw()) };
    assert_eq!(count, 6);
    let auto = CLAP_PARAM_IS_AUTOMATABLE;
    // (id, name, group, min, max, default, flags)
    let spec = [
        (
            0,
            "Gain",
            "",
            -12.0,
            0.0,
            -6.0,
            auto | CLAP_PARAM_IS_MODULATABLE,
        ),
        (1, "Mode", "", 0.0, 3.0, 0.0, auto | CLAP_PARAM_IS_STEPPED),
        (
            2,
            "Meter",
            "",
            0.0,
            1.0,
            0.0,
            CLAP_PARAM_IS_READONLY | CLAP_PARAM_IS_MODULATABLE,
        ),
        (3, "Hidden", "", 0.0, 1.0, 0.0, CLAP_PARAM_IS_HIDDEN),
        (
            4,
            "Script",
            "",
            0.0,
            255.0,
            0.0,
            auto | CLAP_PARAM_IS_HIDDEN | CLAP_PARAM_IS_STEPPED,
        ),
        (
            5,
            "Tone",
            "Voices/Filter",
            20.0,
            20000.0,
            632.455_532_033_675_9,
            auto,
        ),
    ];
    for (i, (id, name, group, min, max, default, flags)) in spec.into_iter().enumerate() {
        let got = info(&plugin, i as u32);
        assert_eq!(
            (got.id, text(&got.name), text(&got.module)),
            (id, name.to_owned(), group.to_owned())
        );
        assert_eq!(
            (got.min_value, got.max_value, got.default_value, got.flags),
            (min, max, default, flags),
            "{name}"
        );
    }
    // SAFETY: a zeroed info to fill, an index past the list.
    assert!(!unsafe {
        params(&plugin).get_info.expect("get_info")(plugin.raw(), 6, &mut std::mem::zeroed())
    });
}

#[test]
fn a_fresh_plugin_holds_the_defaults() {
    let plugin = Plugin::new();
    assert_eq!(value(&plugin, GAIN), -6.0);
    assert_eq!(value(&plugin, MODE), 0.0);
    assert!((value(&plugin, TONE) - 632.455_532).abs() < 1e-5);
}

#[test]
fn a_flush_moves_a_value_and_the_state_holds_it_normalized() {
    let plugin = Plugin::new();
    plugin.flush(&[(GAIN, -9.0), (TONE, 20.0)]);
    assert!((value(&plugin, GAIN) + 9.0).abs() < 1e-12);
    let saved = plugin.saved();
    // -9 dB on -12..=0 is n = 0.25; Tone's plain 20 is n = 1 (20000 * 1000^-1).
    assert!((saved.values[0] - 0.25).abs() < 1e-12);
    assert!((saved.values[5] - 1.0).abs() < 1e-12);
    plugin.flush(&[(TONE, 20000.0)]);
    assert!(plugin.saved().values[5].abs() < 1e-12);
}

#[test]
fn a_stepped_value_snaps_and_a_range_is_clamped() {
    let plugin = Plugin::new();
    plugin.flush(&[(MODE, 1.6), (GAIN, 5.0), (SCRIPT, 300.0)]);
    assert_eq!(value(&plugin, MODE), 2.0);
    assert_eq!(value(&plugin, GAIN), 0.0);
    assert_eq!(value(&plugin, SCRIPT), 255.0);
}

#[test]
fn a_read_only_value_and_an_unknown_id_take_no_write() {
    let plugin = Plugin::new();
    plugin.flush(&[(METER, 0.7), (99, 1.0)]);
    assert_eq!(value(&plugin, METER), 0.0);
    let mut out = 0.0;
    // SAFETY: the instance is live and `out` is writable.
    assert!(!unsafe { params(&plugin).get_value.expect("get_value")(plugin.raw(), 99, &mut out) });
}

#[test]
fn text_round_trips_a_value() {
    let plugin = Plugin::new();
    let mut buffer = [0 as std::ffi::c_char; 32];
    // SAFETY: the instance is live; the buffer is 32 bytes; the text is NUL-terminated.
    unsafe {
        let p = params(&plugin);
        assert!(p.value_to_text.expect("value_to_text")(
            plugin.raw(),
            GAIN,
            -9.0,
            buffer.as_mut_ptr(),
            32
        ));
        assert_eq!(text(&buffer), "-9.000");
        let mut back = 0.0;
        assert!(p.text_to_value.expect("text_to_value")(
            plugin.raw(),
            GAIN,
            buffer.as_ptr(),
            &mut back
        ));
        assert_eq!(back, -9.0);
        assert!(!p.text_to_value.expect("text_to_value")(
            plugin.raw(),
            GAIN,
            c"loud".as_ptr(),
            &mut back
        ));
    }
}

#[test]
fn a_block_applies_its_parameter_events_and_continues() {
    let plugin = Plugin::new();
    assert_eq!(plugin.process(&[(GAIN, -3.0)]), CLAP_PROCESS_CONTINUE);
    assert_eq!(value(&plugin, GAIN), -3.0);
}

#[test]
fn the_script_widens_mode_to_a_span_with_no_whole_number_of_steps() {
    let plugin = Plugin::new();
    assert_eq!(info(&plugin, MODE).max_value, 3.0);
    // Bit 7.
    assert!(plugin.restore(&blob(0x80, [0.5; 6])));
    let mode = info(&plugin, MODE);
    assert_eq!((mode.min_value, mode.max_value), (0.0, 3.5));
    assert_ne!(mode.flags & CLAP_PARAM_IS_STEPPED, 0);
    assert_eq!(info(&plugin, GAIN).max_value, 0.0, "no other parameter");
}
