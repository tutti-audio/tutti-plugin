//! VST 3 parameter values. VST 3 speaks normalized values and keeps the plain domain and the text to itself, so every
//! conversion is the edit controller's. A value set is told to the controller at the call (the controller does not hear
//! of it from the processor), and the processor gives it to the plugin as a point at offset 0.

use arrayvec::ArrayVec;
use tutti_plugin_types::{Error, ErrorKind, ParamFlags, ParamId, ParamInfo, Setup};
use tutti_units::Normalized;
use tutti_vst3::{Active, Inactive, ParamPoint, ParamQueue, Plugin, PluginParams};

use crate::controller::{ControllerBinding, Reading};
use crate::error_map;
use crate::reader::Reader;
use crate::vst3::params::{flags, listed, units};
use crate::wanted::{self, Listed, Wanted};
use crate::{Closed, Deactivated, Failed};

/// The parameters whose changes one block carries, which `Capacity` has no field for.
pub(crate) const PARAM_QUEUES: usize = 128;

/// The main thread's half of a VST 3 activation.
pub(crate) struct Main {
    pub(crate) plugin: Plugin<Active>,
    /// In slot order.
    ids: Box<[ParamId]>,
}

/// The audio thread's half of the values.
pub(crate) struct ParamIn {
    reader: Reader,
    /// In slot order.
    params: Box<[ParamId]>,
    /// The ids and points of one block, as many as one block carries, each id with its one point.
    ids: Box<[ParamId]>,
    points: Box<[ParamPoint]>,
}

/// The parameters of an activation, read before the plugin is activated.
pub(crate) struct Table(Box<[Listed]>);

/// The parameters the controller declares. One that cannot be read is left out, as its item in the listing says why.
pub(crate) fn table(plugin: &mut Plugin<Inactive>) -> Table {
    let Some(view) = plugin.params() else {
        return Table(Box::default());
    };
    let params = view
        .iter()
        .filter_map(Result::ok)
        .map(|declared| Listed {
            id: declared.id,
            flags: flags(declared.flags),
        })
        .collect();
    Table(wanted::slot_order(params, |p: &Listed| p.id))
}

impl Table {
    /// The two halves of the activated plugin's values.
    pub(crate) fn split(self, plugin: Plugin<Active>, setup: &Setup) -> (Main, Wanted, ParamIn) {
        let ids: Box<[ParamId]> = self.0.iter().map(|p| p.id).collect();
        let points = usize::try_from(setup.capacity.points.get()).unwrap_or(usize::MAX);
        let most = PARAM_QUEUES.min(points).min(ids.len());
        let (wanted, reader) = wanted::channel(self.0);
        let audio = ParamIn {
            reader,
            params: ids.clone(),
            ids: vec![ParamId::new(0); most].into_boxed_slice(),
            points: vec![ParamPoint::new(0, Normalized::clamped(0.0)); most].into_boxed_slice(),
        };
        (Main { plugin, ids }, wanted, audio)
    }
}

impl ParamIn {
    /// The queues of one block, and how many waiting values they stand for: give the count to
    /// [`delivered`](Self::delivered) once the plugin has taken the block.
    pub(crate) fn block(&mut self) -> (ArrayVec<ParamQueue<'_>, PARAM_QUEUES>, usize) {
        self.reader.sweep();
        let mut len = 0;
        for (slot, value) in self.reader.waiting(self.ids.len()) {
            self.ids[len] = self.params[slot];
            self.points[len] = ParamPoint::new(0, value);
            len += 1;
        }
        // The lists hold no more than `PARAM_QUEUES`, so the queues fit.
        let queues = self
            .ids
            .iter()
            .zip(&self.points)
            .take(len)
            .map(|(&id, point)| ParamQueue::new(id, std::slice::from_ref(point)))
            .collect();
        (queues, len)
    }

    pub(crate) fn delivered(&mut self, count: usize) {
        self.reader.delivered(count);
    }
}

impl Main {
    fn view(&mut self, call: &str) -> Result<PluginParams<'_, Active>, Error> {
        self.plugin.params().ok_or_else(|| {
            Error::new(
                ErrorKind::Unsupported,
                format!("{call}: the plugin has no edit controller"),
            )
        })
    }
}

/// The binding's `error` for `call` on the parameter `id`.
fn refused(call: &str, id: ParamId, error: tutti_vst3::Error) -> Error {
    error_map::vst3(format!("{call}: parameter {}", id.get()), error)
}

