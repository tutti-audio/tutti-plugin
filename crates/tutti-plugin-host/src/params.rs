//! The parameter calls of an active plugin.

use tutti_plugin_types::{Error, ErrorKind, ParamFlags, ParamId, ParamInfo};
use tutti_units::Normalized;

use crate::Controller;
use crate::controller::ValueDelivery;
use crate::param_sender::Param;

impl Controller {
    /// Returns the plugin's parameters as they are now, like
    /// [`Plugin::params`](crate::Plugin::params).
    ///
    /// Call it again when you get [`Notice::ParamsChanged`](crate::Notice::ParamsChanged). A
    /// parameter that was added after the activation can be [set](Self::set) only after the next
    /// activation.
    ///
    /// # Errors
    ///
    /// The outer error is for a list that could not be read at all, which does not happen with a
    /// plugin in this process.
    pub fn params(&mut self) -> Result<Vec<Result<ParamInfo, Error>>, Error> {
        Ok(self.binding.params())
    }

    /// Sets a parameter.
    ///
    /// The plugin gets the new value at the start of the next block. If your app is not playing
    /// audio, call [`Processor::flush`](crate::Processor::flush) to deliver it. Until then the
    /// value is [pending](Self::pending), and [`value`](Self::value) already returns it.
    ///
    /// The plugin takes the value in this call, on the main thread. So you hear it later while its
    /// window or another call keeps that thread busy. What must be on time goes through the
    /// processor, with [`Processor::push_param`](crate::Processor::push_param).
    ///
    /// If you set the same parameter several times before the next block, the plugin gets only the
    /// last value. To change a parameter at an exact point in the audio, use
    /// [`Processor::push_param`](crate::Processor::push_param).
    ///
    /// # Errors
    ///
    /// Nothing changes if this fails.
    ///
    /// - [`NotFound`](crate::ErrorKind::NotFound): the plugin had no parameter with this id when it
    ///   was activated.
    /// - [`Refused`](crate::ErrorKind::Refused): the parameter is read-only.
    /// - [`Malformed`](crate::ErrorKind::Malformed): the parameter of a CLAP plugin or an Audio
    ///   Unit has an invalid range.
    /// - For VST 3, any other error with which the plugin rejects the value. A refused value is
    ///   never heard.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use tutti_plugin_host::Controller;
    /// use tutti_plugin_host::tutti_units::Normalized;
    /// use tutti_plugin_host::ParamId;
    ///
    /// # fn example(controller: &mut Controller, volume: ParamId) -> Result<(), Box<dyn std::error::Error>> {
    /// let half = Normalized::new(0.5).unwrap();
    /// controller.set(volume, half)?;
    /// assert_eq!(controller.value(volume)?, half);
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// # Details
    ///
    /// - A block carries a limited number of values:
    ///   [`Capacity::param_changes`](crate::Capacity::param_changes), and at most 128 parameters
    ///   for VST 3. The rest go with the following blocks.
    /// - Values the plugin has not received when you deactivate it are in
    ///   [`Deactivated::pending`](crate::Deactivated::pending). [`close`](Self::close) discards
    ///   them, and [`restore`](Self::restore) replaces them.
    /// - Values are not lost when a block fails. They go with the next one.
    /// - A VST 3 plugin's window is told of the new value right away (`setParamNormalized`). A
    ///   hidden VST 3 parameter counts as read-only.
    /// - An Audio Unit takes the value during this call, so it is never [pending](Self::pending).
    ///   You hear it with the next block, and
    ///   [`Processor::has_pending_values`](crate::Processor::has_pending_values) is `true` until
    ///   then.
    ///
    ///   The unit does not say whether it took it: read [`value`](Self::value) to know. A
    ///   block that is running during this call may still give the unit an older value of the
    ///   processor's.
    pub fn set(&mut self, id: ParamId, value: Normalized) -> Result<(), Error> {
        let (slot, param) = self.writable("set", id)?;
        // An edit the user made before this call is stored before this value, which is the newer. So a values change the
        // plugin reported before it drops the older values alone.
        if self.binding.separate_controller() {
            self.collect_edits();
        } else {
            self.sync_param_rescan();
        }
        match self.binding.send(slot, param, value)? {
            ValueDelivery::WithNextBlock => self.inner.sender.store(slot, value),
            // The processor may have an older value waiting, which is not to follow this one.
            ValueDelivery::Applied => {
                let turn = self.inner.sender.turn_table().draw();
                self.inner.sender.set_at_the_call(slot, value, turn, true);
            }
        }
        Ok(())
    }

