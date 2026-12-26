//! VST 3's errors in the layer's vocabulary, as [`crate::error_map`] has them.

use tutti_plugin_types::{Error, ErrorKind};

/// The layer's kind for VST 3's. `WrongState` (a call out of order) is `Refused`, as CLAP's
/// out-of-order kinds are.
pub(crate) fn vst3_kind(kind: tutti_vst3::ErrorKind) -> ErrorKind {
    use tutti_vst3::ErrorKind as K;
    match kind {
        K::Gone => ErrorKind::Gone,
        K::Busy => ErrorKind::Busy,
        K::InvalidInput => ErrorKind::InvalidInput,
        K::WrongThread => ErrorKind::WrongThread,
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

/// VST 3's error, with `reason` (what the layer was doing, `"<call>: ..."`) and the binding's error
/// as the cause.
pub(crate) fn vst3(reason: impl Into<String>, error: tutti_vst3::Error) -> Error {
    Error::new(vst3_kind(error.kind()), reason).with_source(error)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_vst3_kind_has_the_layers_kind() {
        use tutti_vst3::ErrorKind as K;
        for (binding, layer) in [
            (K::Refused, ErrorKind::Refused),
            (K::Gone, ErrorKind::Gone),
            (K::Busy, ErrorKind::Busy),
            (K::InvalidInput, ErrorKind::InvalidInput),
            (K::WrongThread, ErrorKind::WrongThread),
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