impl ControllerBinding for Main {
    /// A plugin that refuses `setActive(false)` is deactivated all the same, and its refusal is beside the plugin.
    fn deactivate(self: Box<Self>) -> Result<Deactivated, Failed<Box<dyn ControllerBinding>>> {
        let Main { plugin, ids } = *self;
        match plugin.deactivate() {
            Ok(deactivated) => Ok(Deactivated {
                plugin: crate::Plugin::Vst3(deactivated.plugin.into_inactive()),
                refused: deactivated
                    .refused
                    .map(|e| error_map::vst3("deactivate: the plugin refused setActive(false)", e)),
            }),
            Err(failed) => {
                let (plugin, error) = failed.into_parts();
                Err(Failed::new(
                    Box::new(Main { plugin, ids }),
                    error_map::vst3("deactivate: the plugin was not deactivated", error),
                ))
            }
        }
    }

    fn close(self: Box<Self>) -> Result<Closed, Failed<Box<dyn ControllerBinding>>> {
        let Main { plugin, ids } = *self;
        match plugin.close() {
            Ok(closed) => Ok(Closed::vst3(closed)),
            Err(failed) => {
                let (plugin, error) = failed.into_parts();
                Err(Failed::new(
                    Box::new(Main { plugin, ids }),
                    error_map::vst3("close: the plugin was not closed", error),
                ))
            }
        }
    }

    fn as_vst3(&mut self) -> Option<&mut Plugin<Active>> {
        Some(&mut self.plugin)
    }

    fn params(&mut self) -> Vec<Result<ParamInfo, Error>> {
        let units = units(self.plugin.units());
        listed(self.plugin.params(), &units)
    }

    /// Tells the controller. The header has a host bracket a change to a parameter that is neither automatable,
    /// read-only nor hidden in `beginEditFromHost` and `endEditFromHost`, when the controller has that interface. A
    /// read-only or hidden one is refused before this call.
    fn send(&mut self, slot: usize, listed: Listed, value: Normalized) -> Result<(), Error> {
        let id = self.ids[slot];
        let mut view = self.view("set")?;
        let bracket = !listed.flags.contains(ParamFlags::AUTOMATABLE)
            && match view.begin_edit(id) {
                Ok(()) => true,
                Err(e) if e.kind() == tutti_vst3::ErrorKind::Unsupported => false,
                Err(e) => return Err(refused("set", id, e)),
            };
        let set = view.set_value(id, value).map_err(|e| refused("set", id, e));
        if bracket && let Err(error) = view.end_edit(id) {
            // The value was set or refused already; no app can act on a refused end of an edit.
            tracing::debug!(%error, "the controller refused to end a host's edit");
        }
        set
    }

    fn reading(&mut self, slot: usize) -> Result<Reading, Error> {
        let id = self.ids[slot];
        let value = self
            .view("value")?
            .value(id)
            .map_err(|e| refused("value", id, e))?;
        let checked = Normalized::new(value);
        Ok(Reading {
            value: checked.unwrap_or(Normalized::clamped(value)),
            clamped: checked.is_none(),
        })
    }

    fn to_plain(&mut self, slot: usize, value: Normalized) -> Result<f64, Error> {
        let id = self.ids[slot];
        let view = self.view("to_plain")?;
        let plain = view
            .to_plain(id, value)
            .map_err(|e| refused("to_plain", id, e))?;
        // The ends the controller answers for 0 and 1, in either order.
        let range = view
            .plain_range(id)
            .map_err(|e| refused("to_plain", id, e))?;
        if range.contains(&plain) {
            Ok(plain)
        } else {
            Err(Error::new(
                ErrorKind::Malformed,
                format!(
                    "to_plain: parameter {}: the controller answered {plain}, outside its range {range:?}",
                    id.get()
                ),
            ))
        }
    }

    fn to_normalized(&mut self, slot: usize, plain: f64) -> Result<Normalized, Error> {
        let id = self.ids[slot];
        self.view("to_normalized")?
            .to_normalized(id, plain)
            .map_err(|e| refused("to_normalized", id, e))
    }

    fn value_to_text(&mut self, slot: usize, value: Normalized) -> Result<String, Error> {
        let id = self.ids[slot];
        self.view("value_to_text")?
            .value_to_text(id, value)
            .map_err(|e| refused("value_to_text", id, e))
    }

    fn text_to_value(&mut self, slot: usize, text: &str) -> Result<Normalized, Error> {
        let id = self.ids[slot];
        self.view("text_to_value")?
            .text_to_value(id, text)
            .map_err(|e| refused("text_to_value", id, e))
    }
}
