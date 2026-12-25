use std::num::NonZeroU32;
use tutti_events::Timed;

use tutti_plugin_types::{Capacity, OutEvent, Output, ParamChange, ParamId};
use tutti_units::{Losses, Normalized, Samples, Velocity};

fn capacity() -> Capacity {
    let two = NonZeroU32::new(2).unwrap();
    Capacity {
        out_events: two,
        out_param_changes: two,
        ..Capacity::default()
    }
}

fn note(key: u8) -> OutEvent<'static> {
    OutEvent::NoteOn {
        port: 0,
        channel: 0,
        key: tutti_midi1::channel_voice::NoteNumber::new(key).unwrap(),
        velocity: Velocity::new(0.5).unwrap(),
        id: None,
    }
}

fn change(id: u32) -> ParamChange {
    ParamChange {
        id: ParamId::new(id),
        value: Normalized::new(0.5).unwrap(),
    }
}

/// The lists keep the room `new` gave them: what does not fit is counted, and filling them again moves nothing.
#[test]
fn an_output_holds_its_capacity_and_counts_the_rest() {
    let mut out = Output::new(&capacity());
    let fill = |out: &mut Output| {
        out.clear();
        out.push_event(Timed::new(Samples::ZERO, sysex(&[0xF0, 0xF7])));
        for n in 0..2 {
            out.push_event(Timed::new(Samples::ZERO, note(60 + n)));
        }
        for n in 0..3 {
            out.push_param(Timed::new(Samples::ZERO, change(n)));
        }
        (bytes(out)[0].as_ptr(), out.params().as_ptr())
    };
    let first = fill(&mut out);
    assert_eq!((out.events().len(), out.params().len()), (2, 2));
    assert_eq!(out.losses(), Losses::lost(2));
    assert_eq!(fill(&mut out), first);
    assert_eq!(out.losses(), Losses::lost(4), "cumulative over a clear");
    out.add_lost(Losses::late(3));
    assert_eq!(out.losses(), Losses::lost(4) + Losses::late(3));
    out.clear();
    assert!(out.events().len() == 0 && out.params().is_empty());
}

#[test]
fn sorted_params_are_in_offset_then_id_order() {
    let mut out = Output::new(&capacity());
    out.push_param(Timed::new(Samples::new(8), change(1)));
    out.push_param(Timed::new(Samples::new(2), change(2)));
    out.sort_params();
    let order: Vec<_> = out
        .params()
        .iter()
        .map(|c| (c.offset, c.value.id.get()))
        .collect();
    assert_eq!(order, [(Samples::new(2), 2), (Samples::new(8), 1)]);
}

fn sysex(data: &[u8]) -> OutEvent<'_> {
    OutEvent::SysEx { port: 0, data }
}

/// The bytes of each SysEx message of the output.
fn bytes(out: &Output) -> Vec<&[u8]> {
    out.events()
        .filter_map(|event| match event.value {
            OutEvent::SysEx { data, .. } => Some(data),
            _ => None,
        })
        .collect()
}

/// A message is kept whole or not at all: one that does not fit what is left is counted and takes no room, so a shorter
/// one after it is kept, and the room is free again after a clear.
#[test]
fn a_sysex_message_that_does_not_fit_whole_is_dropped() {
    let mut out = Output::new(&Capacity {
        out_sysex_bytes: NonZeroU32::new(7).unwrap(),
        ..Capacity::default()
    });
    let (first, long, last) = ([0xF0, 1, 0xF7], [0xF0, 2, 2, 2, 0xF7], [0xF0, 3, 3, 0xF7]);
    for data in [&first[..], &long, &last] {
        out.push_event(Timed::new(Samples::ZERO, sysex(data)));
    }
    assert_eq!(bytes(&out), [&first[..], &last]);
    assert_eq!(out.events().len(), 2);
    assert_eq!(out.losses(), Losses::lost(1));
    out.clear();
    out.push_event(Timed::new(Samples::ZERO, sysex(&long)));
    assert_eq!(bytes(&out), [&long[..]]);
    assert_eq!(out.losses(), Losses::lost(1));
}

/// The events are read from either end.
#[test]
fn events_read_backwards() {
    let mut out = Output::new(&Capacity::default());
    out.push_event(Timed::new(Samples::ZERO, note(60)));
    out.push_event(Timed::new(Samples::new(1), sysex(&[0xF0, 0xF7])));
    let back: Vec<_> = out.events().rev().map(|e| e.value).collect();
    assert_eq!(back, [sysex(&[0xF0, 0xF7]), note(60)]);
}
