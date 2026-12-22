//! CLAP parameter values. CLAP speaks plain values, so the range each parameter declared at activation converts both
//! ways; text is the plugin's (`clap.params`). The processor gives the plugin the values and the pushed changes as
//! `CLAP_EVENT_PARAM_VALUE` events, each with the cookie the plugin gave, in one list with the notes.

use tutti_clap::tutti_events::Events;
use tutti_clap::{Active, Cookie, Event, Inactive, ParamValue, Plugin, PluginParams};
use tutti_plugin_types::{Error, ErrorKind, ParamFlags, ParamId, ParamInfo, ParamRange};
use tutti_units::{Normalized, Samples};

use crate::clap::events_in::{self, EventList};
use crate::clap::params::{flags, listed, steps};
use crate::controller::{ControllerBinding, Reading};
use crate::error_map;
use crate::input::{BlockInput, ParamSlot, PushErrorKind};
use crate::reader::Reader;
use crate::wanted::{self, Listed, Wanted};
use crate::{Closed, Deactivated, Failed};

/// Longer than any text a parameter value has.
const TEXT_BYTES: usize = 256;

/// One parameter as it was declared at activation.
#[derive(Clone, Copy)]
struct Declared {
    id: ParamId,
    flags: ParamFlags,
    /// `None` for a declaration whose range is none.
    range: Option<ParamRange>,
    cookie: Option<Cookie>,
}

/// The main thread's half of a CLAP activation.
pub(crate) struct Main {
    pub(crate) plugin: Plugin<Active>,
    /// In slot order.
    params: Box<[Declared]>,
}

/// The audio thread's half of the values.
pub(crate) struct ParamIn {
    reader: Reader,
    params: Box<[Declared]>,
    /// The events of one block.
    events: EventList,
}

/// The parameters of an activation, read before the plugin is activated.
pub(crate) struct Table(Box<[Declared]>);

/// The parameters the plugin declares. One that cannot be read is left out, as its item in the listing says why.
pub(crate) fn table(plugin: &mut Plugin<Inactive>) -> Table {
    let Some(view) = plugin.params() else {
        return Table(Box::default());
    };
    let params = view
        .iter()
        .enumerate()
        .filter_map(|(index, item)| item.ok().map(|declared| (index, declared)))
        .map(|(index, declared)| {
            let range = ParamRange::new(declared.min_value..=declared.max_value)
                .ok()
                .and_then(|range| match steps(index, &declared).ok()? {
                    None => Some(range),
                    Some(steps) => range.with_steps(steps).ok(),
                });
            Declared {
                id: declared.id,
                flags: flags(declared.flags),
                range,
                cookie: declared.cookie,
            }
        })
        .collect();
    Table(wanted::slot_order(params, |p: &Declared| p.id))
}

impl Table {
    /// What a push needs of the parameters, in slot order.
    pub(crate) fn slots(&self) -> Box<[ParamSlot]> {
        self.0
            .iter()
            .map(|p| {
                let mut slot = ParamSlot::new(p.id, p.flags);
                if p.range.is_none() {
                    slot.refused.get_or_insert(PushErrorKind::NoRange);
                }
                slot
            })
            .collect()
    }

    /// The two halves of the activated plugin's values. `events` is the most events one block carries.
    pub(crate) fn split(self, plugin: Plugin<Active>, events: usize) -> (Main, Wanted, ParamIn) {
        let listed = self
            .0
            .iter()
            .map(|p| Listed {
                id: p.id,
                flags: p.flags,
            })
            .collect();
        let (wanted, reader) = wanted::channel(listed);
        let audio = ParamIn {
            reader,
            params: self.0.clone(),
            events: EventList::with_capacity(events),
        };
        (
            Main {
                plugin,
                params: self.0,
            },
            wanted,
            audio,
        )
    }
}

impl ParamIn {
    /// The input list of a block of `frames` frames, and how many waiting values it stands for: give the count to
    /// [`delivered`](Self::delivered) once the plugin has taken the block.
    ///
    /// The waiting values come first, at offset 0, and then the pushed changes and notes by offset, a change before a
    /// note at one offset.
    pub(crate) fn block(
        &mut self,
        input: &BlockInput,
        frames: Samples,
    ) -> (Option<Events<'_, Event<'static>>>, usize) {
        self.reader.sweep();
        self.events.clear();
        let mut count = 0;
        for (slot, value) in self.reader.waiting(input.value_room()) {
            count += 1;
            push_value(&mut self.events, &self.params[slot], value, Samples::ZERO);
        }
        let mut points = input.points().iter().peekable();
        let mut notes = input.notes().iter().peekable();
        loop {
            let note_at = notes.peek().map(|t| t.offset);
            if let Some(point) = points.next_if(|p| note_at.is_none_or(|at| p.offset <= at)) {
                let param = &self.params[point.value.slot];
                push_value(&mut self.events, param, point.value.value, point.offset);
            } else if let Some(timed) = notes.next() {
                if let Some(event) = events_in::note(&timed.value) {
                    self.events.push(timed.offset, event);
                }
            } else {
                break;
            }
        }
        // Every offset is inside the block (`BlockInput::begin` checked the pushed ones, and 0 is inside every block the
        // binding takes), and they are in order.
        let events = self.events.as_slice();
        let events = (!events.is_empty())
            .then(|| Events::new(events, frames).ok())
            .flatten();
        (events, count)
    }

