use std::num::NonZeroU32;
use tutti_events::Timed;

use tutti_buffers::ChannelCount;
use tutti_midi1::{U7, U14};

use tutti_midi1::channel_voice::{Message, NoteNumber};
use tutti_music::{BarNumber, BarPosition, BeatsPerBar, TimeSignature};
use tutti_plugin_types::{
    Event, Expression, NoteId, OutEvent, OutNoteId, Output, ProcessError, ProcessStatus,
    ProcessorCounts, Transport,
};
use tutti_units::{
    Beat, BeatDuration, Bpm, Frame, FrameOffset, LoopRange, Losses, Semitones, Velocity,
};

use super::head::KINDS;
use super::*;

fn key(n: u8) -> NoteNumber {
    NoteNumber::new(n).unwrap()
}

fn velocity(v: f64) -> Velocity {
    Velocity::new(v).unwrap()
}

/// Every kind of event an app can push, each with values its neighbours do not have.
fn events(data: &[u8]) -> Vec<Event<'_>> {
    let id = NoteId::new(7);
    vec![
        Event::NoteOn {
            port: 1,
            channel: 2,
            key: key(60),
            velocity: velocity(0.5),
            id,
        },
        Event::NoteOff {
            port: 3,
            channel: 4,
            key: key(61),
            velocity: velocity(0.25),
            id: None,
        },
        Event::NoteChoke {
            port: 5,
            channel: 6,
            key: key(62),
            id,
        },
        Event::NoteExpression {
            port: 0,
            channel: 1,
            key: key(63),
            id: None,
            expression: Expression::Tuning(Semitones::new(-1.5)),
        },
        Event::NoteExpression {
            port: 0,
            channel: 1,
            key: key(63),
            id,
            expression: Expression::Pressure(Normalized::new(0.75).unwrap()),
        },
        Event::Midi {
            port: 2,
            channel: 9,
            message: Message::ControlChange {
                controller: tutti_midi1::control_change::ControllerNumber::masked(74),
                value: U7::new(100).unwrap(),
            },
        },
        Event::Midi {
            port: 2,
            channel: 9,
            message: Message::PitchBend(U14::new(12_345).unwrap()),
        },
        Event::SysEx { port: 1, data },
    ]
}

#[test]
fn events_read_back_as_written() {
    let data = [0xF0, 0x7E, 0x01, 0xF7];
    let mut buf = [0; 512];
    let mut put = Put::new(&mut buf);
    for (offset, event) in events(&data).iter().enumerate() {
        assert!(put_event(&mut put, u32::try_from(offset).unwrap(), event));
    }
    let len = put.written().unwrap();
    let mut get = Get::new(&buf[..len]);
    for (offset, event) in events(&data).into_iter().enumerate() {
        let read = get_event(&mut get).unwrap();
        assert_eq!((read.offset.get(), read.value), (offset, event));
    }
    assert!(get.rest().is_empty());
}

#[expect(
    clippy::field_reassign_with_default,
    reason = "`Transport` is non-exhaustive"
)]
fn transport() -> Transport {
    let mut at = Transport::default();
    at.playing = true;
    at.loop_range = LoopRange::new(Beat::new(4.0), Beat::new(8.0));
    at.tempo = Bpm::new(97.0);
    at.bar = Some(BarPosition {
        bar: BarNumber::new(-2),
        beat_in_bar: BeatsPerBar::new(3).unwrap(),
        bar_start: Beat::new(12.0),
        fraction: BeatDuration::new(0.5),
        signature: TimeSignature::from_numbers(7, 8).unwrap(),
    });
    at.beat = Some(Beat::new(14.5));
    at.project_time = Some(FrameOffset::new(-64));
    at
}

#[test]
fn a_header_reads_back_as_written() {
    for header in [
        Header {
            flush: false,
            reset: true,
            end_notes: false,
            frames: 512,
            pushed_at: 3,
            mark: 5,
            steady_time: Some(Frame::new(1 << 40)),
            transport: Some(transport()),
        },
        Header {
            flush: true,
            reset: false,
            end_notes: true,
            frames: 0,
            pushed_at: 0,
            mark: 5,
            steady_time: None,
            transport: None,
        },
        Header {
            flush: false,
            reset: false,
            end_notes: true,
            frames: 1,
            pushed_at: u64::MAX,
            mark: 5,
            steady_time: None,
            transport: Some(Transport::default()),
        },
    ] {
        let mut buf = [0; HEAD_ROOM];
        let mut put = Put::new(&mut buf);
        header.put(&mut put);
        let len = put.written().unwrap();
        let mut get = Get::new(&buf[..len]);
        assert_eq!(Header::get(&mut get), Some(header));
        assert!(get.rest().is_empty());
    }
}

