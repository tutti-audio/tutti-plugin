//! CLAP's edits: the gesture events a block's output holds (`CLAP_EVENT_PARAM_GESTURE_BEGIN`,
//! `_END`) and the values between them.
//!
//! The audio thread keeps one record per parameter and writes it to a latest-value slot when it
//! changes; the main thread reads the slots at each take and compares each record with the one it
//! read before. Nothing queues, so nothing fills and an end is never lost.

use std::sync::Arc;

use tutti_plugin_types::gesture_ends::GestureEnds;
use tutti_plugin_types::{EditKind, Notice, ParamId};
use tutti_rt_seqlock::{SeqSlotsReader, SeqSlotsWriter, seq_slots};
use tutti_units::Normalized;

use crate::edits::Edits;

/// What one parameter's gestures have come to since the activation.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Record {
    /// How many gestures began, wrapping.
    begins: u32,
    /// How many values were written in gestures, wrapping.
    values: u32,
    open: bool,
    /// The bits of the latest of those values.
    value: u64,
}

impl Record {
    fn encode(self) -> [u64; 3] {
        let counts = u64::from(self.begins) << 32 | u64::from(self.values);
        [counts, u64::from(self.open), self.value]
    }

    fn decode([counts, open, value]: [u64; 3]) -> Record {
        Record {
            begins: (counts >> 32) as u32,
            values: counts as u32,
            open: open != 0,
            value,
        }
    }

    /// What the app is told of `after`, having been told everything up to `before`.
    fn since(before: Record, after: Record) -> impl Iterator<Item = EditKind> {
        let began = after.begins != before.begins;
        // The app has the `Begin` of a gesture that has ended, and another is open.
        let replaced = began && before.open && after.open;
        let begin = replaced || (began && !before.open);
        // The writer stores what a `Normalized` holds, so nothing is changed here.
        let value = (after.values != before.values)
            .then(|| EditKind::Value(Normalized::clamped(f64::from_bits(after.value))));
        let end = !after.open && (before.open || began);
        [
            replaced.then_some(EditKind::End),
            begin.then_some(EditKind::Begin),
            value,
            end.then_some(EditKind::End),
        ]
        .into_iter()
        .flatten()
    }
}

/// The two ends of an activation's gestures over `slots` parameters.
pub(crate) fn channel(slots: usize) -> (Taker, Recorder) {
    let (writer, reader) = seq_slots(slots);
    let ends = Arc::new(GestureEnds::new(slots));
    let taker = Taker {
        ends: Arc::clone(&ends),
        reader,
        read: vec![Record::default(); slots].into_boxed_slice(),
    };
    let recorder = Recorder {
        records: vec![Record::default(); slots].into_boxed_slice(),
        writer,
        written: false,
        changed: Vec::with_capacity(slots),
        listed: vec![false; slots].into_boxed_slice(),
        ends,
    };
    (taker, recorder)
}

/// The audio thread's end.
pub(crate) struct Recorder {
    records: Box<[Record]>,
    writer: SeqSlotsWriter<[u64; 3]>,
    /// A record was written since [`take_written`](Self::take_written).
    written: bool,
    /// The slots a gesture began or ended on and [`take_changed`](Self::take_changed) has not told,
    /// each at most once, so never longer than the room it was allocated with.
    changed: Vec<usize>,
    listed: Box<[bool]>,
    /// The gestures the main thread ended, which stay open in the records until the plugin ends
    /// them or begins others.
    ends: Arc<GestureEnds>,
}

impl Recorder {
    /// Whether a gesture is open on the parameter in `slot`.
    pub(crate) fn open(&self, slot: usize) -> bool {
        let record = self.records[slot];
        record.open && !self.ends.is_ended(slot, record.begins)
    }

    /// A gesture begins; `false` when one is open already.
    pub(crate) fn begin(&mut self, slot: usize) -> bool {
        if self.open(slot) {
            return false;
        }
        let record = &mut self.records[slot];
        record.open = true;
        record.begins = record.begins.wrapping_add(1);
        self.write(slot);
        self.note(slot);
        true
    }

    /// Whether the plugin has a gesture open on the parameter in `slot`, also one the main thread
    /// ended: the values it writes in it are its user's still.
    pub(crate) fn takes_values(&self, slot: usize) -> bool {
        self.records[slot].open
    }

