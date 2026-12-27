//! The app's audio workgroup, which the server's audio threads join. The fault plugin says whether its thread is in one:
//! it writes ones when it is and zeros when it is not.

use tutti_fault_plugin::new_workgroup;
use tutti_plugin_types::ProcessMode;

use super::*;

fn active(
    server: &Server,
    plugin_files: &PluginFiles,
    name: &str,
    mode: ProcessMode,
) -> (Controller, Processor<f32>) {
    let mut plugin = load(
        server,
        &plugin_files.fault(Format::Clap, name, "workgroup-in-process"),
    );
    let mut setup = crate::fault::setup_of(&mut plugin);
    setup.mode = mode;
    get(plugin.activate::<f32>(setup))
}

/// Whether the plugin's thread is in a workgroup in the next block.
fn is_joined(processor: &mut Processor<f32>) -> bool {
    let mut out = Output::new(&Default::default());
    let mut audio = [0.5; FRAMES];
    audio_thread(|| {
        send(processor).expect("sent");
        receive(processor, far(), &mut audio, &mut out)
    })
    .expect("a block");
    match audio[0] {
        0.0 => false,
        1.0 => true,
        other => panic!("the plugin wrote {other}"),
    }
}

#[test]
fn an_active_plugin_follows_the_apps_workgroup() {
    let (plugin_files, server) = (PluginFiles::new(), server());
    let (controller, mut processor) =
        active(&server, &plugin_files, "follows", ProcessMode::Realtime);
    assert!(!is_joined(&mut processor), "the app has set none");

    get(server.set_workgroup(Some(&new_workgroup())));
    assert!(is_joined(&mut processor));
    // Another device's: the thread leaves the first for it.
    get(server.set_workgroup(Some(&new_workgroup())));
    assert!(is_joined(&mut processor));
    get(server.set_workgroup(None));
    assert!(!is_joined(&mut processor));
    get(controller.close(processor));
}

#[test]
fn a_plugin_activated_later_joins() {
    let (plugin_files, server) = (PluginFiles::new(), server());
    get(server.set_workgroup(Some(&new_workgroup())));
    let (controller, mut processor) =
        active(&server, &plugin_files, "later", ProcessMode::Realtime);
    assert!(is_joined(&mut processor));
    get(controller.close(processor));
}

#[test]
fn an_offline_plugin_does_not_join() {
    let (plugin_files, server) = (PluginFiles::new(), server());
    get(server.set_workgroup(Some(&new_workgroup())));
    let (controller, mut processor) =
        active(&server, &plugin_files, "offline", ProcessMode::Offline);
    assert!(!is_joined(&mut processor));
    get(controller.close(processor));
}
