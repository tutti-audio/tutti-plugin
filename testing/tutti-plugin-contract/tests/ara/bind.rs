//! The factory, the bind, its refusals and the playback renderer, each case in both hostings.

use tutti_plugin_contract::{Format, Rig};
use tutti_plugin_host::State;
use tutti_plugin_host::tutti_ara::{self, Companion, ErrorKind, Roles};

use crate::hosting::{Hosting, Plugin, run_a_block};
use crate::support::{FACTORY_ID, REGION, document, shell, test_plugin};

const RENDERER: Roles = Roles::PLAYBACK_RENDERER;

/// Each case as two tests, one per hosting.
macro_rules! both_hostings {
    ($($case:ident),* $(,)?) => {
        mod in_process {
            $(
                #[test]
                fn $case() {
                    super::$case(&crate::hosting::Hosting::InProcess);
                }
            )*
        }

        mod server {
            $(
                #[test]
                fn $case() {
                    super::$case(&crate::hosting::Hosting::server());
                }
            )*
        }
    };
}

both_hostings!(
    a_plugin_gives_its_own_factory,
    a_plugin_without_ara_has_no_factory,
    a_bound_plugin_renders_regions_across_an_activation,
    a_plugin_is_bound_once,
    a_bind_after_an_activation_is_refused,
    a_bind_after_a_restore_or_an_editor_is_refused,
    a_plugin_without_ara_is_not_bound,
    a_bound_value_is_refused_by_the_other_formats_plugin,
);

fn companion(format: Format) -> Companion {
    match format {
        Format::Clap => Companion::Clap,
        Format::Vst3 => Companion::Vst3,
    }
}

/// The shell's stereo ports each way: the VST 3 shell has one, the CLAP shell none.
fn ports(format: Format) -> usize {
    match format {
        Format::Clap => 0,
        Format::Vst3 => 1,
    }
}

#[track_caller]
fn refused<T>(result: Result<T, tutti_ara::Error>, kind: ErrorKind, why: &str) {
    let Err(error) = result else {
        panic!("not refused");
    };
    assert_eq!(error.kind(), kind, "{error}");
    assert!(error.to_string().contains(why), "{error}");
}

fn a_plugin_gives_its_own_factory(hosting: &Hosting) {
    let rig = Rig::ara_shell();
    for &format in Format::ALL {
        let plugin = shell(hosting, &rig, format);
        let factory = plugin
            .ara_factory()
            .expect("readable")
            .expect("the test plugin has ARA");
        assert_eq!(factory.factory_id(), FACTORY_ID);
        assert_eq!(factory.companion(), companion(format));
        plugin.close();
    }
}

fn a_plugin_without_ara_has_no_factory(hosting: &Hosting) {
    let rig = Rig::new();
    for &format in Format::ALL {
        let plugin = test_plugin(hosting, &rig, format);
        let factory = plugin.ara_factory().expect("readable");
        assert!(factory.is_none(), "{format}");
        plugin.close();
    }
}

fn a_bound_plugin_renders_regions_across_an_activation(hosting: &Hosting) {
    let rig = Rig::ara_shell();
    for &format in Format::ALL {
        let mut plugin = shell(hosting, &rig, format);
        let (init, document) = document(&plugin);
        let roles = RENDERER | Roles::EDITOR_RENDERER;
        let mut bound = plugin
            .bind_ara(&document, Roles::all(), roles)
            .expect("a bind");
        assert_eq!(bound.assigned(), roles);
        // The plugin keeps the controller.
        let Err((mut document, busy)) = document.close() else {
            panic!("closed while the plugin lives");
        };
        assert_eq!(busy.kind(), tutti_ara::ErrorKind::Busy, "{busy}");

        let mut renderer = plugin.ara_playback_renderer(&mut bound).expect("a view");
        renderer.add_region(REGION).expect("add");
        refused(
            renderer.add_region(REGION),
            ErrorKind::InvalidInput,
            "already",
        );

        let (controller, mut processor) = plugin.activate();
        run_a_block(ports(format), &mut processor);
        // The editor renderer is for an active plugin too.
        let mut editor = bound.editor_renderer().expect("the role");
        editor.add_region(REGION).expect("add while active");
        editor.remove_region(REGION).expect("remove while active");
        let mut plugin = controller.deactivate(processor);

        let mut renderer = plugin.ara_playback_renderer(&mut bound).expect("a view");
        renderer.remove_region(REGION).expect("remove");
        refused(
            renderer.remove_region(REGION),
            ErrorKind::InvalidInput,
            "remove a playback region",
        );
        plugin.close();
        let mut edit = document.edit();
        edit.destroy_playback_region(REGION);
        edit.finish();
        assert!(document.close().is_ok(), "nothing keeps it");
        init.close();
    }
}

