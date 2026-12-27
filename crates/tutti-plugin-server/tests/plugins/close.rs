//! Close, and what a drop closes. The test plugin names the objects of its library that have ended in what each living
//! one saves.

use tutti_plugin_client::Plugin;
use tutti_plugin_client::tutti_plugin_types::LogSeverity;
use tutti_plugin_db::Format;
use tutti_plugin_types::StatePurpose;

use crate::script::{VALUES, saved, state};
use crate::support::*;

/// Saves `witness` until the library has `ended` ended objects, and gives their serial numbers.
fn ended(witness: &mut Plugin, ended: usize) -> Vec<u32> {
    let started = std::time::Instant::now();
    loop {
        let found: Vec<u32> = saved(witness).farewells.iter().map(|f| f.serial).collect();
        if found.len() >= ended {
            return found;
        }
        assert!(started.elapsed() < LIMIT, "no object ended: {found:?}");
    }
}

#[test]
fn a_closed_plugin_is_gone_from_the_server_and_answers_what_its_end_said() {
    let (plugin_files, server) = (PluginFiles::new(), server());
    for format in FORMATS {
        let file = plugin_files.shared(format);
        let mut witness = load(&server, &file);
        let mut plugin = load(&server, &file);
        // Script bit 23, CLAP only: `destroy` logs its last message.
        get(plugin.restore(&state(1 << 23, VALUES), StatePurpose::Project));
        let serial = saved(&mut plugin).serial;

        let closed = get(plugin.close());
        assert!(
            closed.stop_error.is_none(),
            "{format}: {:?}",
            closed.stop_error
        );
        let logs: Vec<_> = closed
            .plugin_logs
            .iter()
            .map(|log| (log.severity, log.text.as_str()))
            .collect();
        match format {
            Format::Clap => assert_eq!(logs, [(LogSeverity::Warning, "tutti.shared is destroyed")]),
            _ => assert_eq!(logs, []),
        }
        assert!(ended(&mut witness, 1).contains(&serial), "{format}");
    }
}

#[test]
fn a_dropped_plugin_is_closed_and_so_is_one_nobody_takes() {
    let (plugin_files, server) = (PluginFiles::new(), server());
    for format in FORMATS {
        let file = plugin_files.shared(format);
        let mut witness = load(&server, &file);

        let mut plugin = load(&server, &file);
        let serial = saved(&mut plugin).serial;
        drop(plugin);
        // All of the plugin's objects, as one request ends them: a VST 3 plugin is two.
        let first = ended(&mut witness, 1);
        assert!(first.contains(&serial), "{format}");

        // The reply is dropped before the plugin it would give exists.
        drop(server.load(file.source(), &host()));
        let both = 2 * first.len();
        assert_eq!(ended(&mut witness, both).len(), both, "{format}");
    }
}
