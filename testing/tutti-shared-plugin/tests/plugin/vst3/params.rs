use tutti_vst3_sys::Steinberg::Vst::ParameterInfo_::ParameterFlags_::{
    kCanAutomate, kIsHidden, kIsReadOnly,
};
use tutti_vst3_sys::Steinberg::Vst::{
    IEditControllerTrait, IUnitInfoTrait, ParameterInfo, String128, UnitInfo, kNoParentUnitId,
    kRootUnitId,
};
use tutti_vst3_sys::Steinberg::{kInvalidArgument, kResultFalse, kResultOk};

use super::host::{Pair, wide};
use super::state::blob;

const GAIN: u32 = 0;
const MODE: u32 = 1;
const METER: u32 = 2;
const SCRIPT: u32 = 4;
const TONE: u32 = 5;

fn info(pair: &Pair, index: i32) -> ParameterInfo {
    // SAFETY: a zeroed `ParameterInfo` is integers, floats and arrays, valid to fill.
    let mut info: ParameterInfo = unsafe { std::mem::zeroed() };
    // SAFETY: the controller is live and `info` is writable.
    let result = unsafe { pair.controller.getParameterInfo(index, &mut info) };
    assert_eq!(result, kResultOk);
    info
}

fn normalized(pair: &Pair, id: u32) -> f64 {
    // SAFETY: the controller is live.
    unsafe { pair.controller.getParamNormalized(id) }
}

#[test]
fn the_list_is_the_spec() {
    let pair = Pair::new();
    // SAFETY: the controller is live.
    assert_eq!(unsafe { pair.controller.getParameterCount() }, 6);
    let auto = kCanAutomate as i32;
    // (id, title, stepCount, flags, default normalized, unit)
    let spec: [(u32, &str, i32, i32, f64, i32); 6] = [
        (0, "Gain", 0, auto, 0.5, 0),
        (1, "Mode", 3, auto, 0.0, 0),
        (2, "Meter", 0, kIsReadOnly as i32, 0.0, 0),
        (3, "Hidden", 0, kIsHidden as i32, 0.0, 0),
        (4, "Script", 255, auto | kIsHidden as i32, 0.0, 0),
        // plain 632.455 on 20..=20000 is n = 0.5 (20000 * 1000^-0.5).
        (5, "Tone", 0, auto, 0.5, 2),
    ];
    for (i, (id, title, steps, flags, default, unit)) in spec.into_iter().enumerate() {
        let got = info(&pair, i as i32);
        assert_eq!((got.id, wide(&got.title)), (id, title.to_owned()));
        assert_eq!(
            (got.stepCount, got.flags, got.unitId),
            (steps, flags, unit),
            "{title}"
        );
        assert!(
            (got.defaultNormalizedValue - default).abs() < 1e-12,
            "{title}"
        );
    }
    // SAFETY: a zeroed `ParameterInfo` is valid to fill.
    let mut out: ParameterInfo = unsafe { std::mem::zeroed() };
    // SAFETY: the controller is live and `out` is writable.
    unsafe {
        assert_eq!(
            pair.controller.getParameterInfo(6, &mut out),
            kInvalidArgument
        );
        assert_eq!(
            pair.controller.getParameterInfo(-1, &mut out),
            kInvalidArgument
        );
    }
}

#[test]
fn the_group_path_is_a_tree_of_units_with_tone_in_the_leaf() {
    let pair = Pair::new();
    // SAFETY: the unit info is live; a zeroed `UnitInfo` is valid to fill.
    let units: Vec<(i32, i32, String)> = unsafe {
        assert_eq!(pair.units.getUnitCount(), 6);
        (0..6)
            .map(|i| {
                let mut u: UnitInfo = std::mem::zeroed();
                assert_eq!(pair.units.getUnitInfo(i, &mut u), kResultOk);
                (u.id, u.parentUnitId, wide(&u.name))
            })
            .collect()
    };
    assert_eq!(
        units,
        [
            (kRootUnitId, kNoParentUnitId, "Root".to_owned()),
            (1, kRootUnitId, "Voices".to_owned()),
            (2, 1, "Filter".to_owned()),
            (100, kRootUnitId, "Drums".to_owned()),
            (101, kRootUnitId, "Bank".to_owned()),
            // One no host can place, as its id is the root's.
            (kRootUnitId, kRootUnitId, "Nameless".to_owned())
        ]
    );
    // SAFETY: as above.
    unsafe {
        let mut u: UnitInfo = std::mem::zeroed();
        assert_eq!(pair.units.getUnitInfo(6, &mut u), kInvalidArgument);
        assert_eq!(pair.units.getProgramListCount(), 3);
    }
}

#[test]
fn plain_and_normalized_follow_the_spec() {
    let pair = Pair::new();
    // SAFETY: the controller is live.
    unsafe {
        let c = &pair.controller;
        assert!((c.normalizedParamToPlain(GAIN, 0.25) + 9.0).abs() < 1e-12);
        assert!((c.plainParamToNormalized(GAIN, -9.0) - 0.25).abs() < 1e-12);
        assert!((c.normalizedParamToPlain(MODE, 2.0 / 3.0) - 2.0).abs() < 1e-12);
        assert!((c.normalizedParamToPlain(TONE, 0.0) - 20_000.0).abs() < 1e-9);
        assert!((c.normalizedParamToPlain(TONE, 0.5) - 632.455_532_033_675_9).abs() < 1e-9);
        assert!((c.normalizedParamToPlain(TONE, 1.0) - 20.0).abs() < 1e-9);
        assert!(c.plainParamToNormalized(TONE, 20_000.0).abs() < 1e-12);
        assert!((c.plainParamToNormalized(TONE, 20.0) - 1.0).abs() < 1e-12);
    }
}

