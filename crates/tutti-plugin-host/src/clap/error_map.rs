//! CLAP's errors in the layer's vocabulary, as [`crate::error_map`] has them.

use tutti_plugin_types::{Error, ErrorKind};

/// The layer's kind for CLAP's.
pub(crate) fn clap_kind(kind: tutti_clap::ErrorKind) -> ErrorKind {
    use tutti_clap::ErrorKind as K;
    match kind {
        K::Gone => ErrorKind::Gone,
        K::Busy => ErrorKind::Busy,
        K::InvalidInput => ErrorKind::InvalidInput,
        K::WrongThread => ErrorKind::WrongThread,
        K::Incompatible => ErrorKind::Incompatible,
        K::NotFound => ErrorKind::NotFound,
        K::Unsupported => ErrorKind::Unsupported,
        K::Malformed => ErrorKind::Malformed,
        K::Panicked => ErrorKind::Panicked,
        K::Io => ErrorKind::Io,
        _ => ErrorKind::Refused,
    }
}

/// CLAP's error, with `reason` (what the layer was doing, `"<call>: ..."`) and the binding's error
/// as the cause.
pub(crate) fn clap(reason: impl Into<String>, error: tutti_clap::Error) -> Error {
    Error::new(clap_kind(error.kind()), reason).with_source(error)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_clap_kind_has_the_layers_kind() {
        use tutti_clap::ErrorKind as K;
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
            (K::Panicked, ErrorKind::Panicked),
            (K::Io, ErrorKind::Io),
        ] {
            assert_eq!(clap_kind(binding), layer, "{binding}");
        }
    }
}
