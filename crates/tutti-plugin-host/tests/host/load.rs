use tutti_plugin_db::Format;
use tutti_plugin_host::{ErrorKind, Host, Load};

use crate::support::{clap_id, file, main_thread, vst3_id};

#[test]
fn an_id_of_one_format_for_a_file_of_another_is_invalid_input() {
    for (format, id) in [(Format::Clap, vst3_id()), (Format::Vst3, clap_id())] {
        let error = Load::new(&file(format), &id, Host::new("host", "1"))
            .run(main_thread())
            .unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidInput, "{error}");
        assert!(error.reason().starts_with("load: "), "{error}");
    }
}

/// The load owns copies: the file and the id it was made from are free to go.
#[test]
fn a_load_is_a_value_that_outlives_what_it_was_made_from() {
    let load = {
        let file = file(Format::Clap);
        let id = clap_id();
        Load::new(&file, &id, Host::new("host", "1"))
    };
    let error = load.run(main_thread()).unwrap_err();
    assert_ne!(error.kind(), ErrorKind::InvalidInput, "{error}");
}

#[cfg(feature = "clap")]
#[test]
fn a_clap_file_that_is_not_there_is_an_io_error_with_the_bindings_cause() {
    let error = Load::new(&file(Format::Clap), &clap_id(), Host::new("host", "1"))
        .run(main_thread())
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Io, "{error}");
    assert!(std::error::Error::source(&error).is_some(), "{error}");
}

#[cfg(feature = "vst3")]
#[test]
fn a_vst3_file_that_is_not_there_is_an_io_error_with_the_bindings_cause() {
    let error = Load::new(&file(Format::Vst3), &vst3_id(), Host::new("host", "1"))
        .run(main_thread())
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Io, "{error}");
    assert!(std::error::Error::source(&error).is_some(), "{error}");
}

#[cfg(feature = "clap")]
#[test]
fn a_host_name_with_a_nul_is_invalid_input_before_the_library_is_opened() {
    let error = Load::new(&file(Format::Clap), &clap_id(), Host::new("ho\0st", "1"))
        .run(main_thread())
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::InvalidInput, "{error}");
}

#[cfg(any(feature = "clap", feature = "vst3"))]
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
    let error = Load::new(&file(Format::Clap), &clap_id(), Host::new("host", "1"))
        .run(main_thread())
        .unwrap_err();
    reason_does_not_repeat_the_cause(&error);
}

#[cfg(feature = "vst3")]
#[test]
fn a_vst3_error_does_not_repeat_its_cause_in_its_reason() {
    let error = Load::new(&file(Format::Vst3), &vst3_id(), Host::new("host", "1"))
        .run(main_thread())
        .unwrap_err();
    reason_does_not_repeat_the_cause(&error);
}
