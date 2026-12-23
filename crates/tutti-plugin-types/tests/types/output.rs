use std::num::NonZeroU32;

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

fn note(key: u8) -> OutEvent {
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
        for n in 0..3 {
            out.push_event(Samples::ZERO, note(60 + n));
            out.push_param(Samples::ZERO, change(u32::from(n)));
        }
        (out.events().as_ptr(), out.params().as_ptr())
    };
    let first = fill(&mut out);
    assert_eq!((out.events().len(), out.params().len()), (2, 2));
    assert_eq!(out.lost(), Losses::lost(2));
    assert_eq!(fill(&mut out), first);
    assert_eq!(out.lost(), Losses::lost(4), "cumulative over a clear");
    out.add_lost(Losses::late(3));
    assert_eq!(out.lost(), Losses::lost(4) + Losses::late(3));
    out.clear();
    assert!(out.events().is_empty() && out.params().is_empty());
}

#[test]
fn sorted_params_are_in_offset_then_id_order() {
    let mut out = Output::new(&capacity());
    out.push_param(Samples::new(8), change(1));
    out.push_param(Samples::new(2), change(2));
    out.sort_params();
    let order: Vec<_> = out
        .params()
        .iter()
        .map(|c| (c.offset, c.value.id.get()))
        .collect();
    assert_eq!(order, [(Samples::new(2), 2), (Samples::new(8), 1)]);
}
