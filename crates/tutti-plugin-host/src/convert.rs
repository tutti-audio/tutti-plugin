//! What a format declares, as the layer's values: the conversions both formats share. Each is exact or refused, never
//! rounded and never clamped; a value a format cannot say is an [`Error`] that names the call, the item and the
//! reason, and the format modules decide whether the item is skipped.

use std::num::NonZeroU32;

use tutti_buffers::ChannelCount;
use tutti_param::{ParamId, ParamRange};
use tutti_plugin_types::{Error, ErrorKind, InstanceId, ParamFlags, ParamInfo};

/// The bytes of raw event payload (system exclusive data and the like) one block carries, which `Capacity` has no field
/// for.
pub(crate) const EVENT_BYTES: usize = 64 * 1024;

/// An item a plugin declared and the layer could not read.
#[derive(Debug)]
pub(crate) struct Skipped {
    /// The item's position in the plugin's own list.
    pub(crate) index: usize,
    /// Why it could not be read.
    pub(crate) error: Error,
}

/// The items of a plugin's list that were read, and the ones that were skipped, in the plugin's order.
#[derive(Debug)]
pub(crate) struct Listing<T> {
    pub(crate) items: Vec<T>,
    pub(crate) skipped: Vec<Skipped>,
}

impl<T> Default for Listing<T> {
    fn default() -> Self {
        Listing {
            items: Vec::new(),
            skipped: Vec::new(),
        }
    }
}

impl<T> Listing<T> {
    /// Takes the item at `index`, or notes why it could not be read.
    pub(crate) fn push(&mut self, index: usize, item: Result<T, Error>) {
        match item {
            Ok(item) => self.items.push(item),
            Err(error) => self.skipped.push(Skipped { index, error }),
        }
    }

    /// The items read; each item skipped is reported as one `tracing` event of `call` for the plugin `instance`.
    ///
    /// The event is the count of piece 15 until the layer has its own: `skipped` is the item's index in the plugin's
    /// list and `reason` its error with the causes after it.
    pub(crate) fn report(self, instance: InstanceId, call: &str) -> Vec<T> {
        for skipped in &self.skipped {
            tracing::warn!(
                instance = instance.0,
                call,
                skipped = skipped.index,
                reason = %chain(&skipped.error),
                "the plugin declared an item the layer could not read, and skips it"
            );
        }
        self.items
    }
}

/// An error and its causes, one after the other.
fn chain(error: &Error) -> String {
    let mut text = error.to_string();
    let mut cause = std::error::Error::source(error);
    while let Some(next) = cause {
        text.push_str(": ");
        text.push_str(&next.to_string());
        cause = next.source();
    }
    text
}

/// What a format declares of one parameter, in the plugin's own unit.
#[derive(Debug, Clone)]
pub(crate) struct Declared {
    /// The parameter's position in the plugin's list.
    pub(crate) index: usize,
    pub(crate) id: ParamId,
    pub(crate) name: String,
    pub(crate) group: Vec<String>,
    /// The least and the greatest plain value.
    pub(crate) ends: (f64, f64),
    /// The steps of a stepped parameter; `None` for a continuous one or one of a single value.
    pub(crate) steps: Option<NonZeroU32>,
    pub(crate) default: f64,
    pub(crate) flags: ParamFlags,
}

/// Describes the parameter `declared` of `call`'s list: the range over its ends with its steps, and its default.
///
/// Nothing is rounded or clamped: a step count that does not divide the span and a default outside the range each
/// refuse the item with [`ErrorKind::Malformed`], the range's or the info's own error as the cause.
pub(crate) fn param_info(call: &str, declared: Declared) -> Result<ParamInfo, Error> {
    let Declared {
        index,
        id,
        name,
        group,
        ends,
        steps,
        default,
        flags,
    } = declared;
    let malformed = |what: String| {
        Error::new(
            ErrorKind::Malformed,
            format!("{call}: parameter {index} `{name}` {what}"),
        )
    };
    let range = ParamRange::new(ends.0..=ends.1).map_err(|e| {
        malformed(format!("has no range over {}..={}", ends.0, ends.1)).with_source(e)
    })?;
    let range = match steps {
        None => range,
        Some(n) => range.with_steps(n).map_err(|e| {
            malformed(format!("has {n} steps that its range cannot have")).with_source(e)
        })?,
    };
    ParamInfo::new(id, name.clone(), group, range, default, flags)
        .map_err(|e| malformed("has a default its range does not hold".to_owned()).with_source(e))
}

/// A channel count the plugin declared, or [`ErrorKind::Malformed`] naming `what` when it is more than a bus holds.
pub(crate) fn channel_count(call: &str, what: &str, count: u32) -> Result<ChannelCount, Error> {
    ChannelCount::try_from(count).map_err(|e| {
        Error::new(
            ErrorKind::Malformed,
            format!("{call}: {what} declares {count} channels, more than a channel count holds"),
        )
        .with_source(e)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gain(ends: (f64, f64), steps: Option<NonZeroU32>, default: f64) -> Result<ParamInfo, Error> {
        param_info(
            "params",
            Declared {
                index: 0,
                id: ParamId::new(0),
                name: "Gain".to_owned(),
                group: vec![],
                ends,
                steps,
                default,
                flags: ParamFlags::empty(),
            },
        )
    }

    #[test]
    fn a_stepped_parameter_has_the_steps_it_declares() {
        let steps = NonZeroU32::new(3);
        assert_eq!(gain((0.0, 3.0), steps, 1.0).unwrap().range().steps(), steps);
        assert_eq!(gain((0.0, 3.0), None, 1.0).unwrap().range().steps(), None);
    }

    #[test]
    fn a_range_that_is_not_one_and_a_default_outside_it_are_malformed_with_their_cause() {
        for error in [
            gain((1.0, 0.0), None, 0.5).unwrap_err(),
            gain((0.0, 1.0), NonZeroU32::new(49), 0.5).unwrap_err(),
            gain((0.0, 1.0), None, 2.0).unwrap_err(),
            gain((2.0, 2.0), NonZeroU32::new(2), 2.0).unwrap_err(),
        ] {
            assert_eq!(error.kind(), ErrorKind::Malformed, "{error}");
            assert!(std::error::Error::source(&error).is_some(), "{error}");
        }
    }

    #[test]
    fn a_count_past_what_a_channel_count_holds_is_refused_naming_the_port() {
        assert_eq!(
            channel_count("ports", "audio input port 0", 64)
                .unwrap()
                .count(),
            64
        );
        let error = channel_count("ports", "audio input port 0", 65536).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Malformed);
        assert!(
            error
                .reason()
                .starts_with("ports: audio input port 0 declares 65536"),
            "{error}"
        );
    }
}