#[test]
fn a_reply_s_head_reads_back_as_written() {
    let mut counts = ProcessorCounts::default();
    counts.blocks_lost = Losses::refused(1);
    counts.output_lost = Losses::lost(2);
    counts.input_events_lost = Losses::refused(3);
    counts.input_params_lost = Losses::refused(4);
    counts.notes_untracked = 5;
    counts.notes_as_midi = 6;
    counts.panics = 7;
    counts.ara_reads_refused = 9;
    let long = "é".repeat(100);
    let reason = "process: it failed";
    for kind in KINDS {
        let failure = ProcessError::new(kind, reason).with_source(&long);
        let head = Head {
            failure: Some(failure),
            status: None,
            settled: true,
            mark: 0,
            counts,
            lost: Losses::evicted(8),
        };
        let mut buf = [0; HEAD_ROOM];
        let mut put = Put::new(&mut buf);
        head.put(&mut put);
        let len = put.written().unwrap();
        assert_eq!(Head::get(&mut Get::new(&buf[..len])), Some(head));
    }
}

/// Each of CLAP's four answers reads back, and a byte that is none of them is refused.
#[test]
fn a_status_reads_back_and_an_unknown_one_is_refused() {
    let statuses = [
        None,
        Some(ProcessStatus::Continue),
        Some(ProcessStatus::ContinueIfNotQuiet),
        Some(ProcessStatus::Tail),
        Some(ProcessStatus::Sleep),
    ];
    let mut buf = [0; HEAD_ROOM];
    for status in statuses {
        let head = Head {
            failure: None,
            status,
            settled: true,
            mark: 0,
            counts: ProcessorCounts::default(),
            lost: Losses::ZERO,
        };
        let mut put = Put::new(&mut buf);
        head.put(&mut put);
        let len = put.written().unwrap();
        assert_eq!(Head::get(&mut Get::new(&buf[..len])), Some(head));
    }
    // The status is the byte after the failure's.
    buf[1] = 5;
    assert_eq!(Head::get(&mut Get::new(&buf)), None);
}

#[test]
fn audio_of_either_width_reads_back_and_a_wrong_length_is_refused() {
    fn check<F: Float>() {
        let stereo: [F; 8] = std::array::from_fn(|i| F::from_f32(i as f32 / 8.0));
        let ports = [Planes::new(&stereo, ChannelCount::STEREO).unwrap()];
        let mut buf = [0; 128];
        // Three of the four frames.
        let mut put = Put::new(&mut buf);
        put_audio(&mut put, &ports, 3);
        let len = put.written().unwrap();
        assert_eq!(len, 6 * size_of::<F>());

        let mut read = [F::SILENCE; 6];
        let mut into = [PlanesMut::new(&mut read, ChannelCount::STEREO).unwrap()];
        assert_eq!(get_audio(&buf[..len], &mut into, 3), Some(()));
        assert_eq!(read[..3], stereo[..3]);
        assert_eq!(read[3..], stereo[4..7]);

        let mut into = [PlanesMut::new(&mut read, ChannelCount::STEREO).unwrap()];
        assert_eq!(get_audio(&buf[..len - 1], &mut into, 3), None);
        assert_eq!(get_audio(&buf[..len + 1], &mut into, 3), None);
        // Views too short for the frames asked.
        assert_eq!(get_audio(&buf[..len], &mut into, 4), None);
    }
    check::<f32>();
    check::<f64>();
}

/// The other process wrote the bytes: any prefix, and any one byte changed, reads as a value or as nothing.
#[test]
fn no_bytes_panic_a_read() {
    let data = [1, 2, 3];
    let mut buf = [0; 512];
    let mut put = Put::new(&mut buf);
    Header {
        flush: false,
        reset: false,
        end_notes: true,
        frames: 64,
        pushed_at: 1,
        mark: 5,
        steady_time: None,
        transport: Some(transport()),
    }
    .put(&mut put);
    Head {
        failure: None,
        status: Some(ProcessStatus::Sleep),
        settled: false,
        mark: 0,
        counts: ProcessorCounts::default(),
        lost: Losses::ZERO,
    }
    .put(&mut put);
    for event in events(&data) {
        put_event(&mut put, 1, &event);
    }
    let mut out = Output::new(&tutti_plugin_types::Capacity::default());
    out.push_event(Timed::new(
        Samples::new(1),
        OutEvent::SysEx {
            port: 0,
            data: &data,
        },
    ));
    out.push_event(Timed::new(
        Samples::new(2),
        OutEvent::NoteExpression {
            port: 0,
            channel: Some(1),
            key: None,
            id: None,
            expression: Expression::Vibrato(Normalized::new(0.5).unwrap()),
        },
    ));
    put_output(&mut put, &out);
    let len = put.written().unwrap();

    let read = |bytes: &[u8]| {
        let mut get = Get::new(bytes);
        let _ = Header::get(&mut get)
            .and_then(|_| Head::get(&mut get))
            .map(|_| while get_event(&mut get).is_some() {});
        // And as the other things a list holds.
        let mut get = Get::new(bytes);
        while get_out_event(&mut get).is_some() {}
        let mut get = Get::new(bytes);
        while get_point(&mut get).is_some() {}
        let mut get = Get::new(bytes);
        while get_modulation(&mut get).is_some() {}
    };
    for end in 0..len {
        read(&buf[..end]);
    }
    for at in 0..len {
        for value in [0, 1, 0x7F, 0x80, 0xFF] {
            let mut bytes = buf;
            bytes[at] = value;
            read(&bytes[..len]);
        }
    }
}

