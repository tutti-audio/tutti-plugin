use tutti_vst3_sys::Steinberg::Vst::IAudioProcessorTrait;
use tutti_vst3_sys::Steinberg::{kInvalidArgument, kResultOk};

use super::host::Pair;

const GAIN: u32 = 0;
const MODE: u32 = 1;
const METER: u32 = 2;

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
    // SAFETY: the processor is live; null data is the case under test.
    let result = unsafe { pair.processor.process(std::ptr::null_mut()) };
    assert_eq!(result, kInvalidArgument);
}
