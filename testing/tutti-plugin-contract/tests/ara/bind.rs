//! The factory, the bind, its refusals and the playback renderer.

use tutti_buffers::{ChannelCount, Planes, PlanesMut};
use tutti_plugin_contract::{Format, Rig};
use tutti_plugin_host::tutti_ara::{self, Companion, ErrorKind, Roles};
use tutti_plugin_host::{Controller, Output, Plugin, Process, Processor};
use tutti_units::Samples;

use crate::support::{
    FACTORY_ID, FRAMES, REGION, close, document, main_thread, setup, shell, witness,
};

const RENDERER: Roles = Roles::PLAYBACK_RENDERER;

fn companion(format: Format) -> Companion {
    match format {
        #[cfg(feature = "clap")]
        Format::Clap => Companion::Clap,
        #[cfg(feature = "vst3")]
        Format::Vst3 => Companion::Vst3,
    }
}

#[track_caller]
fn refused<T: std::fmt::Debug>(result: Result<T, tutti_ara::Error>, kind: ErrorKind, why: &str) {
    let error = result.expect_err("refused");
    assert_eq!(error.kind(), kind, "{error}");
    assert!(error.to_string().contains(why), "{error}");
}

fn activate(mut plugin: Plugin) -> (Controller, Processor<f32>) {
    let setup = setup(&mut plugin);
    plugin
        .activate::<f32>(setup)
        .unwrap_or_else(|e| panic!("the plugin does not activate: {e:?}"))
}

fn deactivate(controller: Controller, processor: Processor<f32>) -> Plugin {
    controller
        .deactivate(processor)
        .unwrap_or_else(|e| panic!("deactivate: {e:?}"))
        .plugin
}

/// One block over the shell's ports: the VST 3 shell has one stereo port each way, the CLAP shell none.
fn run_a_block(format: Format, processor: &mut Processor<f32>) {
    let ports = match format {
        #[cfg(feature = "clap")]
        Format::Clap => 0,
        #[cfg(feature = "vst3")]
        Format::Vst3 => 1,
    };
    let input = vec![0.0_f32; 2 * FRAMES];
    let mut output = vec![0.0_f32; 2 * FRAMES * ports];
    let ins: Vec<_> = (0..ports)
        .map(|_| Planes::new(&input, ChannelCount::STEREO).expect("planes"))
        .collect();
    let mut outs: Vec<_> = output
        .chunks_mut(2 * FRAMES)
        .map(|port| PlanesMut::new(port, ChannelCount::STEREO).expect("planes"))
        .collect();
    let call = Process::<f32>::new(Samples::new(FRAMES))
        .audio_in(&ins)
        .audio_out(&mut outs);
    let mut out = Output::new(&Default::default());
    // Another thread than the plugin's, as an audio callback's is.
    std::thread::scope(|scope| {
        scope
            .spawn(|| processor.process(call, &mut out).expect("a block runs"))
            .join()
            .expect("the block's thread");
    });
}

#[test]
fn a_plugin_gives_its_own_factory() {
    let rig = Rig::ara_shell();
    for &format in Format::ALL {
        let plugin = shell(&rig, format);
        let factory = plugin
            .ara_factory(main_thread())
            .expect("readable")
            .expect("the test plugin has ARA");
        assert_eq!(factory.factory_id(), FACTORY_ID);
        assert_eq!(factory.companion(), companion(format));
        close(plugin);
    }
}

#[test]
fn a_plugin_without_ara_has_no_factory() {
    let rig = Rig::new();
    for &format in Format::ALL {
        let plugin = witness(&rig, format);
        let factory = plugin.ara_factory(main_thread()).expect("readable");
        assert!(factory.is_none(), "{format}");
        close(plugin);
    }
}