    /// [`set`](Self::set) as the act of `turn`, which a plugin server's client drew. A value the
    /// plugin takes at the call stays to be given while a block is also to bring it.
    #[doc(hidden)]
    pub fn set_at(&mut self, id: ParamId, value: Normalized, turn: u64) -> Result<(), Error> {
        let (slot, _) = self.writable("set", id)?;
        if self.binding.separate_controller() {
            self.collect_edits();
        } else {
            self.sync_param_rescan();
        }
        // What the controller was given by a newer act stands.
        if turn < self.inner.sender.turn_table().turn_of(slot) {
            return Ok(());
        }
        self.set_after_load(id, value, turn)
    }

    /// Gives the plugin `value` as the act of `turn`.
    pub(crate) fn set_after_load(
        &mut self,
        id: ParamId,
        value: Normalized,
        turn: u64,
    ) -> Result<(), Error> {
        let (slot, param) = self.writable("set", id)?;
        match self.binding.send(slot, param, value)? {
            ValueDelivery::WithNextBlock => self.inner.sender.store_at(slot, value, turn),
            ValueDelivery::Applied => {
                let is_blocks_to_bring = param.flags.contains(ParamFlags::AUTOMATABLE);
                self.inner
                    .sender
                    .set_at_the_call(slot, value, turn, !is_blocks_to_bring);
            }
        }
        Ok(())
    }

    /// Returns, for every parameter listed at activation, whether [`set`](Self::set) takes a value
    /// for it.
    ///
    /// The error is the one `set` returns whatever the value is: the parameter is read-only, or one
    /// of a CLAP plugin or an Audio Unit declares an invalid range. A VST 3 plugin may still refuse
    /// a value of a parameter that is writable here.
    ///
    /// Use this to check values where you do not have
    /// the controller, such as before [`Processor::set_value`](crate::Processor::set_value) on
    /// another thread. A parameter an Audio Unit changes outside the audio only is writable here,
    /// and `Processor::set_value` refuses it.
    pub fn check_writable(&mut self) -> Vec<(ParamId, Result<(), Error>)> {
        (0..self.inner.sender.len())
            .map(|slot| {
                let param = self.inner.sender.param(slot);
                let id = param.id;
                let writable = read_only("set", &param).and_then(|()| self.binding.refusal(slot));
                (id, writable)
            })
            .collect()
    }

    /// Sets the value the plugin's window shows for a parameter, without giving it to the
    /// processor.
    ///
    /// Use this when you give the processor the value yourself, with
    /// [`Processor::set_value`](crate::Processor::set_value) or
    /// [`Processor::push_param`](crate::Processor::push_param) on the audio thread, so that the
    /// plugin's window shows it at once. The value is not [pending](Self::pending). A value that
    /// still waits for the processor, set with either, stays waiting.
    ///
    /// - A VST 3 plugin's edit controller gets the value. A block that runs after this call with an
    ///   older value is told to the controller after it.
    /// - An Audio Unit has one value for its window and its audio, so it plays with this one too. A
    ///   value that waits for the processor replaces it with the next block.
    /// - A CLAP plugin takes values from its processor alone, so for it this does nothing.
    ///
    /// See [`Processor::set_value`](crate::Processor::set_value) for an example.
    ///
    /// # Errors
    ///
    /// Those of [`set`](Self::set).
    pub fn set_controller_value(&mut self, id: ParamId, value: Normalized) -> Result<(), Error> {
        self.tell_controller(id, value).map(drop)
    }

