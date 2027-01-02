//! The parameters an Audio Unit lists.
//!
//! Apple's headers tell a host to know a parameter by its key path, as its address may change
//! between versions of the unit. The id is made from the path.

use std::collections::BTreeMap;
use std::num::NonZeroU32;
use std::sync::atomic::{AtomicU64, Ordering};

use tutti_au::{
    Parameter, ParameterAddress, ParameterFlags, ParameterUnit, Plugin, State as Activity,
};
use tutti_plugin_types::{
    Error, ErrorKind, ParamAccepts, ParamFlags, ParamId, ParamInfo, ParamRange, PushErrorKind,
};
use tutti_units::Normalized;

use crate::au::plugin::no_nul;
use crate::controller::ValueReading;
use crate::convert;
use crate::param_sender::{self, Param};

/// One parameter, as the unit declares it.
pub(crate) struct AuParam {
    pub(crate) id: ParamId,
    pub(crate) address: ParameterAddress,
    pub(crate) flags: ParamFlags,
    /// Whether a render may change it.
    is_real_time: bool,
    /// `None` when it declares none that holds a value.
    pub(crate) range: Option<ParamRange>,
    parameter: Parameter,
}

/// A range as a block reads it. The unit can move one while it plays, as a filter does whose
/// highest cutoff is a part of the sample rate, and says so on the main thread alone, also after
/// the activation it moved with.
pub(crate) struct BlockRange {
    /// The two ends, each the bits of an `f32`. Two NaNs where there is no range.
    ends: AtomicU64,
    is_stepped: bool,
}

impl BlockRange {
    pub(crate) fn new(param: &AuParam) -> BlockRange {
        BlockRange {
            ends: AtomicU64::new(packed(param.range)),
            is_stepped: param.range.is_some_and(|range| range.steps().is_some()),
        }
    }

    /// Relaxed, here and in [`load`](Self::load): one word that stands for itself.
    pub(crate) fn store(&self, range: Option<ParamRange>) {
        self.ends.store(packed(range), Ordering::Relaxed);
    }

    /// `None` for a parameter that has none.
    pub(crate) fn load(&self) -> Option<ParamRange> {
        let ends = self.ends.load(Ordering::Relaxed);
        let min = f64::from(f32::from_bits((ends >> 32) as u32));
        let max = f64::from(f32::from_bits(ends as u32));
        let range = ParamRange::new(min..=max).ok()?;
        match self.is_stepped.then(|| whole_steps(min, max)).flatten() {
            None => Some(range),
            Some(steps) => range.with_steps(steps).ok(),
        }
    }
}

fn packed(range: Option<ParamRange>) -> u64 {
    // The ends were `f32`s of the unit's.
    let (min, max) = range.map_or((f32::NAN, f32::NAN), |range| {
        (range.start() as f32, range.end() as f32)
    });
    (u64::from(min.to_bits()) << 32) | u64::from(max.to_bits())
}

/// The parameters in slot order.
pub(crate) struct Table(pub(crate) Box<[AuParam]>);

pub(crate) fn id(parameter: &Parameter) -> ParamId {
    ParamId::from_name(parameter.key_path())
}

fn flags(parameter: &Parameter) -> ParamFlags {
    let declared = parameter.flags();
    let is_writable = declared.contains(ParameterFlags::WRITABLE)
        && !declared.contains(ParameterFlags::METER_READ_ONLY);
    let mut flags = ParamFlags::empty();
    flags.set(ParamFlags::READ_ONLY, !is_writable);
    flags.set(
        ParamFlags::AUTOMATABLE,
        is_writable && !declared.contains(ParameterFlags::NON_REAL_TIME),
    );
    flags.set(ParamFlags::ENUM, parameter.unit() == ParameterUnit::Indexed);
    flags
}

fn ends(parameter: &Parameter) -> (f64, f64) {
    (
        f64::from(parameter.min_value()),
        f64::from(parameter.max_value()),
    )
}

/// The steps of a switch or a list, whose values are whole numbers.
fn steps(parameter: &Parameter) -> Option<NonZeroU32> {
    if !matches!(
        parameter.unit(),
        ParameterUnit::Indexed | ParameterUnit::Boolean
    ) {
        return None;
    }
    let (min, max) = ends(parameter);
    whole_steps(min, max)
}

fn whole_steps(min: f64, max: f64) -> Option<NonZeroU32> {
    let count = max - min;
    let is_whole = min.fract() == 0.0 && (1.0..=f64::from(u32::MAX)).contains(&count);
    // A whole number of a `u32`'s range.
    (is_whole && count.fract() == 0.0)
        .then(|| NonZeroU32::new(count as u32))
        .flatten()
}

impl AuParam {
    fn new(parameter: Parameter) -> AuParam {
        let (min, max) = ends(&parameter);
        let range = ParamRange::new(min..=max)
            .ok()
            .and_then(|range| match steps(&parameter) {
                None => Some(range),
                Some(steps) => range.with_steps(steps).ok(),
            });
        AuParam {
            id: id(&parameter),
            address: parameter.address(),
            flags: flags(&parameter),
            is_real_time: !parameter.flags().contains(ParameterFlags::NON_REAL_TIME),
            range,
            parameter,
        }
    }

    pub(crate) fn range(&self, call: &str) -> Result<ParamRange, Error> {
        self.range.ok_or_else(|| {
            Error::new(
                ErrorKind::Malformed,
                format!(
                    "{call}: parameter {} is declared with an invalid range",
                    self.id.get()
                ),
            )
        })
    }

    /// `value` of the unit's, brought to the nearer end of the range when it is outside, and NaN to
    /// 0.
    pub(crate) fn clamped(&self, value: f32) -> Option<ValueReading> {
        Some(ValueReading::new(&self.range?, f64::from(value)))
    }

