//! The parameter calls of an active plugin.

use tutti_plugin_types::{Error, ErrorKind, ParamFlags, ParamId, ParamInfo};
use tutti_units::Normalized;

use crate::Controller;
use crate::param_sender::Param;

impl Controller {
    /// The parameters the plugin declares now, as [`Plugin::params`](crate::Plugin::params) lists them.
    ///
    /// [`set`](Self::set) and the conversions know the parameters the plugin listed when it was activated.
    ///
    /// # Errors
    ///
    /// The outer `Err` says the parameters could not be listed at all. None in process.
    pub fn params(&mut self) -> Result<Vec<Result<ParamInfo, Error>>, Error> {
        Ok(self.binding.params())
    }

    /// Wants the parameter `id` at `value`. The processor gives it to the plugin at the start of its next block, or in
    /// a [`Processor::flush`](crate::Processor::flush) when the app runs none, and until the plugin has taken it
    /// [`value`](Self::value) answers `value` and [`pending`](Self::pending) lists it.
    ///
    /// Only the latest value of a parameter is carried: one set again before it was sent is never sent. A block or a
    /// flush carries a bounded number of values (the setup's [`Capacity`](tutti_plugin_types::Capacity), and 128 parameters for
    /// VST 3); the rest follow in the blocks and flushes after, and all are pending until the last has gone. A block
    /// or flush the plugin does not take keeps its values for the next.
    ///
    /// A VST 3 controller is told at this call (`setParamNormalized`), between `beginEditFromHost` and
    /// `endEditFromHost` for a parameter that is not automatable, when it has that interface.
    ///
    /// A value the plugin has not taken when it is deactivated comes back in
    /// [`Deactivated::pending`](tutti_plugin_types::Deactivated::pending); one not taken at a close goes with the plugin, and one
    /// not taken at a [`restore`](Self::restore) is replaced by the state.
    ///
    /// # Errors
    ///
    /// The value is then not pending and nothing is sent. [`ErrorKind::NotFound`] for an id the plugin did not list at
    /// activation; [`ErrorKind::Refused`] for a read-only parameter (in VST 3 a hidden one is); [`ErrorKind::Malformed`] for a CLAP parameter whose
    /// declared range is none; for VST 3, the controller's refusal. The reason says `set: ` and the id.
    pub fn set(&mut self, id: ParamId, value: Normalized) -> Result<(), Error> {
        let (slot, param) = self.writable("set", id)?;
        // An edit the user made before this call is stored before this value, which is the newer.
        if self.binding.carries_edits() {
            self.collect_edits();
        }
        self.binding.send(slot, param, value)?;
        self.inner.sender.store(slot, value);
        Ok(())
    }

    /// Every parameter listed at activation, with the error [`set`](Self::set) answers for it whatever the value: a
    /// read-only one, or a CLAP one whose declared range is none. `None` for one `set` takes, which a VST 3 controller
    /// may still refuse. For a caller that checks a value where the controller is not at hand.
    pub(crate) fn set_refusals(&mut self) -> Vec<(ParamId, Option<Error>)> {
        (0..self.inner.sender.len())
            .map(|slot| {
                let id = self.inner.sender.param(slot).id;
                let refused = self
                    .writable("set", id)
                    .and_then(|(slot, _)| self.binding.refusal(slot))
                    .err();
                (id, refused)
            })
            .collect()
    }

    /// Tells a VST 3 edit controller that the parameter `id` has `value`, and nothing else: for a caller that gives
    /// the processor the value itself, with [`Processor::push_param`](crate::Processor::push_param) on another thread.
    /// The value is not [pending](Self::pending), and the processor is given nothing of it. A CLAP plugin has no
    /// controller apart from its processor, so for it this does nothing.
    ///
    /// The controller is told as [`set`](Self::set) tells it, after what it is still owed of the blocks that ran. A
    /// value waiting for the processor stays waiting, and a values change does not send the processor the value told
    /// here. A block that runs after this call and gives the parameter an older value is told to the controller after
    /// it.
    ///
    /// # Errors
    ///
    /// Those of [`set`](Self::set); for CLAP, only the ones for the id and a read-only parameter.
    pub(crate) fn tell_edit_controller(
        &mut self,
        id: ParamId,
        value: Normalized,
    ) -> Result<(), Error> {
        let (slot, param) = self.writable("tell_edit_controller", id)?;
        if !self.binding.value_follows_set() {
            return Ok(());
        }
        // What the edits and blocks so far brought is older than this value.
        self.sync_controller();
        self.binding.send(slot, param, value)?;
        // A controller may keep another value than the one told, a step for one. With no answer there is nothing to
        // recognize it by.
        if let Ok(reading) = self.binding.reading(slot) {
            self.inner.sender.told(slot, reading.value);
        }
        Ok(())
    }