    /// A gesture ends; `false` when none is open.
    ///
    /// `true` also for a gesture the main thread ended, whose end by the plugin is in order.
    pub(crate) fn end(&mut self, slot: usize) -> bool {
        if !self.records[slot].open {
            return false;
        }
        self.records[slot].open = false;
        self.write(slot);
        self.note(slot);
        true
    }

    fn note(&mut self, slot: usize) {
        if !self.listed[slot] && self.changed.len() < self.listed.len() {
            self.listed[slot] = true;
            self.changed.push(slot);
        }
    }

    /// Each slot a gesture began or ended on since the last call, with the number of its latest
    /// gesture and whether that is open.
    pub(crate) fn take_changed(&mut self, mut tell: impl FnMut(usize, u32, bool)) {
        while let Some(slot) = self.changed.pop() {
            self.listed[slot] = false;
            tell(slot, self.records[slot].begins, self.open(slot));
        }
    }

    /// A value the plugin wrote in the gesture open on `slot`.
    pub(crate) fn value(&mut self, slot: usize, value: Normalized) {
        let record = &mut self.records[slot];
        record.value = value.get().to_bits();
        record.values = record.values.wrapping_add(1);
        self.write(slot);
    }

    /// Whether a record was written since the last call: the taker then has edits to read.
    pub(crate) fn take_written(&mut self) -> bool {
        std::mem::take(&mut self.written)
    }

    fn write(&mut self, slot: usize) {
        self.written = true;
        self.writer.write(slot, self.records[slot].encode());
    }
}

/// The main thread's end.
pub(crate) struct Taker {
    reader: SeqSlotsReader<[u64; 3]>,
    /// The record the app has been told of, in slot order.
    read: Box<[Record]>,
    ends: Arc<GestureEnds>,
}

/// With the controller gone, so is every gesture.
impl Drop for Taker {
    fn drop(&mut self) {
        self.ends.end_all();
    }
}

impl Taker {
    /// Ends the gesture last read of each of `slots`, if one was open, and tells `ended` its slot
    /// and number. Take first, so that what was read is what the plugin said up to now.
    pub(crate) fn end(
        &mut self,
        slots: impl Iterator<Item = usize>,
        mut ended: impl FnMut(usize, u32),
    ) {
        for slot in slots {
            let read = &mut self.read[slot];
            if read.open {
                self.ends.end(slot, read.begins);
                // The app is told its end by the caller, so what begins from here on is read
                // against a shut one.
                read.open = false;
                ended(slot, read.begins);
            }
        }
    }

