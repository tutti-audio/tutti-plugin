//! A server built without ARA says so.

use tutti_plugin_client::RecvTimeoutError;
use tutti_plugin_client::tutti_ara::ErrorKind;

use crate::support::{FORMATS, LIMIT, PluginFiles, load, server};

#[test]
fn a_server_built_without_ara_answers_that_it_was() {
    let (plugin_files, server) = (PluginFiles::new(), server());
    for format in FORMATS {
        let plugin = load(&server, &plugin_files.shared(format));
        let Err(RecvTimeoutError::Failed(error)) = plugin.ara_factory().recv_timeout(LIMIT) else {
            panic!("a factory of a server without ARA");
        };
        assert_eq!(error.kind(), ErrorKind::Unsupported, "{error}");
        assert!(error.to_string().contains("without ARA"), "{error}");
    }
}
