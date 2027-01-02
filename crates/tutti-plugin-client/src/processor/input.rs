//! What is pushed to a processor for its next block, checked at the push and written down as a
//! request has it.

use tutti_events::Timed;
use tutti_param::ParamId;
use tutti_plugin_types::{
    Accepts, Event, MAX_SYSEX_BYTES, ParamChange, ParamModulation, PushErrorKind, check_place,
};
use tutti_units::{Normalized, Samples};

use tutti_plugin_wire::block::{self, Put, Shape};

/// One list of pushed items, already as a request has it.
struct List {
    bytes: Box<[u8]>,
    len: usize,
    count: usize,
    /// The offset of the last item taken.
    last: Option<Samples>,
}

impl List {
    fn new(room: usize) -> List {
        List {
            bytes: vec![0; room].into_boxed_slice(),
            len: 0,
            count: 0,
            last: None,
        }
    }

    /// Appends what `write` writes; false when it does not fit or writes nothing a request carries.
    fn append(&mut self, offset: Samples, write: impl FnOnce(&mut Put<'_>) -> bool) -> bool {
        let mut put = Put::at(&mut self.bytes, self.len);
        let known = write(&mut put);
        match put.written() {
            Some(len) if known => {
                self.len = len;
                self.count += 1;
                self.last = Some(offset);
                true
            }
            _ => false,
        }
    }

    fn put(&self, put: &mut Put<'_>) {
        put.count(self.count);
        put.bytes(&self.bytes[..self.len]);
    }

    fn clear(&mut self) {
        (self.len, self.count, self.last) = (0, 0, None);
    }
}

/// The parameters the pushed changes are of, by place in [`Accepts::params`].
struct ChangedParams {
    /// Each with the last value pushed for it.
    changed: Box<[Option<Normalized>]>,
    len: usize,
}

impl ChangedParams {
    fn new(params: usize) -> ChangedParams {
        ChangedParams {
            changed: vec![None; params].into_boxed_slice(),
            len: 0,
        }
    }

    /// Whether a change of `param` fits, when changes are of `most` parameters at the most.
    fn has_room(&self, param: usize, most: usize) -> bool {
        self.changed[param].is_some() || self.len < most
    }

    fn insert(&mut self, param: usize, value: Normalized) {
        if self.changed[param].replace(value).is_none() {
            self.len += 1;
        }
    }

    fn clear(&mut self) {
        self.changed.fill(None);
        self.len = 0;
    }
}

/// What is pushed for one block. The caller gives each push the activation's [`Shape`], whose
/// limits these are.
pub(super) struct BlockInput {
    accepts: Accepts,
    events: List,
    /// The system exclusive bytes among the events.
    sysex: usize,
    param_changes: List,
    modulations: List,
    changed: ChangedParams,
}

impl BlockInput {
    pub(super) fn new(shape: &Shape, accepts: Accepts) -> BlockInput {
        // The exchange was made of these lengths, so they fit memory.
        let events = shape.events.saturating_add(shape.notes).saturating_mul(24) + MAX_SYSEX_BYTES;
        let param_changes = shape.param_changes.saturating_mul(16);
        BlockInput {
            events: List::new(events),
            sysex: 0,
            param_changes: List::new(param_changes),
            modulations: List::new(param_changes),
            changed: ChangedParams::new(accepts.params.len()),
            accepts,
        }
    }

    /// The parameters the pushed changes are of, each with the last value pushed.
    pub(super) fn changed_params(&self) -> impl Iterator<Item = (ParamId, Normalized)> + '_ {
        let changed = self.changed.changed.iter().zip(self.accepts.params.iter());
        changed.filter_map(|(&value, param)| Some((param.id, value?)))
    }

    /// What a push is checked against.
    pub(super) fn accepts(&self) -> &Accepts {
        &self.accepts
    }

    pub(super) fn push_event(
        &mut self,
        shape: &Shape,
        event: &Timed<Event<'_>>,
    ) -> Result<(), PushErrorKind> {
        let bytes = match event.value {
            Event::SysEx { data, .. } => data.len(),
            _ => 0,
        };
        // A Note Off has places of its own beside the events, as the hosting has.
        let reserved = match event.value {
            Event::NoteOff { .. } => shape.notes,
            _ => 0,
        };
        let most = shape.events.saturating_add(reserved);
        let room = self.events.count < most && bytes <= MAX_SYSEX_BYTES - self.sysex;
        self.accepts.check_event(&event.value)?;
        check_place(event.offset, self.events.last, shape.max_block, room)?;
        let offset = u32::try_from(event.offset.get()).unwrap_or(u32::MAX);
        let write = |put: &mut Put<'_>| block::put_event(put, offset, &event.value);
        if !self.events.append(event.offset, write) {
            return Err(PushErrorKind::Full);
        }
        self.sysex += bytes;
        Ok(())
    }

    pub(super) fn push_param(
        &mut self,
        shape: &Shape,
        change: &Timed<ParamChange>,
    ) -> Result<(), PushErrorKind> {
        let param = self.accepts.check_change(change.value.id)?;
        let room = self.param_values() < shape.param_changes
            && self
                .changed
                .has_room(param, self.accepts.most_params_changed);
        check_place(
            change.offset,
            self.param_changes.last,
            shape.max_block,
            room,
        )?;
        let write = |put: &mut Put<'_>| {
            block::put_point(put, change.offset, change.value);
            true
        };
        if !self.param_changes.append(change.offset, write) {
            return Err(PushErrorKind::Full);
        }
        self.changed.insert(param, change.value.value);
        Ok(())
    }

    pub(super) fn push_modulation(
        &mut self,
        shape: &Shape,
        modulation: &Timed<ParamModulation>,
    ) -> Result<(), PushErrorKind> {
        let room = self.param_values() < shape.param_changes;
        self.accepts.check_modulation(modulation.value.id)?;
        let last = self.modulations.last;
        check_place(modulation.offset, last, shape.max_block, room)?;
        let write = |put: &mut Put<'_>| {
            block::put_modulation(put, modulation.offset, modulation.value);
            true
        };
        if !self.modulations.append(modulation.offset, write) {
            return Err(PushErrorKind::Full);
        }
        Ok(())
    }

    /// How many events were pushed.
    pub(super) fn events(&self) -> usize {
        self.events.count
    }

    /// Whether a parameter change was pushed.
    pub(super) fn has_changes(&self) -> bool {
        self.param_changes.count > 0
    }

    /// How many parameter changes and modulations were pushed.
    pub(super) fn param_values(&self) -> usize {
        self.param_changes.count + self.modulations.count
    }

    /// Writes the lists in the order a request has them.
    pub(super) fn put(&self, put: &mut Put<'_>) {
        self.param_changes.put(put);
        self.modulations.put(put);
        self.events.put(put);
    }

    pub(super) fn clear(&mut self) {
        self.events.clear();
        self.param_changes.clear();
        self.modulations.clear();
        self.changed.clear();
        self.sysex = 0;
    }
}
