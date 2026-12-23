//! VST 3 has no call that has a plugin load a preset: a `.vstpreset` file holds a state, which
//! [`vstpreset`](crate::vstpreset) reads and the app restores.

use tutti_plugin_types::{Error, ErrorKind};

pub(crate) fn unsupported() -> Error {
    Error::new(
        ErrorKind::Unsupported,
        "load_preset: a VST 3 plugin loads no preset itself",
    )
}
