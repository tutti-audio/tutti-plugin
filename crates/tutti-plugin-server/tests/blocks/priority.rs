//! What a controller says of the real-time priority of its server's audio threads.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::time::Duration;

use tutti_plugin_types::ProcessMode;

use super::*;

/// The call the server makes, to ask it of this process.
#[path = "../../src/os/linux/priority.rs"]
mod os;

/// A server whose audio threads are refused real-time priority.
///
/// Its `rtprio` limit is zero, as an app or a system would set it. The system bus is out of its reach too, so no system
/// service can give what the limit refuses. A process with `CAP_SYS_NICE` is not held to the limit.
fn refused_server(plugin_files: &PluginFiles) -> Server {
    let program = plugin_files.path("server-without-rtprio");
    let script = format!(
        "#!/bin/sh\nulimit -r 0 || exit 1\nexport DBUS_SYSTEM_BUS_ADDRESS=unix:path=/nonexistent\n\
         exec '{SERVER}' \"$@\"\n"
    );
    fs::write(&program, script).expect("the script");
    fs::set_permissions(&program, fs::Permissions::from_mode(0o700)).expect("executable");
    Server::spawn(&program, Timeouts::new().with_spawn(LIMIT))
        .recv()
        .expect("the server starts")
}

/// A plugin that writes ones to its output, active in `mode`.
fn active(
    server: &Server,
    plugin_files: &PluginFiles,
    mode: ProcessMode,
) -> (Controller, Processor<f32>) {
    let release = plugin_files.path("release");
    Release(release.clone()).now();
    let wait = format!("wait-in-process({})", release.display());
    let mut plugin = load(server, &plugin_files.fault(Format::Clap, "priority", &wait));
    let mut setup = crate::fault::setup_of(&mut plugin);
    setup.mode = mode;
    get(plugin.activate::<f32>(setup))
}

#[test]
fn a_refused_priority_is_said_with_its_cause_and_the_plugin_still_runs() {
    let plugin_files = PluginFiles::new();
    let server = refused_server(&plugin_files);
    let (controller, mut processor) = active(&server, &plugin_files, ProcessMode::Realtime);
    let error = controller.realtime_error().expect("refused");
    assert_eq!(error.kind(), ErrorKind::Refused, "{error}");
    let cause = std::error::Error::source(error).expect("why").to_string();
    if cfg!(all(target_os = "linux", feature = "rtkit")) {
        // What each of the two answered.
        assert!(cause.starts_with("the system refused it ("), "{cause}");
        assert!(cause.contains("RealtimeKit did not give it: "), "{cause}");
        assert!(cause.contains("No such file or directory"), "{cause}");
    }

    let mut out = Output::new(&Default::default());
    let mut audio = [0.0; FRAMES];
    audio_thread(|| {
        send(&mut processor).expect("sent");
        receive(&mut processor, far(), &mut audio, &mut out)
    })
    .expect("a block");
    assert_eq!(audio, [1.0; FRAMES]);
    get(controller.close(processor));
}

/// Offline rendering does not ask for the priority, so there is nothing to refuse.
#[test]
fn an_offline_activation_has_no_refusal() {
    let plugin_files = PluginFiles::new();
    let server = refused_server(&plugin_files);
    let (controller, processor) = active(&server, &plugin_files, ProcessMode::Offline);
    assert!(controller.realtime_error().is_none());
    get(controller.close(processor));
}

/// Whether the priority is given depends on the machine: a server this process starts has this process's limits.
#[test]
fn a_server_that_may_have_the_priority_says_no_refusal() {
    let may = thread::spawn(|| os::realtime(Duration::from_millis(10)).is_ok())
        .join()
        .expect("the probe does not panic");
    let (plugin_files, server) = (PluginFiles::new(), server());
    let (controller, processor) = active(&server, &plugin_files, ProcessMode::Realtime);
    let refused = controller.realtime_error();
    if may {
        assert!(refused.is_none(), "{refused:?}");
    } else if let Some(error) = refused {
        assert_eq!(error.kind(), ErrorKind::Refused, "{error}");
    }
    get(controller.close(processor));
}
