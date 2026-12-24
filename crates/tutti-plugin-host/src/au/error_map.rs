//! Audio Unit errors as the crate's.

use tutti_plugin_types::{Error, ErrorKind};

pub(crate) fn au_kind(kind: tutti_au::ErrorKind) -> ErrorKind {
    use tutti_au::ErrorKind as K;
    match kind {
        // The unit's own process ended.
        K::Invalidated | K::Gone => ErrorKind::Gone,
        K::Busy => ErrorKind::Busy,
        K::InvalidInput => ErrorKind::InvalidInput,
        K::Unsupported => ErrorKind::Unsupported,
        K::Malformed => ErrorKind::Malformed,
        _ => ErrorKind::Refused,
    }
}

pub(crate) fn au(reason: impl Into<String>, error: tutti_au::Error) -> Error {
    Error::new(au_kind(error.kind()), reason).with_source(error)
}
