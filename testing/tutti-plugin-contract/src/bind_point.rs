//! The cases of the bind point: which of the layer's calls still let a plugin be given the value it must have before
//! it is used (`Plugin::set_bound_value` of the binding, which ARA's bind goes through). The figures are the headers'.
//!
//! The witness and not the ARA test shell: the shell's CLAP side has no audio ports, so reading its ports passes
//! nothing.

use tutti_plugin_host::Plugin;
use tutti_shared_plugin::Window;

use crate::cases::{Case, Ctx, close, deactivate, load};
use crate::process::{layout, setup};
use crate::spec;

/// The cases of the bind point.
pub(crate) fn cases() -> Vec<(&'static str, Case)> {
    vec![
        ("a_load_leaves_the_bind_point_open", after_load),
        (
            "reading_params_notices_and_run_loop_leaves_the_bind_point_open",
            after_reads,
        ),
        ("reading_the_ports_and_the_bind_point", after_ports),
        ("a_restore_passes_the_bind_point", after_restore),
        ("an_editor_passes_the_bind_point", after_editor),
        ("an_activation_passes_the_bind_point", after_activation),
    ]
}

/// Whether the plugin still takes a bound value. This uses the slot up, so it is asked once per plugin.
fn is_open(plugin: &mut Plugin) -> bool {
    let value = Box::new(());
    #[cfg(feature = "clap")]
    if let Some(clap) = plugin.as_clap() {
        return answer(clap.set_bound_value(value).map_err(|e| e.to_string()));
    }
    #[cfg(feature = "vst3")]
    if let Some(vst3) = plugin.as_vst3() {
        return answer(vst3.set_bound_value(value).map_err(|e| e.to_string()));
    }
    unreachable!("a plugin of a format that is on")
}

/// Open when the value was taken; closed only when the refusal says the point is passed.
fn answer(taken: Result<(), String>) -> bool {
    match taken {
        Ok(()) => true,
        Err(refusal) => {
            assert!(refusal.contains("past its bind point"), "{refusal}");
            false
        }
    }
}

fn after_load(ctx: &Ctx<'_>) {
    let mut plugin = load(ctx);
    assert!(is_open(&mut plugin), "after the load");
    close(plugin);
}

fn after_reads(ctx: &Ctx<'_>) {
    let mut plugin = load(ctx);
    let params = plugin.params().expect("the witness lists its parameters");
    assert!(!params.is_empty());
    let _ = plugin.take_notices();
    let _ = plugin.run_loop().deadline();
    assert!(is_open(&mut plugin), "after params, notices and run loop");
    close(plugin);
}

fn after_ports(ctx: &Ctx<'_>) {
    let mut plugin = load(ctx);
    let ports = plugin.ports().expect("the witness's ports");
    assert!(!ports.audio_inputs.is_empty());
    assert_eq!(
        is_open(&mut plugin),
        !spec::ports_pass_the_bind_point(ctx.format)
    );
    close(plugin);
}

fn after_restore(ctx: &Ctx<'_>) {
    let state = load(ctx).save().expect("the witness saves");
    let mut plugin = load(ctx);
    plugin.restore(&state).expect("the witness restores");
    assert!(!is_open(&mut plugin), "after a restore");
    close(plugin);
}

fn after_editor(ctx: &Ctx<'_>) {
    let mut asked = load(ctx);
    assert!(asked.editor().is_some(), "the witness has an editor");
    assert_eq!(
        is_open(&mut asked),
        !spec::asking_for_the_editor_passes_the_bind_point(ctx.format)
    );
    close(asked);

    let mut plugin = load(ctx);
    let mut editor = plugin.editor().expect("the witness has an editor");
    editor
        .open(Window::new(1, || {}), 1.0)
        .expect("the editor opens");
    editor.close();
    assert!(!is_open(&mut plugin), "after the editor was opened");
    close(plugin);
}

fn after_activation(ctx: &Ctx<'_>) {
    let plugin = load(ctx);
    let (controller, processor) = plugin
        .activate::<f32>(setup(layout(ctx, false)))
        .unwrap_or_else(|e| panic!("the witness does not activate: {e:?}"));
    let mut plugin = deactivate(controller, processor);
    assert!(!is_open(&mut plugin), "after an activation");
    close(plugin);
}