    /// [`set_controller_value`](Self::set_controller_value) as the act of `turn`, which a plugin
    /// server's client drew. Nothing is done when the plugin has something newer.
    #[doc(hidden)]
    pub fn set_controller_value_at(
        &mut self,
        id: ParamId,
        value: Normalized,
        turn: u64,
    ) -> Result<(), Error> {
        let (slot, param) = self.writable("set_controller_value", id)?;
        // Read before the turns are compared, not after: a block that runs between the two has
        // its value told the controller later. Read after, its value would be told now and this
        // one over it.
        self.sync_separate_controller();
        if turn < self.inner.sender.turn_table().turn_of(slot) {
            return Ok(());
        }
        // With no block to bring it, this call is the value's one way to the plugin.
        if self.send_to_controller(slot, param, value, turn)? == ValueDelivery::Applied
            && !param.flags.contains(ParamFlags::AUTOMATABLE)
        {
            self.inner.sender.turn_table().advance(slot, turn);
        }
        Ok(())
    }

    /// The value set for the parameter `id` that the plugin has not yet taken, with its turn, for
    /// a plugin server.
    #[doc(hidden)]
    #[must_use]
    pub fn waiting_value(&self, id: ParamId) -> Option<(Normalized, u64)> {
        let sender = &self.inner.sender;
        let slot = sender.slot(id)?;
        Some((sender.pending_in(slot)?, sender.turn_set(slot)))
    }

    /// Whether the plugin has been given something newer than the last edit of the parameter `id`,
    /// for a plugin server, which then gives a new activation the plugin's own value.
    #[doc(hidden)]
    #[must_use]
    pub fn is_edit_replaced(&self, id: ParamId) -> bool {
        let sender = &self.inner.sender;
        sender.slot(id).is_some_and(|slot| {
            let edited = sender.turn_edited(slot);
            edited > 0 && sender.turn_table().turn_of(slot) > edited
        })
    }

    /// The turn of the value the processor is to have of the parameter `id`: the last set or
    /// edited, for an activation's answer.
    #[doc(hidden)]
    #[must_use]
    pub fn turn_of_given(&self, id: ParamId) -> u64 {
        let sender = &self.inner.sender;
        let set = sender.slot(id).map_or(0, |slot| sender.turn_set(slot));
        set.max(self.turn_of_value(id))
    }

    /// The turn of the last edit of the parameter `id`, for a plugin server to send beside it.
    #[doc(hidden)]
    #[must_use]
    pub fn turn_of_value(&self, id: ParamId) -> u64 {
        let sender = &self.inner.sender;
        sender.slot(id).map_or(0, |slot| sender.turn_edited(slot))
    }

    /// What the table has of each parameter, in id order.
    #[doc(hidden)]
    #[must_use]
    pub fn table_turns(&self) -> Vec<u64> {
        let turn_table = self.inner.sender.turn_table();
        (0..self.inner.sender.len())
            .map(|slot| turn_table.turn_of(slot))
            .collect()
    }

    fn tell_controller(&mut self, id: ParamId, value: Normalized) -> Result<ValueDelivery, Error> {
        let (slot, param) = self.writable("set_controller_value", id)?;
        // What the edits and blocks so far brought is older than this value.
        self.sync_separate_controller();
        let turn = self.inner.sender.turn_table().draw();
        self.send_to_controller(slot, param, value, turn)
    }

    fn sync_separate_controller(&mut self) {
        if self.binding.separate_controller() {
            self.sync_controller();
        }
    }