    /// The slot of the parameter `id`, which takes a value.
    fn writable(&self, call: &str, id: ParamId) -> Result<(usize, Param), Error> {
        let (slot, param) = self.inner.sender.find(call, id)?;
        if param.flags.contains(ParamFlags::READ_ONLY) {
            return Err(Error::new(
                ErrorKind::Refused,
                format!("{call}: parameter {} is read-only", id.get()),
            ));
        }
        Ok((slot, param))
    }

    /// The parameter's value: the one [`set`](Self::set) wants while the plugin has not taken it, else the one the
    /// plugin reports.
    ///
    /// What a VST 3 plugin reports is its edit controller's value. The controller hears of a `set` at the call; of a
    /// pushed change, a mapped MIDI message and a value the plugin wrote in a block it hears at the next
    /// [`take_notices`](Self::take_notices). A CLAP plugin is one object and reports what its processing made of them.
    ///
    /// A value the plugin reports outside the parameter's range is brought to the nearer end (NaN to 0) and counted in
    /// [`ControllerCounts::values_clamped`](crate::ControllerCounts::values_clamped).
    ///
    /// # Errors
    ///
    /// [`ErrorKind::NotFound`] for an id the plugin did not list at activation; [`ErrorKind::Refused`] when a CLAP
    /// plugin gives no value; [`ErrorKind::Malformed`] for a CLAP parameter whose declared range is none.
    pub fn value(&mut self, id: ParamId) -> Result<Normalized, Error> {
        let (slot, _) = self.inner.sender.find("value", id)?;
        if let Some(value) = self.inner.sender.pending_in(slot) {
            return Ok(value);
        }
        let reading = self.binding.reading(slot)?;
        if reading.clamped {
            self.inner.values_clamped = self.inner.values_clamped.saturating_add(1);
        }
        Ok(reading.value)
    }

    /// The values [`set`](Self::set) wants that the plugin has not yet taken, in id order.
    pub fn pending(&self) -> impl Iterator<Item = (ParamId, Normalized)> + '_ {
        self.inner.sender.pending()
    }

    /// The plain value of the parameter `id` at `value`: for CLAP, by the range declared at activation; for VST 3, what
    /// the controller answers (`normalizedParamToPlain`).
    ///
    /// # Errors
    ///
    /// [`ErrorKind::NotFound`] for an id the plugin did not list at activation; [`ErrorKind::Malformed`] for a range
    /// that is none, and for a VST 3 answer outside the controller's own plain range.
    pub fn to_plain(&mut self, id: ParamId, value: Normalized) -> Result<f64, Error> {
        let (slot, _) = self.inner.sender.find("to_plain", id)?;
        self.binding.to_plain(slot, value)
    }

    /// The normalized value of the plain value `plain`: for CLAP, by the range declared at activation (a stepped one
    /// gives the nearest step); for VST 3, what the controller answers (`plainParamToNormalized`).
    ///
    /// # Errors
    ///
    /// [`ErrorKind::NotFound`] for an id the plugin did not list at activation; [`ErrorKind::InvalidInput`] for a CLAP
    /// value outside the range and for a VST 3 value that is not finite; [`ErrorKind::Malformed`] for a range that is
    /// none and for a VST 3 answer outside `0..=1`.
    pub fn to_normalized(&mut self, id: ParamId, plain: f64) -> Result<Normalized, Error> {
        let (slot, _) = self.inner.sender.find("to_normalized", id)?;
        self.binding.to_normalized(slot, plain)
    }

    /// The text the plugin shows for the parameter `id` at `value`.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::NotFound`] for an id the plugin did not list at activation; [`ErrorKind::Refused`] when the plugin
    /// has no text for the value; [`ErrorKind::Malformed`] for text that is none, and for a CLAP range that is none.
    pub fn value_to_text(&mut self, id: ParamId, value: Normalized) -> Result<String, Error> {
        let (slot, _) = self.inner.sender.find("value_to_text", id)?;
        self.binding.value_to_text(slot, value)
    }

    /// The value the plugin reads in `text` for the parameter `id`.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::NotFound`] for an id the plugin did not list at activation; [`ErrorKind::Refused`] when the plugin
    /// cannot read the text; [`ErrorKind::InvalidInput`] for text with a NUL; [`ErrorKind::Malformed`] for an answer
    /// outside the parameter's range.
    pub fn text_to_value(&mut self, id: ParamId, text: &str) -> Result<Normalized, Error> {
        let (slot, _) = self.inner.sender.find("text_to_value", id)?;
        self.binding.text_to_value(slot, text)
    }
}
