//! What a format declares, as the layer's values: the conversions both formats share. Each is exact or refused, never
//! rounded and never clamped; a value a format cannot say is an [`Error`] that names the call, the item and the
//! reason.

use tutti_buffers::ChannelCount;
use tutti_plugin_types::{Error, ErrorKind};

/// A channel count the plugin declared, or [`ErrorKind::Malformed`] naming `what` when it is more than a channel count holds.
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

    #[test]
    fn a_count_past_what_a_channel_count_holds_is_refused_naming_the_port() {
        assert_eq!(
            channel_count("ports", "audio input port 0", 65535)
                .unwrap()
                .count(),
            65535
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
