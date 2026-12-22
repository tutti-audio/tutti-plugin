use tutti_shared_plugin::transcript::Kind;
use tutti_vst3_sys::Steinberg::Vst::BusDirections_::{kInput, kOutput};
use tutti_vst3_sys::Steinberg::Vst::BusInfo_::BusFlags_::kDefaultActive;
use tutti_vst3_sys::Steinberg::Vst::BusTypes_::{kAux, kMain};
use tutti_vst3_sys::Steinberg::Vst::MediaTypes_::{kAudio, kEvent};
use tutti_vst3_sys::Steinberg::Vst::SpeakerArr::{kMono, kStereo};
use tutti_vst3_sys::Steinberg::Vst::{
    BusInfo, IAudioProcessorTrait, IComponentTrait, SpeakerArrangement,
};
use tutti_vst3_sys::Steinberg::{kInvalidArgument, kResultFalse, kResultOk};

use super::host::{Pair, wide};
use super::state::blob;

const IN: i32 = kInput as i32;
const OUT: i32 = kOutput as i32;
const AUDIO: i32 = kAudio as i32;
const EVENT: i32 = kEvent as i32;

fn info(pair: &Pair, media: i32, dir: i32, index: i32) -> Option<(String, i32, u32, u32)> {
    // SAFETY: a zeroed `BusInfo` is integers and arrays, valid to fill.
    let mut info: BusInfo = unsafe { std::mem::zeroed() };
    // SAFETY: the component is live and `info` is writable.
    let result = unsafe { pair.component.getBusInfo(media, dir, index, &mut info) };
    (result == kResultOk).then(|| {
        assert_eq!((info.mediaType, info.direction), (media, dir));
        (
            wide(&info.name),
            info.channelCount,
            info.busType as u32,
            info.flags,
        )
    })
}

#[test]
fn the_buses_are_main_stereo_in_and_out_an_aux_mono_in_and_a_16_channel_event_bus_each_way() {
    let pair = Pair::new();
    // SAFETY: the component is live.
    unsafe {
        assert_eq!(pair.component.getBusCount(AUDIO, IN), 2);
        assert_eq!(pair.component.getBusCount(AUDIO, OUT), 1);
        assert_eq!(pair.component.getBusCount(EVENT, IN), 1);
        assert_eq!(pair.component.getBusCount(EVENT, OUT), 1);
        assert_eq!(pair.component.getBusCount(7, IN), 0);
    }
    let active = kDefaultActive as u32;
    assert_eq!(
        info(&pair, AUDIO, IN, 0),
        Some(("Main in".into(), 2, kMain as u32, active))
    );
    // The aux input is not default-active: its flags are empty.
    assert_eq!(
        info(&pair, AUDIO, IN, 1),
        Some(("Aux in".into(), 1, kAux as u32, 0))
    );
    assert_eq!(
        info(&pair, AUDIO, OUT, 0),
        Some(("Main out".into(), 2, kMain as u32, active))
    );
    assert_eq!(info(&pair, AUDIO, OUT, 1), None);
    assert_eq!(
        info(&pair, EVENT, IN, 0),
        Some(("Notes in".into(), 16, kMain as u32, active))
    );
    assert_eq!(
        info(&pair, EVENT, OUT, 0),
        Some(("Notes out".into(), 16, kMain as u32, active))
    );
    assert_eq!(info(&pair, EVENT, IN, 1), None);
}

