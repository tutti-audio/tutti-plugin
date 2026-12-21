//! The bindings' errors in the layer's vocabulary. A mapped error's reason says what the layer was doing
//! (`"<call>: <what could not be done>"`) and the binding's error is only its `source()`, so a chain printer shows the
//! binding's words once.

use tutti_plugin_db::Format;
use tutti_plugin_types::{Error, ErrorKind};

/// What a build without `format`'s feature answers to a call for that format.
pub(crate) fn unsupported(call: &str, format: Format) -> Error {
    let (name, feature) = match format {
        Format::Clap => ("CLAP", "clap"),
        _ => ("VST 3", "vst3"),
    };
    Error::new(
        ErrorKind::Unsupported,
        format!("{call}: this build does not host {name} plugins (the `{feature}` feature is off)"),
    )
}

/// The layer's kind for CLAP's.
///
/// `NotProcessing` and `AlreadyProcessing` are calls out of order, which the layer's typestate does not let an app
/// make; they are `Refused` so a binding that raised one is still a failure the app sees.
#[cfg(feature = "clap")]
pub(crate) fn clap_kind(kind: tutti_clap::ErrorKind) -> ErrorKind {
    use tutti_clap::ErrorKind as K;
    match kind {
        K::Gone => ErrorKind::Gone,
        K::Busy => ErrorKind::Busy,
        K::InvalidInput => ErrorKind::InvalidInput,
        K::MainThread => ErrorKind::MainThread,
        K::Incompatible => ErrorKind::Incompatible,
        K::NotFound => ErrorKind::NotFound,
        K::Unsupported => ErrorKind::Unsupported,
        K::Malformed => ErrorKind::Malformed,
        K::Panicked => ErrorKind::Panicked,
        K::Io => ErrorKind::Io,
        _ => ErrorKind::Refused,
    }
}

/// The layer's kind for VST 3's. `WrongState` (a call out of order) is `Refused`, as CLAP's out-of-order kinds are.
#[cfg(feature = "vst3")]
pub(crate) fn vst3_kind(kind: tutti_vst3::ErrorKind) -> ErrorKind {
    use tutti_vst3::ErrorKind as K;
    match kind {
        K::Gone => ErrorKind::Gone,
        K::Busy => ErrorKind::Busy,
        K::InvalidInput => ErrorKind::InvalidInput,
        K::MainThread => ErrorKind::MainThread,
        K::Incompatible => ErrorKind::Incompatible,
        K::NotFound => ErrorKind::NotFound,
        K::Unsupported => ErrorKind::Unsupported,
        K::Malformed => ErrorKind::Malformed,
        K::OutOfMemory => ErrorKind::OutOfMemory,
        K::Panicked => ErrorKind::Panicked,
        K::Io => ErrorKind::Io,
        _ => ErrorKind::Refused,
    }
}

/// CLAP's error, with `reason` (what the layer was doing, `"<call>: ..."`) and the binding's error as the cause.
#[cfg(feature = "clap")]
pub(crate) fn clap(reason: impl Into<String>, error: tutti_clap::Error) -> Error {
    Error::new(clap_kind(error.kind()), reason).with_source(error)
}

/// VST 3's error, with `reason` (what the layer was doing, `"<call>: ..."`) and the binding's error as the cause.
#[cfg(feature = "vst3")]
pub(crate) fn vst3(reason: impl Into<String>, error: tutti_vst3::Error) -> Error {
    Error::new(vst3_kind(error.kind()), reason).with_source(error)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_format_that_is_off_is_unsupported_and_names_the_call_and_the_feature() {
        for (format, feature) in [(Format::Clap, "clap"), (Format::Vst3, "vst3")] {
            let error = unsupported("load", format);
            assert_eq!(error.kind(), ErrorKind::Unsupported);
            assert!(error.reason().starts_with("load: "), "{error}");
            assert!(error.reason().contains(feature), "{error}");
        }
    }

    #[cfg(feature = "clap")]
    #[test]
    fn each_clap_kind_has_the_layers_kind() {
        use tutti_clap::ErrorKind as K;
        for (binding, layer) in [
            (K::Refused, ErrorKind::Refused),
            (K::Gone, ErrorKind::Gone),
            (K::Busy, ErrorKind::Busy),
            (K::NotProcessing, ErrorKind::Refused),
            (K::AlreadyProcessing, ErrorKind::Refused),
            (K::InvalidInput, ErrorKind::InvalidInput),
            (K::MainThread, ErrorKind::MainThread),
            (K::Incompatible, ErrorKind::Incompatible),
            (K::NotFound, ErrorKind::NotFound),
            (K::Unsupported, ErrorKind::Unsupported),
            (K::Malformed, ErrorKind::Malformed),
            (K::Panicked, ErrorKind::Panicked),
            (K::Io, ErrorKind::Io),
        ] {
            assert_eq!(clap_kind(binding), layer, "{binding}");
        }
    }

    #[cfg(feature = "vst3")]
    #[test]
    fn each_vst3_kind_has_the_layers_kind() {
        use tutti_vst3::ErrorKind as K;
        for (binding, layer) in [
            (K::Refused, ErrorKind::Refused),
            (K::Gone, ErrorKind::Gone),
            (K::Busy, ErrorKind::Busy),
            (K::NotProcessing, ErrorKind::Refused),
            (K::AlreadyProcessing, ErrorKind::Refused),
            (K::InvalidInput, ErrorKind::InvalidInput),
            (K::MainThread, ErrorKind::MainThread),
            (K::Incompatible, ErrorKind::Incompatible),
            (K::NotFound, ErrorKind::NotFound),
            (K::Unsupported, ErrorKind::Unsupported),
            (K::Malformed, ErrorKind::Malformed),
            (K::WrongState, ErrorKind::Refused),
            (K::OutOfMemory, ErrorKind::OutOfMemory),
            (K::Panicked, ErrorKind::Panicked),
            (K::Io, ErrorKind::Io),
        ] {
            assert_eq!(vst3_kind(binding), layer, "{binding}");
        }
    }
}