fn a_plugin_is_bound_once(hosting: &Hosting) {
    let rig = Rig::ara_shell();
    for &format in Format::ALL {
        let mut plugin = shell(hosting, &rig, format);
        let (_init, document) = document(&plugin);
        let _bound = plugin
            .bind_ara(&document, RENDERER, RENDERER)
            .expect("a bind");
        refused(
            plugin.bind_ara(&document, RENDERER, RENDERER),
            ErrorKind::InvalidInput,
            "past its bind point",
        );
        plugin.close();
    }
}

fn a_bind_after_an_activation_is_refused(hosting: &Hosting) {
    let rig = Rig::ara_shell();
    for &format in Format::ALL {
        let plugin = shell(hosting, &rig, format);
        let (_init, document) = document(&plugin);
        let (controller, processor) = plugin.activate();
        let mut plugin = controller.deactivate(processor);
        refused(
            plugin.bind_ara(&document, RENDERER, RENDERER),
            ErrorKind::InvalidInput,
            "past its bind point",
        );
        plugin.close();
    }
}

/// The CLAP shell has no state and no editor, so these two are VST 3's here; the contract's `bind_point` cases have
/// both formats.
fn a_bind_after_a_restore_or_an_editor_is_refused(hosting: &Hosting) {
    let rig = Rig::ara_shell();
    let after = |use_it: fn(&mut Plugin)| {
        let mut plugin = shell(hosting, &rig, Format::Vst3);
        let (_init, document) = document(&plugin);
        use_it(&mut plugin);
        refused(
            plugin.bind_ara(&document, RENDERER, RENDERER),
            ErrorKind::InvalidInput,
            "past its bind point",
        );
        plugin.close();
    };
    after(|plugin| plugin.restore(&State::new(vec![1])));
    // The shell makes no view, and was asked for one all the same.
    after(Plugin::ask_for_an_editor);
}

fn a_plugin_without_ara_is_not_bound(hosting: &Hosting) {
    let shells = Rig::ara_shell();
    let test_plugins = Rig::new();
    for &format in Format::ALL {
        let of_the_format = shell(hosting, &shells, format);
        let (_init, document) = document(&of_the_format);
        let mut plugin = test_plugin(hosting, &test_plugins, format);
        let why = match format {
            Format::Clap => "no ARA plug-in extension",
            Format::Vst3 => "no IPlugInEntryPoint2",
        };
        refused(
            plugin.bind_ara(&document, RENDERER, RENDERER),
            ErrorKind::Unsupported,
            why,
        );
        plugin.close();
        of_the_format.close();
    }
}

fn a_bound_value_is_refused_by_the_other_formats_plugin(hosting: &Hosting) {
    let rig = Rig::ara_shell();
    for (bound_to, other) in [(Format::Clap, Format::Vst3), (Format::Vst3, Format::Clap)] {
        let mut plugin = shell(hosting, &rig, bound_to);
        let mut other = shell(hosting, &rig, other);
        let (_init, document) = document(&plugin);
        let mut bound = plugin
            .bind_ara(&document, RENDERER, RENDERER)
            .expect("a bind");
        refused(
            other.ara_playback_renderer(&mut bound),
            ErrorKind::InvalidInput,
            "not the instance",
        );
        plugin.close();
        other.close();
    }
}
