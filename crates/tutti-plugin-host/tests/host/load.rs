use tutti_plugin_host::{ErrorKind, Plugin};
use tutti_plugin_types::{Host, PluginSource};

use crate::support::{absent, clap_id, failure, main_thread, vst3_id};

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

/// Every failure of a load ends with what was to be loaded, once, whichever step failed: here the format, the file and
/// the host's name.
#[test]
fn a_failed_load_names_the_plugin() {
    let path = absent().with_extension("clap");
    for (source, host) in [
        (PluginSource::new(absent()), "host"),
        (PluginSource::new(&path), "host"),
        (PluginSource::new(&path).with_id(clap_id()), "host"),
        (PluginSource::new(&path).with_id(clap_id()), "ho\0st"),
        (PluginSource::new(absent()).with_id(vst3_id()), "host"),
        (PluginSource::from(clap_id()), "host"),
    ] {
        let error =
            failure(Plugin::load(source.clone(), &Host::new(host, "1"), main_thread()).try_wait());
        let reason = error.reason();
        assert!(reason.starts_with("load: "), "{error}");
        if let Some(path) = source.path() {
            let path = path.display().to_string();
            assert_eq!(reason.matches(&path).count(), 1, "{error}");
        }
        if let Some(id) = source.id() {
            assert_eq!(reason.matches(&id.to_string()).count(), 1, "{error}");
        }
    }
}