    /// Tells the controller `value`, once it has what came before.
    fn send_to_controller(
        &mut self,
        slot: usize,
        param: Param,
        value: Normalized,
        turn: u64,
    ) -> Result<ValueDelivery, Error> {
        let delivery = self.binding.send(slot, param, value)?;
        self.inner.sender.record_sent_turn(slot, turn);
        // A controller may keep another value than the one told, a step for one. With no answer there is nothing to
        // recognize it by.
        if self.binding.separate_controller()
            && let Ok(reading) = self.binding.reading(slot)
        {
            self.inner.sender.told(slot, reading.value);
        }
        Ok(delivery)
    }

    /// Fails as [`set`](Self::set) does for a parameter that takes no value.
    pub(crate) fn check_settable(&mut self, call: &str, id: ParamId) -> Result<(), Error> {
        let (slot, _) = self.writable(call, id)?;
        self.binding.refusal(slot)
    }

    /// The slot of the parameter `id`, which takes a value.
    fn writable(&self, call: &str, id: ParamId) -> Result<(usize, Param), Error> {
        let (slot, param) = self.inner.sender.find(call, id)?;
        read_only(call, &param)?;
        Ok((slot, param))
    }

    /// Returns the current value of a parameter.
    ///
    /// If you have [set](Self::set) a value that the plugin has not received yet, this returns that
    /// value. Otherwise it asks the plugin.
    ///
    /// # Errors
    ///
    /// - [`NotFound`](crate::ErrorKind::NotFound): the plugin had no parameter with this id when it
    ///   was activated.
    /// - [`Refused`](crate::ErrorKind::Refused): the CLAP plugin does not give a value.
    /// - [`Malformed`](crate::ErrorKind::Malformed): the parameter of a CLAP plugin or an Audio
    ///   Unit has an invalid range.
    ///
    /// # Details
    ///
    /// - A VST 3 plugin learns of values that changed during a block when you call
    ///   [`take_notices`](Self::take_notices), so call that first to get the latest value.
    /// - A value outside the parameter's range is moved to the nearest end of it, and counted in
    ///   [`ControllerCounts::values_clamped`](crate::ControllerCounts::values_clamped).
    /// - An Audio Unit in a process other than yours can read the value from before for a moment
    ///   after a block that gave it another (measured with Apple's delay: under a millisecond).
    ///
    /// # Examples
    ///
    /// Show a parameter as your user knows it, and let them type a new value:
    ///
    /// ```no_run
    /// use tutti_plugin_host::{Controller, ParamId};
    ///
    /// # fn example(
    /// #     controller: &mut Controller,
    /// #     volume: ParamId,
    /// # ) -> Result<(), Box<dyn std::error::Error>> {
    /// // From 0 to 1, as `set` takes it.
    /// let value = controller.value(volume)?;
    ///
    /// // The same value on the plugin's own scale, such as decibels, and as its own text.
    /// let plain = controller.to_plain(volume, value)?;
    /// let text = controller.value_to_text(volume, value)?;
    /// println!("{text} ({plain})");
    ///
    /// // Back again: from the plugin's scale, or from what your user typed.
    /// let from_plain = controller.to_normalized(volume, plain)?;
    /// let typed = controller.text_to_value(volume, "-6 dB")?;
    /// controller.set(volume, typed)?;
    /// # let _ = from_plain;
    /// # Ok(())
    /// # }
    /// ```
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

    /// Returns the values you have [set](Self::set) that the plugin has not received yet, sorted by
    /// id.
    #[must_use]
    pub fn pending(&self) -> Vec<(ParamId, Normalized)> {
        self.inner.sender.pending().collect()
    }

    /// Converts a normalized value to the plugin's own scale, such as decibels or hertz.
    ///
    /// The opposite is [`to_normalized`](Self::to_normalized). To get the value as text, use
    /// [`value_to_text`](Self::value_to_text).
    ///
    /// # Errors
    ///
    /// - [`NotFound`](crate::ErrorKind::NotFound): the plugin had no parameter with this id when it
    ///   was activated.
    /// - [`Malformed`](crate::ErrorKind::Malformed): the parameter has an invalid range, or a VST 3
    ///   plugin gives a value outside its own range.
    ///
    /// See [`Controller::value`](Self::value) for an example.
    pub fn to_plain(&mut self, id: ParamId, value: Normalized) -> Result<f64, Error> {
        let (slot, _) = self.inner.sender.find("to_plain", id)?;
        self.binding.to_plain(slot, value)
    }

