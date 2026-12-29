use tutti_plugin_host::{ErrorKind, Plugin};
use tutti_plugin_types::Host;

use crate::support::{failure, main_thread};

#[test]
fn a_file_whose_name_says_no_format_needs_an_id() {
    let host = Host::new("host", "1");
    let error = failure(Plugin::load("nothing.txt", &host, main_thread()).try_wait());
    assert_eq!(error.kind(), ErrorKind::InvalidInput, "{error}");
}

#[test]
fn an_answer_is_there_once() {
    let mut reply = Plugin::load("nothing.txt", &Host::new("host", "1"), main_thread());
    assert_eq!(failure(reply.try_wait()).kind(), ErrorKind::InvalidInput);
    assert_eq!(failure(reply.try_wait()).kind(), ErrorKind::Gone);
}
