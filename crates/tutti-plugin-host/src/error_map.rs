//! The bindings' errors in the layer's vocabulary. A mapped error's reason says what the layer was
//! doing (`"<call>: <what could not be done>"`) and the binding's error is only its `source()`, so
//! a chain printer shows the binding's words once.

use tutti_plugin_db::Format;
use tutti_plugin_types::{Error, ErrorKind};

/// What a build without `format`'s feature answers to a call for that format.
pub(crate) fn unsupported(call: &str, format: Format) -> Error {
    let (name, feature) = match format {
        Format::Clap => ("CLAP", "clap"),
        Format::Au => ("Audio Unit", "au"),
        _ => ("VST 3", "vst3"),
    };
    let reason = if format == Format::Au && !cfg!(target_os = "macos") {
        format!("{call}: Audio Units run on macOS only")
    } else {
        format!("{call}: this build does not host {name} plugins (the `{feature}` feature is off)")
    };
    Error::new(ErrorKind::Unsupported, reason)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_format_that_is_off_is_unsupported() {
        for (format, feature) in [(Format::Clap, "clap"), (Format::Vst3, "vst3")] {
            let error = unsupported("load", format);
            assert_eq!(error.kind(), ErrorKind::Unsupported);
            assert!(error.reason().starts_with("load: "), "{error}");
            assert!(error.reason().contains(feature), "{error}");
        }
    }
}
