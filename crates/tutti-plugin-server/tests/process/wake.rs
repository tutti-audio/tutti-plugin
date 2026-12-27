//! The wake runs on the thread that completes the replies, with nothing locked: it may call into the client and drop
//! what it likes.

use std::sync::{Arc, Mutex, mpsc};

use tutti_plugin_client::{Plugin, Reply, Server, State, StatePurpose};
use tutti_plugin_db::Format;

use crate::support::*;

#[test]
fn a_wake_may_call_back_into_the_client() {
    let (plugin_files, server) = (PluginFiles::new(), Arc::new(server()));
    let file = plugin_files.shared(Format::Clap);
    let plugin: Arc<Mutex<Option<Plugin>>> = Arc::default();
    let (woke, wakes) = mpsc::channel();
    let host = {
        let (server, plugin, file) = (
            Arc::clone(&server),
            Arc::clone(&plugin),
            plugin_files.shared(Format::Vst3),
        );
        host().with_notify(move || {
            // Every kind of call, from the thread that completes the replies; none of them is waited on.
            assert!(server.exit_status().is_none());
            drop(server.load(file.source(), &host()));
            if let Some(plugin) = plugin.lock().unwrap().as_mut() {
                drop(plugin.ports());
            }
            let _ = woke.send(());
        })
    };
    let loaded = get(server.load(file.source(), &host)).0;
    wakes.recv_timeout(LIMIT).expect("the wake of the load");
    *plugin.lock().unwrap() = Some(loaded);
    let reply = plugin.lock().unwrap().as_mut().unwrap().params();
    get(reply);
    wakes.recv_timeout(LIMIT).expect("the wake came back");
}

#[test]
fn the_last_handle_may_be_dropped_inside_a_wake() {
    type Handles = (Server, Plugin, Reply<State>);
    let plugin_files = PluginFiles::new();
    let server = server();
    let file = plugin_files.shared(Format::Clap);
    let handles: Arc<Mutex<Option<Handles>>> = Arc::default();
    let (dropped, done) = mpsc::channel();
    let host = {
        let handles = Arc::clone(&handles);
        host().with_notify(move || {
            let last = handles.lock().unwrap().take();
            if last.is_some() {
                drop(last);
                let _ = dropped.send(());
            }
        })
    };
    let mut plugin = get(server.load(file.source(), &host)).0;
    {
        // Filled under the lock, so the wake of the save's answer finds all of it.
        let mut slot = handles.lock().unwrap();
        let reply = plugin.save(StatePurpose::Project);
        *slot = Some((server, plugin, reply));
    }
    done.recv_timeout(LIMIT)
        .expect("the drop inside the wake returned");
}

#[test]
fn a_notify_function_that_panics_does_not_stop_the_replies() {
    let (plugin_files, server) = (PluginFiles::new(), server());
    let file = plugin_files.shared(Format::Clap);
    let host = host().with_notify(|| panic!("a wake of the test's"));
    let mut plugin = get(server.load(file.source(), &host)).0;
    get(plugin.save(StatePurpose::Project));
    get(plugin.save(StatePurpose::Project));
}

/// An app that reads only when it is woken learns that its server is gone.
#[test]
fn the_end_of_the_server_wakes_the_host() {
    let (plugin_files, server) = (PluginFiles::new(), Arc::new(server()));
    let (woke, wakes) = mpsc::channel();
    let host = {
        let server = Arc::clone(&server);
        host().with_notify(move || {
            let _ = woke.send(server.exit_status().is_some());
        })
    };
    let mut plugin = get(server.load(plugin_files.shared(Format::Clap).source(), &host)).0;
    get(plugin.params());
    // With no call out, so that no answer wakes.
    server.kill();
    while !wakes
        .recv_timeout(LIMIT)
        .expect("no wake says the server ended")
    {}
}