/// A full block of the longest records fits the request's and the reply's lengths.
#[test]
fn the_longest_block_fits_its_slots() {
    let mut setup = Setup::new(
        tutti_units::SampleRate::HZ_44100,
        tutti_buffers::MaxBlock::new(Samples::new(32)).unwrap(),
        tutti_plugin_types::Layout::default_for(&tutti_plugin_types::Ports::default()),
    );
    let four = NonZeroU32::new(4).unwrap();
    (setup.capacity.events, setup.capacity.param_changes) = (four, four);
    (setup.capacity.out_events, setup.capacity.out_param_changes) = (four, four);
    let shape = Shape::new::<f64>(&setup);

    let longest = Event::NoteExpression {
        port: u16::MAX,
        channel: u16::MAX,
        key: key(127),
        id: NoteId::new(i32::MAX),
        expression: Expression::Brightness(Normalized::new(1.0).unwrap()),
    };
    let mut buf = vec![0; shape.request_len()];
    let mut put = Put::new(&mut buf);
    Header {
        flush: false,
        reset: true,
        end_notes: false,
        frames: 32,
        pushed_at: 1,
        mark: 5,
        steady_time: Some(Frame::new(u64::MAX)),
        transport: Some(transport()),
    }
    .put(&mut put);
    for _ in 0..4 {
        put.count(4);
    }
    for _ in 0..4 {
        put_value(&mut put, ParamId::new(1), Normalized::new(1.0).unwrap(), 4);
        put_point(
            &mut put,
            Samples::ZERO,
            ParamChange {
                id: ParamId::new(1),
                value: Normalized::new(1.0).unwrap(),
            },
        );
        assert!(put_event(&mut put, 0, &longest));
    }
    put.bytes(&vec![0; MAX_SYSEX_BYTES]);
    put.bytes(&vec![0; shape.audio_len(&shape.inputs, 32)]);
    assert!(put.written().is_some());
}

/// What a plugin writes reads back as written, a note expression with any part of its note left out; a SysEx record
/// cut short is no event.
#[test]
fn out_events_read_back_as_written() {
    let data = [0xF0, 0x7E, 0x01, 0xF7];
    let expression = |channel, key, id| OutEvent::NoteExpression {
        port: 2,
        channel,
        key,
        id,
        expression: Expression::Tuning(Semitones::new(-1.5)),
    };
    let events = [
        expression(Some(3), Some(key(60)), OutNoteId::new(-1000)),
        expression(None, Some(key(0)), None),
        expression(Some(0), None, OutNoteId::new(7)),
        expression(None, None, None),
        OutEvent::SysEx {
            port: 1,
            data: &data,
        },
    ];
    let mut out = Output::new(&tutti_plugin_types::Capacity::default());
    for (offset, event) in events.into_iter().enumerate() {
        out.push_event(Timed::new(Samples::new(offset), event));
    }
    let mut buf = [0; 512];
    let mut put = Put::new(&mut buf);
    put_output(&mut put, &out);
    let len = put.written().unwrap();
    let mut get = Get::new(&buf[..len]);
    assert_eq!(get.count(), Some(events.len()));
    for (offset, event) in events.into_iter().enumerate() {
        let read = get_out_event(&mut get).expect("an event");
        assert_eq!((read.offset.get(), read.value), (offset, event));
    }

    // The SysEx record is the last one: without its last byte, and without the param list's count, it is refused.
    let mut get = Get::new(&buf[..len - 5]);
    let _ = get.count();
    for _ in 0..events.len() - 1 {
        get_out_event(&mut get).expect("an event");
    }
    assert_eq!(get_out_event(&mut get), None);
}