#[test]
fn a_bound_plugin_renders_regions_across_an_activation() {
    let rig = Rig::ara_shell();
    for &format in Format::ALL {
        let mut plugin = shell(&rig, format);
        let (init, document) = document(&plugin);
        let roles = RENDERER | Roles::EDITOR_RENDERER;
        let mut bound = plugin
            .bind_ara(&document, Roles::all(), roles)
            .expect("a bind");
        assert_eq!(bound.assigned(), roles);
        // The plugin keeps the controller.
        let (mut document, busy) = document
            .close(main_thread())
            .expect_err("the plugin lives")
            .into_parts();
        assert_eq!(busy.kind(), tutti_ara::ErrorKind::Busy, "{busy}");

        let mut renderer = plugin.ara_playback_renderer(&mut bound).expect("a view");
        renderer.add_region(REGION).expect("add");
        refused(
            renderer.add_region(REGION),
            ErrorKind::InvalidInput,
            "already",
        );

        let (controller, mut processor) = activate(plugin);
        run_a_block(format, &mut processor);
        // The editor renderer is for an active plugin too.
        let mut editor = bound.editor_renderer().expect("the role");
        editor.add_region(REGION).expect("add while active");
        editor.remove_region(REGION).expect("remove while active");
        let mut plugin = deactivate(controller, processor);

        let mut renderer = plugin.ara_playback_renderer(&mut bound).expect("a view");
        renderer.remove_region(REGION).expect("remove");
        refused(
            renderer.remove_region(REGION),
            ErrorKind::InvalidInput,
            "remove a playback region",
        );
        close(plugin);
        let mut edit = document.edit().expect("an edit cycle");
        edit.destroy_playback_region(REGION).expect("destroy");
        edit.finish();
        document.close(main_thread()).expect("nothing keeps it");
        init.close(main_thread()).expect("uninitialize");
    }
}

#[test]
fn a_plugin_is_bound_once() {
    let rig = Rig::ara_shell();
    for &format in Format::ALL {
        let mut plugin = shell(&rig, format);
        let (_init, document) = document(&plugin);
        let _bound = plugin
            .bind_ara(&document, RENDERER, RENDERER)
            .expect("a bind");
        refused(
            plugin.bind_ara(&document, RENDERER, RENDERER),
            ErrorKind::InvalidInput,
            "past its bind point",
        );
        close(plugin);
    }
}

#[test]
fn a_bind_after_an_activation_is_refused() {
    let rig = Rig::ara_shell();
    for &format in Format::ALL {
        let plugin = shell(&rig, format);
        let (_init, document) = document(&plugin);
        let (controller, processor) = activate(plugin);
        let mut plugin = deactivate(controller, processor);
        refused(
            plugin.bind_ara(&document, RENDERER, RENDERER),
            ErrorKind::InvalidInput,
            "past its bind point",
        );
        close(plugin);
    }
}

/// The CLAP shell has no state and no editor, so these two are VST 3's here; the contract's `bind_point` cases have
/// both formats.
#[cfg(feature = "vst3")]
#[test]
fn a_bind_after_a_restore_or_an_editor_is_refused() {
    use tutti_plugin_host::State;

    let rig = Rig::ara_shell();
    let after = |use_it: fn(&mut Plugin)| {
        let mut plugin = shell(&rig, Format::Vst3);
        let (_init, document) = document(&plugin);
        use_it(&mut plugin);
        refused(
            plugin.bind_ara(&document, RENDERER, RENDERER),
            ErrorKind::InvalidInput,
            "past its bind point",
        );
        close(plugin);
    };
    after(|plugin| plugin.restore(&State::new(vec![1])).expect("restore"));
    // The shell makes no view, and was asked for one all the same.
    after(|plugin| assert!(plugin.editor().is_none()));
}

#[test]
fn a_plugin_without_ara_is_not_bound() {
    let shells = Rig::ara_shell();
    let witnesses = Rig::new();
    for &format in Format::ALL {
        let of_the_format = shell(&shells, format);
        let (_init, document) = document(&of_the_format);
        let mut plugin = witness(&witnesses, format);
        let why = match format {
            #[cfg(feature = "clap")]
            Format::Clap => "no ARA plug-in extension",
            #[cfg(feature = "vst3")]
            Format::Vst3 => "no IPlugInEntryPoint2",
        };
        refused(
            plugin.bind_ara(&document, RENDERER, RENDERER),
            ErrorKind::Unsupported,
            why,
        );
        close(plugin);
        close(of_the_format);
    }
}

#[cfg(all(feature = "clap", feature = "vst3"))]
#[test]
fn a_bound_value_is_refused_by_the_other_formats_plugin() {
    let rig = Rig::ara_shell();
    for (bound_to, other) in [(Format::Clap, Format::Vst3), (Format::Vst3, Format::Clap)] {
        let mut plugin = shell(&rig, bound_to);
        let mut other = shell(&rig, other);
        let (_init, document) = document(&plugin);
        let mut bound = plugin
            .bind_ara(&document, RENDERER, RENDERER)
            .expect("a bind");
        refused(
            other.ara_playback_renderer(&mut bound),
            ErrorKind::InvalidInput,
            "not the instance",
        );
        close(plugin);
        close(other);
    }
}