    /// Converts a value on the plugin's own scale to a normalized one, between 0 and 1.
    ///
    /// For a stepped parameter of a CLAP plugin or an Audio Unit this gives the nearest step.
    ///
    /// # Errors
    ///
    /// - [`NotFound`](crate::ErrorKind::NotFound): the plugin had no parameter with this id when it
    ///   was activated.
    /// - [`InvalidInput`](crate::ErrorKind::InvalidInput): `plain` is outside the range of a
    ///   parameter of a CLAP plugin or an Audio Unit, or is infinite or NaN for a VST 3 one.
    /// - [`Malformed`](crate::ErrorKind::Malformed): the parameter has an invalid range, or a VST 3
    ///   plugin gives a value outside 0 to 1.
    ///
    /// See [`Controller::value`](Self::value) for an example.
    pub fn to_normalized(&mut self, id: ParamId, plain: f64) -> Result<Normalized, Error> {
        let (slot, _) = self.inner.sender.find("to_normalized", id)?;
        self.binding.to_normalized(slot, plain)
    }

    /// Returns the text the plugin shows for a value, such as `-6.0 dB`.
    ///
    /// # Errors
    ///
    /// - [`NotFound`](crate::ErrorKind::NotFound): the plugin had no parameter with this id when it
    ///   was activated.
    /// - [`Refused`](crate::ErrorKind::Refused): the plugin has no text for this value.
    /// - [`Malformed`](crate::ErrorKind::Malformed): what the plugin gave is not valid text, or the
    ///   parameter of a CLAP plugin or an Audio Unit has an invalid range.
    ///
    /// See [`Controller::value`](Self::value) for an example.
    pub fn value_to_text(&mut self, id: ParamId, value: Normalized) -> Result<String, Error> {
        let (slot, _) = self.inner.sender.find("value_to_text", id)?;
        self.binding.value_to_text(slot, value)
    }

    /// Asks the plugin what value a text such as `-6.0 dB` stands for.
    ///
    /// Use it to let your user type a value.
    ///
    /// # Errors
    ///
    /// - [`NotFound`](crate::ErrorKind::NotFound): the plugin had no parameter with this id when it
    ///   was activated.
    /// - [`Refused`](crate::ErrorKind::Refused): the CLAP or VST 3 plugin does not understand the
    ///   text. Apple gives an Audio Unit no way to refuse a text: it answers with a number of its
    ///   choice.
    /// - [`InvalidInput`](crate::ErrorKind::InvalidInput): the text contains a NUL character.
    /// - [`Malformed`](crate::ErrorKind::Malformed): the plugin's answer is outside the parameter's
    ///   range, or the parameter of a CLAP plugin or an Audio Unit has an invalid range.
    ///
    /// See [`Controller::value`](Self::value) for an example.
    pub fn text_to_value(&mut self, id: ParamId, text: &str) -> Result<Normalized, Error> {
        let (slot, _) = self.inner.sender.find("text_to_value", id)?;
        self.binding.text_to_value(slot, text)
    }
}

/// Refuses a value for a read-only parameter.
fn read_only(call: &str, param: &Param) -> Result<(), Error> {
    if param.flags.contains(ParamFlags::READ_ONLY) {
        return Err(read_only_error(call, param.id));
    }
    Ok(())
}

/// The error of `call` on a parameter that only reads.
pub(crate) fn read_only_error(call: &str, id: ParamId) -> Error {
    Error::new(
        ErrorKind::Refused,
        format!("{call}: parameter {} is read-only", id.get()),
    )
}
