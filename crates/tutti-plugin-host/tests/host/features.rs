//! A format whose feature is off is `Unsupported` at the call, whatever the file holds.

#[cfg(not(feature = "clap"))]
#[test]
fn a_clap_load_without_the_clap_feature_is_unsupported() {
    use tutti_plugin_db::Format;
    use tutti_plugin_host::{ErrorKind, Host, Load};

    use crate::support::{clap_id, file, main_thread};

    let error = Load::new(&file(Format::Clap), &clap_id(), Host::new("host", "1"))
        .run(main_thread())
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Unsupported, "{error}");
    assert!(error.reason().starts_with("load: "), "{error}");
}

#[cfg(not(feature = "vst3"))]
#[test]
fn a_vst3_load_without_the_vst3_feature_is_unsupported() {
    use tutti_plugin_db::Format;
    use tutti_plugin_host::{ErrorKind, Host, Load};

    use crate::support::{file, main_thread, vst3_id};

    let error = Load::new(&file(Format::Vst3), &vst3_id(), Host::new("host", "1"))
        .run(main_thread())
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Unsupported, "{error}");
    assert!(error.reason().starts_with("load: "), "{error}");
}
