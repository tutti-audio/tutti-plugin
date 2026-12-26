//! VST 3's input lists: the block's events, and each parameter's values and changes as one queue of
//! points.
//!
//! The SDK reads a queue's points as a line from one to the next, starting from the value the
//! parameter had (`ivstparameterchanges.h`), and a jump is two points. A change here is a step, so
//! it is written as the value before it one sample earlier and then the new value, unless a point
//! is already there or it is at offset 0. Two changes of a parameter at one offset are one point,
//! the last, as the SDK's `ParameterValueQueue::addPoint` keeps them.

use tutti_buffers::MaxBlock;
use tutti_midi1::channel_voice::Message;
use tutti_param::ParamId;
use tutti_plugin_types::Expression;
use tutti_units::{Normalized, RoundFrom, Samples};
use tutti_vst3::tutti_events::Timed;
use tutti_vst3::{
    BusChannel, DataKind, Event, EventBody, NoteId, NoteOff, NoteOn, ParamPoint, ParamQueue,
    PolyPressure,
};

use crate::input::BlockInput;
use crate::note_table::{BlockEvent, Note};
use crate::vst3::expression;

/// Fills `list`, which has room for every event of a block, with the events of the block `input`.
pub(crate) fn events<'a>(input: &'a BlockInput, list: &mut Vec<Timed<Event<'a>>>) {
    list.clear();
    for timed in input.events() {
        if list.len() < list.capacity()
            && let Some(value) = event(&timed.value, input)
        {
            list.push(Timed {
                offset: timed.offset,
                value,
            });
        }
    }
}

/// An event of the block `input` as VST 3 says it; `None` for one the push refuses.
fn event<'a>(event: &BlockEvent, input: &'a BlockInput) -> Option<Event<'a>> {
    let (port, body) = match *event {
        BlockEvent::Note(note) => (note.port, note_body(&note)),
        BlockEvent::Expression {
            port,
            channel,
            key,
            id,
            expression,
        } => {
            let id = id.and_then(|id| NoteId::new(id.get()));
            let body = if let Expression::Pressure(pressure) = expression {
                let mut pressure = PolyPressure::new(BusChannel::new(channel), key, pressure);
                pressure.note_id = id;
                EventBody::PolyPressure(pressure)
            } else {
                EventBody::NoteExpression(expression::note_expression(id, expression)?)
            };
            (port, body)
        }
        BlockEvent::Midi {
            port,
            channel,
            message: Message::PolyphonicKeyPressure { note, pressure },
        } => {
            let pressure = Normalized::round_from(pressure);
            let pressure = PolyPressure::new(BusChannel::new(channel), note, pressure);
            (port, EventBody::PolyPressure(pressure))
        }
        // The push refuses every other channel message, and a choke, which VST 3 has not.
        BlockEvent::Midi { .. } | BlockEvent::Choke { .. } => return None,
        BlockEvent::SysEx { port, start, len } => {
            let body = EventBody::Data {
                kind: DataKind::SysEx,
                bytes: input.sysex(start, len),
            };
            (port, body)
        }
    };
    Some(Event::new(body).with_bus(u32::from(port)))
}

/// A note as VST 3 says it.
fn note_body(note: &Note) -> EventBody<'static> {
    let channel = BusChannel::new(note.channel);
    let id = note.id.and_then(|id| NoteId::new(id.get()));
    if note.on {
        let mut on = NoteOn::new(channel, note.key, note.velocity);
        on.note_id = id;
        EventBody::NoteOn(on)
    } else {
        let mut off = NoteOff::new(channel, note.key, note.velocity);
        off.note_id = id;
        EventBody::NoteOff(off)
    }
}

/// Where one parameter's points are in the block's list of them.
#[derive(Debug, Clone, Copy, Default)]
struct Queue {
    slot: usize,
    start: usize,
    /// The points written so far.
    len: usize,
    /// The values and changes of the parameter.
    items: usize,
}

/// The parameter queues of one block, in storage sized at activation. Each block:
/// [`count`](Self::count) every value and change, [`place`](Self::place) the queues, then write
/// each with [`step`](Self::step).
pub(crate) struct ParamQueues {
    /// The queue of each slot, as an index into `queues`.
    of: Box<[Option<usize>]>,
    queues: Box<[Queue]>,
    used: usize,
    points: Box<[ParamPoint]>,
}

impl ParamQueues {
    /// Room for `items` values and changes of up to `queues` of `slots` parameters.
    pub(crate) fn new(slots: usize, queues: usize, items: usize) -> ParamQueues {
        ParamQueues {
            of: vec![None; slots].into_boxed_slice(),
            queues: vec![Queue::default(); queues].into_boxed_slice(),
            used: 0,
            // Each item is at most its point and the one that keeps the value before it.
            points: vec![
                ParamPoint::new(Samples::ZERO, Normalized::clamped(0.0));
                items.saturating_mul(2)
            ]
            .into_boxed_slice(),
        }
    }

