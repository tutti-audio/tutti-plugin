use tutti_shared_plugin::transcript::{self, Kind, Saved};
use tutti_vst3_sys::Steinberg::Vst::{IAudioProcessorTrait, IComponentTrait, kInfiniteTail};
use tutti_vst3_sys::Steinberg::{kResultFalse, kResultOk};

use super::host::Pair;

/// A state with this script word and these normalized values, no records.
pub(crate) fn blob(word: u32, values: [f64; 6]) -> Vec<u8> {
    transcript::encode(&Saved {
        word,
        values,
        ..Saved::default()
    })
}

fn latency_and_tail(pair: &Pair) -> (u32, u32) {
    // SAFETY: the processor is live.
    unsafe {
        (
            pair.processor.getLatencySamples(),
            pair.processor.getTailSamples(),
        )
    }
}

#[test]
fn a_saved_state_restores_in_a_second_component_with_the_same_script_and_values() {
    let first = Pair::new();
    // Script word: mode 1 (Delay), tail 1 (infinite): 1 | 1 << 4.
    assert_eq!(
        first.set_component_state(&blob(0x11, [0.25, 2.0 / 3.0, 0.0, 0.5, 0.0, 0.75])),
        kResultOk
    );
    let saved = first.component_saved();
    let second = Pair::new();
    assert_eq!(
        second.set_component_state(&first.component_bytes()),
        kResultOk
    );
    let again = second.component_saved();
    assert_eq!((again.word, again.values), (saved.word, saved.values));
    assert_eq!(saved.word, 0x11);
    assert_eq!(saved.values, [0.25, 2.0 / 3.0, 0.0, 0.5, 0.0, 0.75]);
}

#[test]
fn the_script_word_sets_the_latency_and_the_tail_the_processor_reports() {
    let pair = Pair::new();
    assert_eq!(latency_and_tail(&pair), (0, 8191));
    // mode Delay, tail infinite: VST 3's marker is `kInfiniteTail`, not CLAP's.
    assert_eq!(pair.set_component_state(&blob(0x11, [0.5; 6])), kResultOk);
    assert_eq!(latency_and_tail(&pair), (137, kInfiniteTail));
    // mode Tag, tail 61 s at 48 kHz.
    assert_eq!(pair.set_component_state(&blob(0x20, [0.5; 6])), kResultOk);
    assert_eq!(latency_and_tail(&pair), (0, 61 * 48_000));
}

#[test]
fn a_script_that_refuses_activation_makes_set_active_fail() {
    let pair = Pair::new();
    // SAFETY: the component is live.
    unsafe {
        assert_eq!(pair.component.setActive(1), kResultOk);
        assert_eq!(pair.set_component_state(&blob(0x40, [0.5; 6])), kResultOk);
        assert_eq!(pair.component.setActive(1), kResultFalse);
        assert_eq!(pair.component.setActive(0), kResultOk);
    }
}

#[test]
fn a_script_that_refuses_deactivation_makes_set_active_false_fail_and_is_recorded_all_the_same() {
    let pair = Pair::new();
    // SAFETY: the component is live.
    unsafe {
        assert_eq!(pair.component.setActive(1), kResultOk);
        // Bit 13.
        assert_eq!(pair.set_component_state(&blob(0x2000, [0.5; 6])), kResultOk);
        assert_eq!(pair.component.setActive(0), kResultFalse);
    }
    assert_eq!(pair.component_saved().of(Kind::Deactivate).count(), 1);
}

#[test]
fn a_script_that_does_not_take_64_bit_samples_answers_so_to_can_process_sample_size() {
    let pair = Pair::new();
    let can = |size: i32| {
        // SAFETY: the processor is live.
        unsafe { pair.processor.canProcessSampleSize(size) }
    };
    assert_eq!((can(0), can(1)), (kResultOk, kResultOk));
    // Bit 12.
    assert_eq!(pair.set_component_state(&blob(0x1000, [0.5; 6])), kResultOk);
    assert_eq!((can(0), can(1)), (kResultOk, kResultFalse));
}

#[test]
fn an_unknown_script_word_or_a_malformed_blob_is_refused_and_changes_nothing() {
    let pair = Pair::new();
    assert_eq!(pair.set_component_state(&blob(0x01, [0.25; 6])), kResultOk);
    // Mode 6, tail 3 and reserved bit 29 are each unknown.
    for word in [0x06, 0x30, 0x8000_0000, u32::MAX] {
        assert_eq!(
            pair.set_component_state(&blob(word, [0.75; 6])),
            kResultFalse,
            "word {word:#x}"
        );
    }
    let good = blob(0, [0.5; 6]);
    assert_eq!(pair.set_component_state(&[]), kResultFalse);
    assert_eq!(
        pair.set_component_state(&good[..good.len() - 1]),
        kResultFalse
    );
    let mut trailing = good.clone();
    trailing.push(0);
    assert_eq!(pair.set_component_state(&trailing), kResultFalse);
    assert_eq!(
        pair.set_component_state(&blob(0, [f64::NAN; 6])),
        kResultFalse
    );
    let saved = pair.component_saved();
    assert_eq!((saved.word, saved.values[0]), (0x01, 0.25));
    // A null stream is refused too.
    // SAFETY: the component is live; a null stream is the case under test.
    let result = unsafe { pair.component.setState(std::ptr::null_mut()) };
    assert_eq!(result, kResultFalse);
    assert_eq!(pair.set_component_state(&good), kResultOk);
}

#[test]
fn the_controller_takes_the_component_state_and_its_own_state() {
    let pair = Pair::new();
    let from_component = blob(0x01, [0.25, 2.0 / 3.0, 0.0, 0.5, 0.0, 0.75]);
    assert_eq!(
        pair.set_state_on_controller_from_component(&from_component),
        kResultOk
    );
    // SAFETY: the controller is live.
    unsafe {
        use tutti_vst3_sys::Steinberg::Vst::IEditControllerTrait;
        assert_eq!(pair.controller.getParamNormalized(0), 0.25);
        assert_eq!(pair.controller.getParamNormalized(5), 0.75);
    }
    let second = Pair::new();
    assert_eq!(
        second.set_controller_state(&pair.controller_bytes()),
        kResultOk
    );
    let saved = second.controller_saved();
    assert_eq!(
        (saved.word, saved.values),
        (0x01, [0.25, 2.0 / 3.0, 0.0, 0.5, 0.0, 0.75])
    );
    assert_eq!(second.set_controller_state(&[1, 2, 3]), kResultFalse);
    assert_eq!(
        second.set_state_on_controller_from_component(&[]),
        kResultFalse
    );
}

#[test]
fn a_read_through_a_stream_that_gives_a_few_bytes_at_a_time_gets_the_whole_state() {
    // `MemStream` hands out 7 bytes a read; the state is longer than that.
    let bytes = blob(0x02, [0.1; 6]);
    assert!(bytes.len() > 7 * 4);
    let pair = Pair::new();
    assert_eq!(pair.set_component_state(&bytes), kResultOk);
    assert_eq!(pair.component_saved().word, 0x02);
}