    /// The edits since the last call, in slot order. `id` names a slot's parameter.
    pub(crate) fn take(&mut self, id: impl Fn(usize) -> ParamId) -> Edits {
        let mut notices = Vec::new();
        let (read, ends) = (&mut self.read, &self.ends);
        self.reader.drain(|slot, raw, _| {
            let mut after = Record::decode(raw);
            // The plugin still has a gesture open that the app was told the end of.
            after.open &= !ends.is_ended(slot, after.begins);
            let id = id(slot);
            notices.extend(Record::since(read[slot], after).map(|kind| Notice::Edit { id, kind }));
            read[slot] = after;
        });
        Edits {
            notices,
            ..Edits::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::open_gestures::OpenGestures;

    fn record(begins: u32, values: u32, open: bool, value: f64) -> Record {
        Record {
            begins,
            values,
            open,
            value: value.to_bits(),
        }
    }

    fn since(before: Record, after: Record) -> Vec<EditKind> {
        Record::since(before, after).collect()
    }

    #[test]
    fn what_a_record_says_since_the_last_read() {
        use EditKind::{Begin, End};
        let v = EditKind::Value(Normalized::new(0.5).expect("a value"));
        let none = Record::default();
        let shut = record(1, 1, false, 0.25);
        let open = record(1, 1, true, 0.25);
        // From no open gesture.
        assert_eq!(since(none, record(1, 1, false, 0.5)), [Begin, v, End]);
        assert_eq!(since(none, record(1, 0, false, 0.0)), [Begin, End]);
        assert_eq!(since(shut, record(2, 2, true, 0.5)), [Begin, v]);
        // Several gestures, ended and open, are one.
        assert_eq!(since(shut, record(4, 3, false, 0.5)), [Begin, v, End]);
        assert_eq!(since(shut, record(4, 3, true, 0.5)), [Begin, v]);
        // From an open one.
        assert_eq!(since(open, record(1, 2, true, 0.5)), [v]);
        assert_eq!(since(open, record(1, 1, false, 0.25)), [End]);
        assert_eq!(since(open, record(1, 2, false, 0.5)), [v, End]);
        assert_eq!(since(open, record(3, 2, false, 0.5)), [v, End]);
        assert_eq!(since(open, record(2, 2, true, 0.5)), [End, Begin, v]);
        assert_eq!(since(open, record(2, 1, true, 0.25)), [End, Begin]);
        assert_eq!(since(open, open), []);
    }

    /// A whole gesture made right after the editor's end ended one, before the next take.
    #[test]
    fn a_gesture_after_an_ended_one_is_told_whole() {
        use EditKind::{Begin, End};
        let id = ParamId::new(1);
        let (mut taker, mut recorder) = channel(1);
        let mut gestures = OpenGestures::default();
        let take = |taker: &mut Taker, gestures: &mut OpenGestures| {
            let mut notices = taker.take(|_| id).notices;
            gestures.follow(&mut notices);
            notices
        };
        let edit = |kind| Notice::Edit { id, kind };
        gestures.editor_opens();
        assert!(recorder.begin(0));
        assert_eq!(take(&mut taker, &mut gestures), [edit(Begin)]);
        assert_eq!(gestures.end_editor(), [id]);
        taker.end(std::iter::once(0), |_, _| {});

        let value = Normalized::new(0.5).expect("a value");
        assert!(recorder.begin(0));
        recorder.value(0, value);
        assert!(recorder.end(0));
        assert_eq!(
            take(&mut taker, &mut gestures),
            [edit(Begin), edit(EditKind::Value(value)), edit(End)]
        );
    }

    /// The plugin goes on writing in a gesture the main thread ended.
    #[test]
    fn a_value_of_an_ended_gesture_is_an_edit_still() {
        let id = ParamId::new(1);
        let (mut taker, mut recorder) = channel(1);
        assert!(recorder.begin(0));
        let _ = taker.take(|_| id);
        taker.end(std::iter::once(0), |_, _| {});
        assert!(!recorder.open(0));
        assert!(recorder.takes_values(0));

        let value = Normalized::new(0.25).expect("a value");
        recorder.value(0, value);
        let kind = EditKind::Value(value);
        assert_eq!(taker.take(|_| id).notices, [Notice::Edit { id, kind }]);
        assert!(recorder.end(0));
        assert!(!recorder.takes_values(0));
        assert_eq!(taker.take(|_| id).notices, []);
    }

    /// A take of a value in an ended gesture does not have that gesture open again, which would
    /// hide the next one.
    #[test]
    fn a_value_of_an_ended_gesture_does_not_open_it_again() {
        use EditKind::{Begin, End};
        let id = ParamId::new(1);
        let (mut taker, mut recorder) = channel(1);
        assert!(recorder.begin(0));
        let _ = taker.take(|_| id);
        taker.end(std::iter::once(0), |_, _| {});
        let value = Normalized::new(0.25).expect("a value");
        recorder.value(0, value);
        let _ = taker.take(|_| id);

        assert!(recorder.begin(0));
        assert!(recorder.end(0));
        let edit = |kind| Notice::Edit { id, kind };
        assert_eq!(taker.take(|_| id).notices, [edit(Begin), edit(End)]);
    }

    #[test]
    fn a_record_crosses_the_slot_whole() {
        let record = record(u32::MAX, 7, true, 0.75);
        assert_eq!(Record::decode(record.encode()), record);
    }

    #[test]
    fn the_counts_wrap() {
        let before = record(u32::MAX, u32::MAX, false, 0.25);
        let after = record(0, 0, true, 0.25);
        let value = EditKind::Value(Normalized::new(0.25).expect("a value"));
        assert_eq!(since(before, after), [EditKind::Begin, value]);
    }
}
