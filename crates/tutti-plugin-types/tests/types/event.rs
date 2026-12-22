use tutti_events::{Events, EventsError, Timed};
use tutti_midi1::channel_voice::NoteNumber;
use tutti_plugin_types::{Event, ParamChange, ParamModulation, Transport};
use tutti_units::{Samples, Velocity};

// The values that cross to another process are `Copy` and of a fixed size (`SysEx` alone borrows).
const fn copy<T: Copy>() {}
const _: () = {
    copy::<Event<'static>>();
    copy::<ParamChange>();
    copy::<ParamModulation>();
    copy::<Transport>();
    copy::<Timed<Event<'static>>>();
    copy::<Timed<ParamChange>>();
    copy::<Timed<ParamModulation>>();
    copy::<Timed<Transport>>();
};

#[cfg(target_pointer_width = "64")]
const _: () = {
    // The largest variant, `NoteExpression`: tag 1, key 1, port 2, channel 2, 2 of padding, `Option<NoteId>` 8
    // (i32 and its tag) and `Expression` 16 (tag and f64).
    assert!(size_of::<Event<'static>>() == 32);
    // `ParamId` 4, 4 of padding, `Normalized` 8.
    assert!(size_of::<ParamChange>() == 16);
    // `ParamId` 4, 4 of padding, `Bipolar` 8.
    assert!(size_of::<ParamModulation>() == 16);
    // `loop_range` 24 (tag, two f64), `tempo`, `beat` and `project_time` 16 each (tag and 8), `bar` 48
    // (tag 8, three of 8, the beat 4 and the signature 8, 4 of padding), the two flags 2, and 6 of padding.
    assert!(size_of::<Transport>() == 128);
    // Each plus the 8 of the offset.
    assert!(size_of::<Timed<Event<'static>>>() == 40);
    assert!(size_of::<Timed<ParamChange>>() == 24);
    assert!(size_of::<Timed<Transport>>() == 136);
};

fn note_on(offset: usize) -> Timed<Event<'static>> {
    Timed::new(
        Samples::new(offset),
        Event::NoteOn {
            port: 0,
            channel: 0,
            key: NoteNumber::new(60).unwrap(),
            velocity: Velocity::MAX,
            id: None,
        },
    )
}

#[test]
fn a_block_of_events_is_sorted_by_offset() {
    let frames = Samples::new(64);
    assert!(Events::new(&[note_on(3), note_on(3), note_on(9)], frames).is_ok());
    assert_eq!(
        Events::new(&[note_on(9), note_on(3)], frames),
        Err(EventsError::Unsorted { index: 1 })
    );
}