    /// The most points one queue has: a point per frame at most, and two per item.
    pub(crate) fn most_points(items: usize, max_block: MaxBlock) -> usize {
        items.saturating_mul(2).min(max_block.get())
    }

    pub(crate) fn clear(&mut self) {
        for queue in &self.queues[..self.used] {
            self.of[queue.slot] = None;
        }
        self.used = 0;
    }

    /// Counts one item of the parameter in `slot`. The caller counts no more parameters than there
    /// are queues.
    pub(crate) fn count(&mut self, slot: usize) {
        let at = *self.of[slot].get_or_insert_with(|| {
            self.queues[self.used] = Queue {
                slot,
                ..Queue::default()
            };
            self.used += 1;
            self.used - 1
        });
        self.queues[at].items += 1;
    }

    /// Makes room for what was counted.
    pub(crate) fn place(&mut self) {
        let mut start = 0;
        for queue in &mut self.queues[..self.used] {
            queue.start = start;
            start += queue.items * 2;
        }
    }

    /// Writes a counted item: `value` from `offset` on, for a parameter that had `before` when the
    /// block started. A parameter's items come in offset order.
    pub(crate) fn step(
        &mut self,
        slot: usize,
        offset: Samples,
        value: Normalized,
        before: Option<Normalized>,
    ) {
        let Some(at) = self.of[slot] else {
            return;
        };
        let queue = &mut self.queues[at];
        let written = &mut self.points[queue.start..queue.start + queue.items * 2];
        let last = queue.len.checked_sub(1).map(|i| written[i]);
        if last.is_some_and(|last| last.offset == offset) {
            written[queue.len - 1].value = value;
            return;
        }
        if let Some(earlier) = offset.get().checked_sub(1).map(Samples::new)
            && last.is_none_or(|last| last.offset < earlier)
            && let Some(kept) = last.map(|last| last.value).or(before)
        {
            written[queue.len] = ParamPoint::new(earlier, kept);
            queue.len += 1;
        }
        written[queue.len] = ParamPoint::new(offset, value);
        queue.len += 1;
    }

    /// Each parameter's slot and its points.
    pub(crate) fn iter(&self) -> impl Iterator<Item = (usize, &[ParamPoint])> + '_ {
        self.queues[..self.used]
            .iter()
            .map(|q| (q.slot, &self.points[q.start..q.start + q.len]))
    }

    /// The queues of the block, with the id each slot has.
    pub(crate) fn with_ids<'a>(
        &'a self,
        ids: &'a [ParamId],
    ) -> impl Iterator<Item = ParamQueue<'a>> + 'a {
        self.iter()
            .map(|(slot, points)| ParamQueue::new(ids[slot], points))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn n(value: f64) -> Normalized {
        Normalized::new(value).unwrap()
    }

    fn written(queues: &ParamQueues) -> Vec<(usize, Vec<(usize, f64)>)> {
        queues
            .iter()
            .map(|(slot, p)| {
                (
                    slot,
                    p.iter().map(|p| (p.offset.get(), p.value.get())).collect(),
                )
            })
            .collect()
    }

    /// A step at 5 and another at 9 of one parameter, one at 0 of another: the SDK's line through
    /// these points is flat until each jump.
    #[test]
    fn a_step_is_the_value_before_it_and_then_the_value() {
        let mut queues = ParamQueues::new(3, 2, 3);
        queues.count(2);
        queues.count(0);
        queues.count(2);
        queues.place();
        queues.step(2, Samples::new(5), n(0.25), Some(n(0.5)));
        queues.step(0, Samples::new(0), n(1.0), Some(n(0.0)));
        queues.step(2, Samples::new(9), n(0.75), Some(n(0.5)));
        assert_eq!(
            written(&queues),
            [
                (2, vec![(4, 0.5), (5, 0.25), (8, 0.25), (9, 0.75)]),
                (0, vec![(0, 1.0)]),
            ]
        );
    }

    /// Equal offsets are one point, the last; a change right after another needs no point between;
    /// a value that is not known is not kept.
    #[test]
    fn no_point_is_written_twice_or_made_up() {
        let mut queues = ParamQueues::new(2, 2, 6);
        for slot in [0, 0, 0, 0, 1] {
            queues.count(slot);
        }
        queues.place();
        queues.step(0, Samples::new(1), n(0.1), Some(n(0.5)));
        queues.step(0, Samples::new(1), n(0.2), Some(n(0.5)));
        queues.step(0, Samples::new(2), n(0.3), Some(n(0.5)));
        queues.step(0, Samples::new(2), n(0.4), Some(n(0.5)));
        queues.step(1, Samples::new(7), n(0.6), None);
        assert_eq!(
            written(&queues),
            [(0, vec![(0, 0.5), (1, 0.2), (2, 0.4)]), (1, vec![(7, 0.6)])]
        );
        queues.clear();
        assert_eq!(written(&queues), []);
    }
}