#[test]
fn the_speaker_arrangements_are_the_spec_and_nothing_else_is_accepted() {
    let pair = Pair::new();
    let mut arr: SpeakerArrangement = 0;
    // SAFETY: the processor is live and every pointer names live slots.
    unsafe {
        assert_eq!(pair.processor.getBusArrangement(IN, 0, &mut arr), kResultOk);
        assert_eq!(arr, kStereo);
        assert_eq!(pair.processor.getBusArrangement(IN, 1, &mut arr), kResultOk);
        assert_eq!(arr, kMono);
        assert_eq!(
            pair.processor.getBusArrangement(OUT, 0, &mut arr),
            kResultOk
        );
        assert_eq!(arr, kStereo);
        assert_eq!(
            pair.processor.getBusArrangement(OUT, 1, &mut arr),
            kInvalidArgument
        );
        let (mut ins, mut outs) = ([kStereo, kMono], [kStereo]);
        assert_eq!(
            pair.processor
                .setBusArrangements(ins.as_mut_ptr(), 2, outs.as_mut_ptr(), 1),
            kResultOk
        );
        ins[1] = kStereo;
        assert_eq!(
            pair.processor
                .setBusArrangements(ins.as_mut_ptr(), 2, outs.as_mut_ptr(), 1),
            kResultFalse
        );
        let mut one = [kStereo];
        assert_eq!(
            pair.processor
                .setBusArrangements(one.as_mut_ptr(), 1, outs.as_mut_ptr(), 1),
            kResultFalse
        );
    }
}

#[test]
fn a_main_bus_takes_mono_and_reports_it_and_the_whole_list_is_recorded() {
    let pair = Pair::new();
    let mut arr: SpeakerArrangement = 0;
    let (mut ins, mut outs) = ([kMono, kMono], [kMono]);
    // SAFETY: the processor is live and every pointer names live slots.
    unsafe {
        assert_eq!(
            pair.processor
                .setBusArrangements(ins.as_mut_ptr(), 2, outs.as_mut_ptr(), 1),
            kResultOk
        );
        for (dir, index) in [(IN, 0), (OUT, 0)] {
            assert_eq!(
                pair.processor.getBusArrangement(dir, index, &mut arr),
                kResultOk
            );
            assert_eq!(arr, kMono);
        }
    }
    assert_eq!(info(&pair, AUDIO, IN, 0).map(|i| i.1), Some(1));
    let asked: Vec<(u32, f64)> = pair
        .component_saved()
        .of(Kind::Layout)
        .map(|r| (r.id, r.value))
        .collect();
    assert_eq!(asked, [(0, 1.0), (1, 1.0), (65536, 1.0)]);
}

#[test]
fn the_script_empties_the_aux_bus_alone_and_the_request_records_what_was_sent() {
    let pair = Pair::new();
    // Bit 17.
    assert_eq!(
        pair.set_component_state(&blob(0x2_0000, [0.5; 6])),
        kResultOk
    );
    let mut arr: SpeakerArrangement = 0;
    let (mut ins, mut outs) = ([kMono, 0], [kStereo]);
    // SAFETY: the processor is live and every pointer names live slots.
    unsafe {
        assert_eq!(pair.processor.getBusArrangement(IN, 1, &mut arr), kResultOk);
        assert_eq!(arr, 0);
        assert_eq!(pair.processor.getBusArrangement(IN, 0, &mut arr), kResultOk);
        assert_eq!(arr, kStereo);
        // The arrangement the aux bus has now, empty, is taken; one it does not have is not.
        let mut filled = [kMono, kMono];
        assert_eq!(
            pair.processor
                .setBusArrangements(filled.as_mut_ptr(), 2, outs.as_mut_ptr(), 1),
            kResultFalse
        );
        assert_eq!(
            pair.processor
                .setBusArrangements(ins.as_mut_ptr(), 2, outs.as_mut_ptr(), 1),
            kResultOk
        );
    }
    assert_eq!(info(&pair, AUDIO, IN, 1).map(|i| i.1), Some(0));
    assert_eq!(info(&pair, AUDIO, IN, 0).map(|i| i.1), Some(1));
    let asked: Vec<f64> = pair
        .component_saved()
        .of(Kind::Layout)
        .map(|r| r.value)
        .collect();
    assert_eq!(asked, [1.0, 1.0, 2.0, 1.0, 0.0, 2.0]);
}

