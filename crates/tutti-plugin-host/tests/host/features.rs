//! A format whose feature is off is `Unsupported` at the call, whatever the path holds.

#[cfg(not(feature = "clap"))]
#[test]
fn a_clap_load_without_the_clap_feature_is_unsupported() {
    use tutti_plugin_host::ErrorKind;

    use crate::support::{clap_id, load_absent};

    let error = load_absent(clap_id(), "host");
    assert_eq!(error.kind(), ErrorKind::Unsupported, "{error}");
    assert!(error.reason().starts_with("load: "), "{error}");
}

#[cfg(not(feature = "vst3"))]
#[test]
fn a_vst3_load_without_the_vst3_feature_is_unsupported() {
    use tutti_plugin_host::ErrorKind;

    use crate::support::{load_absent, vst3_id};

    let error = load_absent(vst3_id(), "host");
    assert_eq!(error.kind(), ErrorKind::Unsupported, "{error}");
    assert!(error.reason().starts_with("load: "), "{error}");
}