    pub(crate) fn delivered(&mut self, count: usize) {
        self.reader.delivered(count);
    }
}

/// Appends a value of `param`.
fn push_value(events: &mut EventList, param: &Declared, value: Normalized, offset: Samples) {
    // A value is never wanted, and a change never pushed, for a parameter with no range.
    let Some(range) = param.range else {
        return;
    };
    let event = ParamValue::new(param.id, range.unnormalize(value)).with_cookie(param.cookie);
    events.push(offset, events_in::value(event));
}

impl Main {
    fn view(&mut self, call: &str) -> Result<PluginParams<'_, Active>, Error> {
        self.plugin.params().ok_or_else(|| {
            Error::new(
                ErrorKind::Unsupported,
                format!("{call}: the plugin has no `clap.params`"),
            )
        })
    }

    fn range(&self, call: &str, slot: usize) -> Result<ParamRange, Error> {
        let param = &self.params[slot];
        param.range.ok_or_else(|| {
            Error::new(
                ErrorKind::Malformed,
                format!(
                    "{call}: parameter {} is declared with a range that is none",
                    param.id.get()
                ),
            )
        })
    }
}

impl ControllerBinding for Main {
    /// The layer's own typestate keeps the plugin from being busy.
    fn deactivate(self: Box<Self>) -> Result<Deactivated, Failed<Box<dyn ControllerBinding>>> {
        let Main { plugin, params } = *self;
        match plugin.deactivate() {
            Ok(plugin) => Ok(Deactivated {
                plugin: crate::Plugin::Clap(plugin),
                refused: None,
            }),
            Err(failed) => {
                let (plugin, error) = failed.into_parts();
                Err(Failed::new(
                    Box::new(Main { plugin, params }),
                    error_map::clap("deactivate: the plugin was not deactivated", error),
                ))
            }
        }
    }

    fn close(self: Box<Self>) -> Result<Closed, Failed<Box<dyn ControllerBinding>>> {
        let Main { plugin, params } = *self;
        match plugin.close() {
            Ok(closed) => Ok(Closed::clap(closed)),
            Err(failed) => {
                let (plugin, error) = failed.into_parts();
                Err(Failed::new(
                    Box::new(Main { plugin, params }),
                    error_map::clap("close: the plugin was not closed", error),
                ))
            }
        }
    }

    fn as_clap(&mut self) -> Option<&mut Plugin<Active>> {
        Some(&mut self.plugin)
    }

    fn params(&mut self) -> Vec<Result<ParamInfo, Error>> {
        listed(self.plugin.params())
    }

    /// CLAP hears of a value from the processor alone.
    fn send(&mut self, slot: usize, _: Listed, _: Normalized) -> Result<(), Error> {
        self.range("set", slot).map(drop)
    }

    fn reading(&mut self, slot: usize) -> Result<Reading, Error> {
        let range = self.range("value", slot)?;
        let id = self.params[slot].id;
        let plain = self.view("value")?.value(id).ok_or_else(|| {
            Error::new(
                ErrorKind::Refused,
                format!(
                    "value: the plugin gives no value for parameter {}",
                    id.get()
                ),
            )
        })?;
        // A value outside the range is brought to the nearer end, NaN to 0.
        let value = if plain.is_nan() {
            Normalized::clamped(0.0)
        } else {
            range
                .normalize(plain.clamp(range.start(), range.end()))
                .expect("a value clamped to a range is in it")
        };
        Ok(Reading {
            value,
            clamped: !range.contains(plain),
        })
    }

    fn to_plain(&mut self, slot: usize, value: Normalized) -> Result<f64, Error> {
        Ok(self.range("to_plain", slot)?.unnormalize(value))
    }

    fn to_normalized(&mut self, slot: usize, plain: f64) -> Result<Normalized, Error> {
        let range = self.range("to_normalized", slot)?;
        range.normalize(plain).map_err(|e| {
            Error::new(
                ErrorKind::InvalidInput,
                format!("to_normalized: {plain} is outside the parameter's range"),
            )
            .with_source(e)
        })
    }

    fn value_to_text(&mut self, slot: usize, value: Normalized) -> Result<String, Error> {
        let plain = self.range("value_to_text", slot)?.unnormalize(value);
        let id = self.params[slot].id;
        let mut text = [0; TEXT_BYTES];
        self.view("value_to_text")?
            .value_to_text(id, plain, &mut text)
            .map(str::to_owned)
            .ok_or_else(|| {
                Error::new(
                    ErrorKind::Refused,
                    format!(
                        "value_to_text: the plugin has no text for parameter {} at {plain}",
                        id.get()
                    ),
                )
            })
    }

    fn text_to_value(&mut self, slot: usize, text: &str) -> Result<Normalized, Error> {
        let range = self.range("text_to_value", slot)?;
        let id = self.params[slot].id;
        let plain = self
            .view("text_to_value")?
            .text_to_value(id, text)
            .map_err(|e| error_map::clap("text_to_value: the plugin did not read the text", e))?;
        range.normalize(plain).map_err(|e| {
            Error::new(
                ErrorKind::Malformed,
                format!("text_to_value: the plugin read {plain}, outside the parameter's range"),
            )
            .with_source(e)
        })
    }
}
