use tutti_events::{Events, EventsError, Timed};
use tutti_midi1::U7;
use tutti_midi1::channel_voice::{Message, NoteNumber};
use tutti_plugin_types::{
    Event, Expression, NoteId, OutEvent, OutNoteId, ParamChange, ParamModulation, Transport,
    TryFromOutEventError,
};
use tutti_units::{Normalized, Samples, Velocity};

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

#[test]
fn what_a_plugin_sends_is_the_same_event_for_the_next_one() {
    let key = NoteNumber::new(61).unwrap();
    let velocity = Velocity::new(0.25).unwrap();
    let (port, channel) = (2, 3);
    let (id, mine) = (OutNoteId::new(9), NoteId::new(9));
    let expression = Expression::Brightness(Normalized::new(0.5).unwrap());
    let message = Message::ChannelPressure(U7::MAX);
    let data: &[u8] = &[0xF0, 0x7E, 0xF7];
    let cases = [
        (
            OutEvent::NoteOn {
                port,
                channel,
                key,
                velocity,
                id,
            },
            Event::NoteOn {
                port,
                channel,
                key,
                velocity,
                id: mine,
            },
        ),
        (
            OutEvent::NoteOff {
                port,
                channel,
                key,
                velocity,
                id: None,
            },
            Event::NoteOff {
                port,
                channel,
                key,
                velocity,
                id: None,
            },
        ),
        (
            OutEvent::NoteExpression {
                port,
                channel: Some(channel),
                key: Some(key),
                id,
                expression,
            },
            Event::NoteExpression {
                port,
                channel,
                key,
                id: mine,
                expression,
            },
        ),
        (
            OutEvent::Midi {
                port,
                channel,
                message,
            },
            Event::Midi {
                port,
                channel,
                message,
            },
        ),
        (OutEvent::SysEx { port, data }, Event::SysEx { port, data }),
    ];
    for (sent, event) in cases {
        assert_eq!(Event::try_from(sent), Ok(event));
    }
}

#[test]
fn what_has_no_counterpart_is_refused_and_not_dropped() {
    let key = NoteNumber::new(61).unwrap();
    let made_up = OutNoteId::new(-7).unwrap();
    let note = OutEvent::NoteOn {
        port: 0,
        channel: 0,
        key,
        velocity: Velocity::new(1.0).unwrap(),
        id: Some(made_up),
    };
    assert_eq!(
        Event::try_from(note),
        Err(TryFromOutEventError::NegativeNoteId(made_up))
    );
    let expression = |channel, key| OutEvent::NoteExpression {
        port: 0,
        channel,
        key,
        id: None,
        expression: Expression::Pressure(Normalized::new(1.0).unwrap()),
    };
    assert_eq!(
        Event::try_from(expression(None, Some(key))),
        Err(TryFromOutEventError::NoChannel)
    );
    assert_eq!(
        Event::try_from(expression(Some(0), None)),
        Err(TryFromOutEventError::NoKey)
    );
}

/// A processor takes no note as a MIDI message, so each becomes a note: a Note On of velocity 0 is a Note Off
/// (MIDI 1.0), released at the velocity M2-104 D.3.1 gives it, and the other velocities are sevenths of 127.
#[test]
fn a_note_sent_as_midi_is_a_note_for_the_next_one() {
    let note = NoteNumber::new(61).unwrap();
    let (port, channel) = (2, 3);
    let u7 = |raw| U7::new(raw).unwrap();
    let velocity = |raw| Velocity::new(raw).unwrap();
    let on = |velocity| Event::NoteOn {
        port,
        channel,
        key: note,
        velocity,
        id: None,
    };
    let off = |velocity| Event::NoteOff {
        port,
        channel,
        key: note,
        velocity,
        id: None,
    };
    let cases = [
        (Message::note_on(note, u7(100)), on(velocity(100.0 / 127.0))),
        (Message::note_on(note, u7(1)), on(velocity(1.0 / 127.0))),
        (Message::note_on(note, u7(0)), off(velocity(0.5))),
        (Message::note_off(note, u7(127)), off(velocity(1.0))),
        (Message::note_off(note, u7(0)), off(velocity(0.0))),
    ];
    for (message, event) in cases {
        let sent = OutEvent::Midi {
            port,
            channel,
            message,
        };
        assert_eq!(Event::try_from(sent), Ok(event), "{message:?}");
    }
}