    pub(crate) fn reading(&self) -> Result<ValueReading, Error> {
        let range = self.range("value")?;
        Ok(ValueReading::new(&range, f64::from(self.parameter.value())))
    }

    pub(crate) fn set(&self, value: Normalized) -> Result<(), Error> {
        let plain = self.range("set")?.unnormalize(value);
        self.parameter.set_value(plain as f32);
        Ok(())
    }

    pub(crate) fn to_plain(&self, value: Normalized) -> Result<f64, Error> {
        Ok(self.range("to_plain")?.unnormalize(value))
    }

    pub(crate) fn to_normalized(&self, plain: f64) -> Result<Normalized, Error> {
        self.range("to_normalized")?.normalize(plain).map_err(|e| {
            Error::new(
                ErrorKind::InvalidInput,
                format!("to_normalized: {plain} is outside the parameter's range"),
            )
            .with_source(e)
        })
    }

    pub(crate) fn value_to_text(&self, value: Normalized) -> Result<String, Error> {
        let plain = self.range("value_to_text")?.unnormalize(value);
        self.parameter.value_to_text(plain as f32).ok_or_else(|| {
            Error::new(
                ErrorKind::Refused,
                format!("value_to_text: parameter {} has no texts", self.id.get()),
            )
        })
    }

    pub(crate) fn text_to_value(&self, text: &str) -> Result<Normalized, Error> {
        let range = self.range("text_to_value")?;
        no_nul("text_to_value: the text holds a NUL", text)?;
        let plain = f64::from(self.parameter.text_to_value(text));
        range.normalize(plain).map_err(|e| {
            Error::new(
                ErrorKind::Malformed,
                format!("text_to_value: the plugin read {plain}, outside the parameter's range"),
            )
            .with_source(e)
        })
    }
}

impl Table {
    pub(crate) fn read<S: Activity>(unit: &Plugin<S>) -> Table {
        let params = unit.parameters().into_iter().map(AuParam::new).collect();
        Table(param_sender::slot_order(params, |p: &AuParam| p.id))
    }

    /// Takes the parameters the unit has now in place of those with the same ids. One it lists no
    /// more stays as it was. The processor uses the ranges read here too, and keeps the
    /// addresses of the activation.
    pub(crate) fn follow<S: Activity>(&mut self, unit: &Plugin<S>) {
        for now in Table::read(unit).0 {
            if let Ok(slot) = self.0.binary_search_by_key(&now.id, |p| p.id) {
                self.0[slot] = now;
            }
        }
    }

    pub(crate) fn find(&self, call: &str, id: ParamId) -> Result<&AuParam, Error> {
        self.0
            .binary_search_by_key(&id, |p| p.id)
            .map(|slot| &self.0[slot])
            .map_err(|_| param_sender::not_found(call, id))
    }

    pub(crate) fn at_address(&self, address: ParameterAddress) -> Option<&AuParam> {
        self.0.iter().find(|p| p.address == address)
    }

    /// The parameters as the main thread's half of the values' carrier has them.
    pub(crate) fn listed(&self) -> Box<[Param]> {
        let param = |p: &AuParam| Param {
            id: p.id,
            flags: p.flags,
        };
        self.0.iter().map(param).collect()
    }

    /// What each parameter takes on the audio thread.
    pub(crate) fn accepts(&self) -> Box<[ParamAccepts]> {
        let accepts = |p: &AuParam| {
            let mut accepts = ParamAccepts::new(p.id, p.flags);
            if p.range.is_none() {
                accepts.refused.get_or_insert(PushErrorKind::InvalidRange);
            }
            if !p.is_real_time {
                accepts.refused.get_or_insert(PushErrorKind::NotAutomatable);
            }
            accepts
        };
        self.0.iter().map(accepts).collect()
    }
}

/// The values a unit had when it was made. Apple's interface states no default value.
#[derive(Debug)]
pub(crate) struct Defaults(BTreeMap<ParamId, f32>);

impl Defaults {
    pub(crate) fn read(parameters: &[Parameter]) -> Defaults {
        Defaults(parameters.iter().map(|p| (id(p), p.value())).collect())
    }

    /// The parameters `unit` lists now. One it did not have when it was made has the value it has
    /// now as its default.
    pub(crate) fn list<S: Activity>(&self, unit: &Plugin<S>) -> Vec<Result<ParamInfo, Error>> {
        let mut paths: BTreeMap<ParamId, String> = BTreeMap::new();
        unit.parameters()
            .iter()
            .enumerate()
            .map(|(index, parameter)| {
                let path = parameter.key_path().to_owned();
                let id = id(parameter);
                if let Some(other) = paths.get(&id) {
                    return Err(Error::new(
                        ErrorKind::Malformed,
                        format!("params: parameter {index} `{path}` gets the same id as `{other}`"),
                    ));
                }
                paths.insert(id, path);
                self.describe(index, parameter)
            })
            .collect()
    }

    fn describe(&self, index: usize, parameter: &Parameter) -> Result<ParamInfo, Error> {
        let ends = ends(parameter);
        let default = self.0.get(&id(parameter)).copied();
        let default = f64::from(default.unwrap_or_else(|| parameter.value()));
        convert::param_info(
            "params",
            convert::Declared {
                index,
                id: id(parameter),
                name: parameter.name(),
                group: parameter.groups().to_vec(),
                ends,
                steps: steps(parameter),
                // `f64::clamp` panics on ends out of order; those are refused with the range.
                default: default.max(ends.0).min(ends.1),
                flags: flags(parameter),
            },
        )
    }
}
