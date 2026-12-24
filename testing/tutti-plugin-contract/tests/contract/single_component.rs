//! What only the test plugin's own exports show (`tutti-vst3-test-plugin`), which a server's copy of it does not share:
//! in process alone. Each trial is a process of its own under nextest, and the exports' state is the process's.

use libloading::Library;
use tutti_plugin_contract::{Rig, spec};
use tutti_plugin_db::{ClassUid, PluginId};
use tutti_plugin_host::{Host, Plugin, PluginSource};
use tutti_plugin_types::{ErrorKind, State, StatePurpose};
use tutti_rt_main_thread::MainThreadMarker;

/// `blob::which::CONTROLLER`: what the controller's `setState` read.
const CONTROLLER: u32 = 2;
/// `call::GET_CONTROLLER_CLASS_ID`.
const GET_CONTROLLER_CLASS_ID: u32 = 3;
/// `kResultFalse`, the same on every system.
const RESULT_FALSE: i32 = 1;

fn load(rig: &Rig, class: [u8; 16]) -> (Plugin, Library) {
    let path = rig.single_component();
    let source = PluginSource::new(&path).with_id(PluginId::Vst3(ClassUid::from(class)));
    // SAFETY: the harness has no main thread, and the host takes the marker as proof only.
    let main = unsafe { MainThreadMarker::new_unchecked() };
    // SAFETY: the test plugin, whose initialisers do nothing a caller has to uphold.
    let library = unsafe { Library::new(rig.single_component_library()) }.expect("the library");
    let host = Host::new("contract", "1");
    let plugin = Plugin::load(source, &host, main)
        .try_recv()
        .expect("the plugin");
    (plugin, library)
}

pub(crate) fn reaches_the_controller() {
    let rig = Rig::new();
    let (mut plugin, library) = load(&rig, spec::SINGLE_COMPONENT);
    let mut state = State::new(0.25_f32.to_le_bytes().to_vec());
    state.controller = Some(b"editor".to_vec());
    plugin
        .restore(&state, StatePurpose::Project)
        .expect("a restore");
    // SAFETY: the export's signature.
    let received = unsafe {
        library.get::<unsafe extern "C" fn(u32, *mut u8, u32) -> i64>(b"tutti_test_received_state")
    }
    .expect("the export");
    let mut bytes = [0_u8; 16];
    // SAFETY: at most `cap` bytes are written to the buffer.
    let length = unsafe { received(CONTROLLER, bytes.as_mut_ptr(), 16) };
    assert_eq!(
        &bytes[..usize::try_from(length).expect("a state")],
        b"editor"
    );
    plugin.close().expect("closed");
}

/// The gain, whose component names no controller's class here.
pub(crate) fn no_edit_controller() {
    let rig = Rig::new();
    // SAFETY: as above.
    let library = unsafe { Library::new(rig.single_component_library()) }.expect("the library");
    // SAFETY: the export's signature.
    let set_result = unsafe { library.get::<extern "C" fn(u32, i32)>(b"tutti_test_set_result") }
        .expect("export");
    set_result(GET_CONTROLLER_CLASS_ID, RESULT_FALSE);
    let (mut plugin, _library) = load(&rig, *b"TUTTIVT3TESTGAIN");
    let mut state = plugin.save(StatePurpose::Project).expect("a save");
    assert_eq!(state.controller, None);
    state.controller = Some(Vec::new());
    let error = plugin
        .restore(&state, StatePurpose::Project)
        .expect_err("no edit controller");
    assert_eq!(error.kind(), ErrorKind::InvalidInput, "{error}");
    plugin.close().expect("closed");
}