#[test]
fn text_round_trips_a_value() {
    let pair = Pair::new();
    let mut string: String128 = [0; 128];
    // SAFETY: the controller is live; the string is writable and NUL-terminated UTF-16.
    unsafe {
        assert_eq!(
            pair.controller
                .getParamStringByValue(GAIN, 0.25, &mut string),
            kResultOk
        );
        assert_eq!(wide(&string), "-9.000");
        let mut back = 0.0;
        assert_eq!(
            pair.controller
                .getParamValueByString(GAIN, string.as_mut_ptr(), &mut back),
            kResultOk
        );
        assert!((back - 0.25).abs() < 1e-12);
        let mut loud: Vec<u16> = "loud\0".encode_utf16().collect();
        assert_eq!(
            pair.controller
                .getParamValueByString(GAIN, loud.as_mut_ptr(), &mut back),
            kResultFalse
        );
        assert_eq!(
            pair.controller.getParamStringByValue(99, 0.5, &mut string),
            kInvalidArgument
        );
    }
}

#[test]
fn a_controller_write_snaps_clamps_and_skips_read_only() {
    let pair = Pair::new();
    // SAFETY: the controller is live.
    unsafe {
        assert_eq!(pair.controller.setParamNormalized(GAIN, 0.25), kResultOk);
        // 0.5 of 0..=3 is 1.5, which rounds to the step 2.
        assert_eq!(pair.controller.setParamNormalized(MODE, 0.5), kResultOk);
        assert_eq!(pair.controller.setParamNormalized(SCRIPT, 7.0), kResultOk);
        assert_eq!(pair.controller.setParamNormalized(METER, 0.7), kResultFalse);
        assert_eq!(
            pair.controller.setParamNormalized(99, 0.7),
            kInvalidArgument
        );
    }
    assert!((normalized(&pair, GAIN) - 0.25).abs() < 1e-12);
    assert!((normalized(&pair, MODE) - 2.0 / 3.0).abs() < 1e-12);
    assert_eq!(normalized(&pair, SCRIPT), 1.0);
    assert_eq!(normalized(&pair, METER), 0.0);
}

#[test]
fn a_block_applies_every_point_of_every_queue_in_order() {
    let pair = Pair::new();
    let result = pair.process(&[
        (GAIN, &[(0, 0.25), (10, 0.75)]),
        (MODE, &[(3, 0.5)]),
        (METER, &[(0, 0.9)]),
        (99, &[(0, 0.9)]),
    ]);
    assert_eq!(result, kResultOk);
    let saved = pair.component_saved();
    // The last point of Gain wins; Mode snaps to the step 2; a read-only and an unknown parameter take nothing.
    assert!((saved.values[0] - 0.75).abs() < 1e-12);
    assert!((saved.values[1] - 2.0 / 3.0).abs() < 1e-12);
    assert_eq!(saved.values[2], 0.0);
    assert_eq!(pair.process(&[]), kResultOk);
}

#[test]
fn a_block_without_data_is_refused() {
    let pair = Pair::new();
    use tutti_vst3_sys::Steinberg::Vst::IAudioProcessorTrait;
    // SAFETY: the processor is live; null data is the case under test.
    let result = unsafe { pair.processor.process(std::ptr::null_mut()) };
    assert_eq!(result, kInvalidArgument);
}

#[test]
fn the_script_gives_mode_a_negative_step_count() {
    let pair = Pair::new();
    assert_eq!(info(&pair, MODE as i32).stepCount, 3);
    // Bit 7, restored the way a host restores a controller from the component's state.
    assert_eq!(
        pair.set_state_on_controller_from_component(&blob(0x80, [0.5; 6])),
        kResultOk
    );
    assert_eq!(info(&pair, MODE as i32).stepCount, -1);
    assert_eq!(info(&pair, SCRIPT as i32).stepCount, 255);
}

#[test]
fn the_script_makes_stepped_conversions_the_identity() {
    let pair = Pair::new();
    let plain = |id: u32, n: f64| {
        // SAFETY: the controller is live.
        unsafe { pair.controller.normalizedParamToPlain(id, n) }
    };
    assert_eq!(plain(MODE, 1.0), 3.0);
    // Bit 11.
    assert_eq!(
        pair.set_state_on_controller_from_component(&blob(0x800, [0.5; 6])),
        kResultOk
    );
    assert_eq!((plain(MODE, 1.0), plain(SCRIPT, 1.0)), (1.0, 1.0));
    assert_eq!(
        plain(GAIN, 1.0),
        0.0,
        "a continuous parameter keeps its map"
    );
    // SAFETY: the controller is live.
    let normalized = unsafe { pair.controller.plainParamToNormalized(MODE, 0.5) };
    assert_eq!(normalized, 0.5);
}
