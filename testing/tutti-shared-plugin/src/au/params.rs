//! The parameter tree.

use std::ptr::NonNull;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use block2::RcBlock;
use objc2::rc::Retained;
use objc2_audio_toolbox::{
    AUParameter, AUParameterAutomationEventType as Event, AUParameterNode, AUParameterTree,
    AUValue, AudioUnitParameterOptions as Options, AudioUnitParameterUnit as Unit,
};
use objc2_foundation::{NSArray, NSString, ns_string};

use super::render::Shared;
use crate::core::spec::{self, PARAMS};
use crate::core::trigger;

/// What of the script changes how the parameters are declared.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Declared {
    malformed_param: bool,
    manual_gain: bool,
    flat_hidden: bool,
}

impl Declared {
    pub(super) fn of(shared: &Shared) -> Declared {
        let script = shared.core.script();
        Declared {
            malformed_param: script.malformed_param,
            manual_gain: script.manual_gain,
            flat_hidden: script.flat_hidden,
        }
    }
}

fn parameter(index: usize, declared: Declared) -> Retained<AUParameter> {
    let p = &PARAMS[index];
    let id = p.id;
    let identifier = ["gain", "mode", "meter", "hidden", "script", "tone"][index];
    let mut flags = Options::Flag_IsReadable;
    if p.read_only {
        flags |= Options::Flag_MeterReadOnly;
    } else {
        flags |= Options::Flag_IsWritable;
    }
    if id == spec::HIDDEN || (id == spec::GAIN && declared.manual_gain) {
        flags |= Options::Flag_NonRealTime;
    }
    let unit = match id {
        spec::MODE | spec::SCRIPT => Unit::Indexed,
        spec::GAIN => Unit::Decibels,
        _ => Unit::Generic,
    };
    let (min, max) = match id {
        // Ends out of order, which no range holds.
        spec::MODE if declared.malformed_param => (p.max, p.min),
        spec::HIDDEN if declared.flat_hidden => (0.5, 0.5),
        _ => (p.min, p.max),
    };
    // SAFETY: a new parameter with a value of each property's type.
    unsafe {
        AUParameterTree::createParameterWithIdentifier_name_address_min_max_unit_unitName_flags_valueStrings_dependentParameters(
            &NSString::from_str(identifier),
            &NSString::from_str(p.name),
            u64::from(id),
            min as AUValue,
            max as AUValue,
            unit,
            None,
            flags,
            None,
            None,
        )
    }
}

fn node(parameter: Retained<AUParameter>) -> Retained<AUParameterNode> {
    Retained::into_super(parameter)
}

/// The tree of the parameters in id order, `Tone` in the groups `Voices` and `Filter`, which reads and writes `shared`.
pub(super) fn tree(
    shared: &Arc<Shared>,
    declared: Declared,
    script_set: impl Fn() + 'static,
) -> Retained<AUParameterTree> {
    let mut children: Vec<Retained<AUParameterNode>> = (0..spec::TONE as usize)
        .map(|index| node(parameter(index, declared)))
        .collect();
    // SAFETY: new nodes, each put in one place.
    let voices = unsafe {
        let filter = AUParameterTree::createGroupWithIdentifier_name_children(
            ns_string!("filter"),
            ns_string!("Filter"),
            &NSArray::from_retained_slice(&[node(parameter(spec::TONE as usize, declared))]),
        );
        AUParameterTree::createGroupWithIdentifier_name_children(
            ns_string!("voices"),
            ns_string!("Voices"),
            &NSArray::from_retained_slice(&[Retained::into_super(filter)]),
        )
    };
    children.push(Retained::into_super(voices));

    let observed = Arc::clone(shared);
    let observe = RcBlock::new(move |parameter: NonNull<AUParameter>, value: AUValue| {
        // SAFETY: a live parameter of this tree.
        let address = unsafe { parameter.as_ref().address() };
        // What the unit publishes is the value it has, rounded to the parameter's 32 bits.
        if !observed.publishing.load(Ordering::Relaxed) {
            observed.core.set_plain(address as u32, f64::from(value));
            // A host in this process restores the script by setting `Script`, which is to edit
            // nothing under `EDIT_AT_SET`.
            let asks = match observed.core.trigger() {
                trigger::EDIT_AT_SET => spec::MODE,
                _ => spec::SCRIPT,
            };
            if address as u32 == asks {
                script_set();
            }
        }
    });
    let provided = Arc::clone(shared);
    let provide = RcBlock::new(move |parameter: NonNull<AUParameter>| -> AUValue {
        // SAFETY: as above.
        let address = unsafe { parameter.as_ref().address() };
        provided
            .core
            .reported_plain(address as u32)
            .unwrap_or_default() as AUValue
    });
    let to_text = RcBlock::new(|parameter: NonNull<AUParameter>, value: *const AUValue| {
        // SAFETY: a live parameter, and a value or null for the current one.
        let value = unsafe {
            value
                .as_ref()
                .map_or_else(|| parameter.as_ref().value(), |v| *v)
        };
        let text = Retained::autorelease_ptr(NSString::from_str(&format!("{value:.3}")));
        NonNull::new(text).expect("a string")
    });
    let read = Arc::clone(shared);
    let from_text = RcBlock::new(
        move |parameter: NonNull<AUParameter>, text: NonNull<NSString>| -> AUValue {
            // SAFETY: a live parameter and string.
            let (address, text) =
                unsafe { (parameter.as_ref().address(), text.as_ref().to_string()) };
            if address == u64::from(spec::TONE) && read.core.script().wild_tone {
                return 40_000.0;
            }
            // A unit cannot refuse a text: what it cannot read is no number.
            text.trim().parse().unwrap_or(f32::NAN)
        },
    );
    // SAFETY: new nodes, and blocks of the types the properties state, which the tree copies.
    unsafe {
        let tree =
            AUParameterTree::createTreeWithChildren(&NSArray::from_retained_slice(&children));
        tree.setImplementorValueObserver(RcBlock::as_ptr(&observe));
        tree.setImplementorValueProvider(RcBlock::as_ptr(&provide));
        tree.setImplementorStringFromValueCallback(RcBlock::as_ptr(&to_text));
        tree.setImplementorValueFromStringCallback(RcBlock::as_ptr(&from_text));
        publish(&tree, shared, || 0);
        tree
    }
}

/// Gives `tree` the values the unit has, each change stamped by `host_time`. An `AUParameter` answers with the last value set on it,
/// and asks its provider only as one is set, so a value the unit changes by itself is set here.
pub(super) fn publish(tree: &AUParameterTree, shared: &Shared, host_time: fn() -> u64) {
    shared.publishing.store(true, Ordering::Relaxed);
    // SAFETY: the unit's own parameters, read and written on the main thread.
    unsafe {
        for parameter in tree.allParameters().iter() {
            let address = parameter.address() as u32;
            // The script is a test's own control of the unit, which no control of a user's is: publishing it would tell
            // the host of an edit at every state the test loads.
            if address == spec::SCRIPT {
                continue;
            }
            let Some(value) = shared.core.reported_plain(address) else {
                continue;
            };
            let value = value as AUValue;
            if parameter.value() != value {
                parameter.setValue_originator_atHostTime_eventType(
                    value,
                    std::ptr::null_mut(),
                    host_time(),
                    Event::Value,
                );
            }
        }
    }
    shared.publishing.store(false, Ordering::Relaxed);
}