#[test]
fn a_script_refuses_or_ignores_a_layout() {
    // Bit 14 refuses; bit 15 says yes and keeps what it has.
    for (word, answer) in [(0x4000, kResultFalse), (0x8000, kResultOk)] {
        let pair = Pair::new();
        assert_eq!(pair.set_component_state(&blob(word, [0.5; 6])), kResultOk);
        let (mut ins, mut outs) = ([kMono, kMono], [kMono]);
        let mut arr: SpeakerArrangement = 0;
        // SAFETY: the processor is live and every pointer names live slots.
        unsafe {
            assert_eq!(
                pair.processor
                    .setBusArrangements(ins.as_mut_ptr(), 2, outs.as_mut_ptr(), 1),
                answer
            );
            assert_eq!(pair.processor.getBusArrangement(IN, 0, &mut arr), kResultOk);
        }
        assert_eq!(arr, kStereo, "{word:#x}");
    }
}

#[test]
fn switching_a_bus_records_an_audio_port_and_refuses_a_missing_bus() {
    let pair = Pair::new();
    // SAFETY: the component is live.
    unsafe {
        assert_eq!(pair.component.activateBus(AUDIO, IN, 1, 1), kResultOk);
        assert_eq!(pair.component.activateBus(AUDIO, OUT, 0, 0), kResultOk);
        assert_eq!(pair.component.activateBus(EVENT, IN, 0, 1), kResultOk);
        assert_eq!(
            pair.component.activateBus(AUDIO, IN, 2, 1),
            kInvalidArgument
        );
        assert_eq!(pair.component.activateBus(AUDIO, 5, 0, 1), kInvalidArgument);
    }
    let seen: Vec<(u32, f64)> = pair
        .component_saved()
        .of(Kind::PortActive)
        .map(|r| (r.id, r.value))
        .collect();
    // The output port's id carries 65536; the event bus is not an audio port.
    assert_eq!(seen, [(1, 1.0), (65536, 0.0)]);
}

#[test]
fn switching_an_event_bus_records_an_event_bus_and_refuses_a_missing_one() {
    let pair = Pair::new();
    // SAFETY: the component is live.
    unsafe {
        assert_eq!(pair.component.activateBus(EVENT, IN, 0, 1), kResultOk);
        assert_eq!(pair.component.activateBus(EVENT, OUT, 0, 0), kResultOk);
        assert_eq!(pair.component.activateBus(AUDIO, IN, 0, 1), kResultOk);
        assert_eq!(
            pair.component.activateBus(EVENT, IN, 1, 1),
            kInvalidArgument
        );
    }
    let saved = pair.component_saved();
    let seen: Vec<(u32, f64)> = saved
        .of(Kind::EventBusActive)
        .map(|r| (r.id, r.value))
        .collect();
    // The output bus's id carries 65536; an audio bus is not an event bus.
    assert_eq!(seen, [(0, 1.0), (65536, 0.0)]);
    assert_eq!(saved.of(Kind::PortActive).count(), 1);
}

#[test]
fn the_script_makes_the_aux_input_odd_or_unreadable_and_no_other_bus() {
    let pair = Pair::new();
    // Bit 8: three channels, and the speakers Lcs, Rcs and Bfl (bits 26, 27 and 28).
    let odd = blob(0x100, [0.5; 6]);
    assert_eq!(pair.set_component_state(&odd), kResultOk);
    assert_eq!(
        info(&pair, AUDIO, IN, 1),
        Some(("Aux in".into(), 3, kAux as u32, 0))
    );
    let mut arr: SpeakerArrangement = 0;
    // SAFETY: the processor is live and `arr` is writable.
    unsafe {
        assert_eq!(pair.processor.getBusArrangement(IN, 1, &mut arr), kResultOk);
        assert_eq!(arr, 0b111 << 26);
        assert_eq!(pair.processor.getBusArrangement(IN, 0, &mut arr), kResultOk);
        assert_eq!(arr, kStereo);
    }
    // Bit 9: the aux input's bus info is refused; the main input is not.
    assert_eq!(pair.set_component_state(&blob(0x200, [0.5; 6])), kResultOk);
    assert_eq!(info(&pair, AUDIO, IN, 1), None);
    assert!(info(&pair, AUDIO, IN, 0).is_some());
}
