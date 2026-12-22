use tutti_plugin_host::{ErrorKind, Host, Load};

#[cfg(feature = "vst3")]
use crate::support::vst3_id;
use crate::support::{absent, clap_id, main_thread};

/// The load owns copies: the path and the id it was made from are free to go.
#[test]
fn a_load_is_a_value_that_outlives_what_it_was_made_from() {
    let load = {
        let path = absent();
        let id = clap_id();
        Load::new(path.as_path(), &id, Host::new("host", "1"))
    };
    let error = load.run(main_thread()).unwrap_err();
    assert_ne!(error.kind(), ErrorKind::InvalidInput, "{error}");
}

#[cfg(feature = "clap")]
#[test]
fn a_clap_file_that_is_not_there_is_an_io_error_with_the_bindings_cause() {
    let error = Load::new(absent(), &clap_id(), Host::new("host", "1"))
        .run(main_thread())
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Io, "{error}");
    assert!(std::error::Error::source(&error).is_some(), "{error}");
}

#[cfg(feature = "vst3")]
#[test]
fn a_vst3_file_that_is_not_there_is_an_io_error_with_the_bindings_cause() {
    let error = Load::new(absent(), &vst3_id(), Host::new("host", "1"))
        .run(main_thread())
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Io, "{error}");
    assert!(std::error::Error::source(&error).is_some(), "{error}");
}

#[cfg(feature = "clap")]
#[test]
fn a_host_name_with_a_nul_is_invalid_input_before_the_library_is_opened() {
    let error = Load::new(absent(), &clap_id(), Host::new("ho\0st", "1"))
        .run(main_thread())
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::InvalidInput, "{error}");
}

/// A reason says what the layer was doing; the binding's words are the cause and are not printed twice.
fn reason_does_not_repeat_the_cause(error: &tutti_plugin_host::Error) {
    let cause = std::error::Error::source(error)
        .expect("a cause")
        .to_string();
    assert!(!cause.is_empty());
    assert!(
        !error.reason().contains(&cause),
        "{} / {cause}",
        error.reason()
    );
}

#[cfg(feature = "clap")]
#[test]
fn a_clap_error_does_not_repeat_its_cause_in_its_reason() {
    let error = Load::new(absent(), &clap_id(), Host::new("host", "1"))
        .run(main_thread())
        .unwrap_err();
    reason_does_not_repeat_the_cause(&error);
}

#[cfg(feature = "vst3")]
#[test]
fn a_vst3_error_does_not_repeat_its_cause_in_its_reason() {
    let error = Load::new(absent(), &vst3_id(), Host::new("host", "1"))
        .run(main_thread())
        .unwrap_err();
    reason_does_not_repeat_the_cause(&error);
}
