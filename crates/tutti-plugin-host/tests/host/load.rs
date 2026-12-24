use tutti_plugin_db::PluginId;
use tutti_plugin_host::{ErrorKind, Plugin};
use tutti_plugin_types::Host;

#[cfg(feature = "clap")]
use crate::support::clap_id;
#[cfg(feature = "vst3")]
use crate::support::vst3_id;
use crate::support::{failure, load_absent, main_thread};

#[cfg(feature = "clap")]
#[test]
fn a_missing_clap_file_is_an_io_error() {
    let error = load_absent(clap_id(), "host");
    assert_eq!(error.kind(), ErrorKind::Io, "{error}");
    assert!(std::error::Error::source(&error).is_some(), "{error}");
}

#[cfg(feature = "vst3")]
#[test]
fn a_missing_vst3_file_is_an_io_error() {
    let error = load_absent(vst3_id(), "host");
    assert_eq!(error.kind(), ErrorKind::Io, "{error}");
    assert!(std::error::Error::source(&error).is_some(), "{error}");
}

#[cfg(feature = "clap")]
#[test]
fn a_host_name_with_a_nul_is_invalid_input() {
    let error = load_absent(clap_id(), "ho\0st");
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
    let error = load_absent(clap_id(), "host");
    reason_does_not_repeat_the_cause(&error);
}

#[cfg(feature = "vst3")]
#[test]
fn a_vst3_error_does_not_repeat_its_cause_in_its_reason() {
    let error = load_absent(vst3_id(), "host");
    reason_does_not_repeat_the_cause(&error);
}

#[test]
fn a_file_whose_name_says_no_format_needs_an_id() {
    let host = Host::new("host", "1");
    let error = failure(Plugin::load("nothing.txt", &host, main_thread()).try_recv());
    assert_eq!(error.kind(), ErrorKind::InvalidInput, "{error}");
}

/// Such a plugin is in a file, and the system does not find it by its id.
fn needs_a_file(id: PluginId) {
    let reply = Plugin::load(id, &Host::new("host", "1"), main_thread());
    let error = failure(reply.try_recv());
    assert_eq!(error.kind(), ErrorKind::InvalidInput, "{error}");
}

#[cfg(feature = "clap")]
#[test]
fn a_clap_id_alone_is_invalid_input() {
    needs_a_file(clap_id());
}

#[cfg(feature = "vst3")]
#[test]
fn a_vst3_id_alone_is_invalid_input() {
    needs_a_file(vst3_id());
}

#[test]
fn an_answer_is_there_once() {
    let reply = Plugin::load("nothing.txt", &Host::new("host", "1"), main_thread());
    assert_eq!(failure(reply.try_recv()).kind(), ErrorKind::InvalidInput);
    assert_eq!(failure(reply.try_recv()).kind(), ErrorKind::Gone);
}
