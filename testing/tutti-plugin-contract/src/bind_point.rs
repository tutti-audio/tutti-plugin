//! The cases of the bind point: which of the layer's calls still let a plugin be given the value it must have before
//! it is used (`Plugin::keep_until_destroyed` of the binding, which ARA's bind goes through). The figures are the
//! headers'.
//!
//! The test plugin and not the ARA test shell: the shell's CLAP side has no audio ports, so reading its ports passes
//! nothing.

use crate::hosting::Plugin;
use tutti_plugin_types::StatePurpose;

use crate::cases::{Case, CaseContext, close, deactivate, load};
use crate::process::{layout, setup};
use crate::spec;

/// The cases of the bind point.
pub(crate) fn cases() -> Vec<(&'static str, Case)> {
    vec![
        ("a_load_leaves_the_bind_point_open", after_load),
        ("some_reads_leave_the_bind_point_open", after_reads),
        ("reading_the_ports_and_the_bind_point", after_ports),
        ("a_restore_passes_the_bind_point", after_restore),
        ("an_editor_passes_the_bind_point", after_editor),
        ("an_activation_passes_the_bind_point", after_activation),
    ]
}

/// Whether the plugin still takes a bound value. This uses the slot up, so it is asked once per plugin.
fn is_open(plugin: &mut Plugin) -> bool {
    let value = Box::new(());
    if plugin.is_au() {
        return answer(crate::au::keep(plugin.local().expect("in process"), value));
    }
    let taken = match plugin.as_clap_mut() {
        Some(clap) => clap.keep_until_destroyed(value).map_err(|e| e.to_string()),
        None => plugin
            .as_vst3_mut()
            .expect("a plugin is CLAP, VST 3 or an Audio Unit")
            .keep_until_destroyed(value)
            .map_err(|e| e.to_string()),
    };
    answer(taken)
}

/// Open when the value was taken; closed only when the refusal says the plugin has been used.
fn answer(taken: Result<(), String>) -> bool {
    match taken {
        Ok(()) => true,
        Err(refusal) => {
            assert!(
                refusal.contains("the plugin has already been used"),
                "{refusal}"
            );
            false
        }
    }
}

fn after_load(context: &CaseContext<'_>) {
    let mut plugin = load(context);
    assert!(is_open(&mut plugin), "after the load");
    close(plugin);
}

fn after_reads(context: &CaseContext<'_>) {
    let mut plugin = load(context);
    let params = plugin
        .params()
        .expect("the test plugin lists its parameters");
    assert!(!params.is_empty());
    let _ = plugin.take_notices();
    let _ = plugin.run_loop().deadline();
    assert!(is_open(&mut plugin), "after params, notices and run loop");
    close(plugin);
}

fn after_ports(context: &CaseContext<'_>) {
    let mut plugin = load(context);
    let ports = plugin.ports().expect("the test plugin's ports");
    assert!(!ports.audio_inputs.is_empty());
    assert_eq!(
        is_open(&mut plugin),
        !spec::ports_pass_the_bind_point(context.format)
    );
    close(plugin);
}

fn after_restore(context: &CaseContext<'_>) {
    let state = load(context)
        .save(StatePurpose::Project)
        .expect("the test plugin saves");
    let mut plugin = load(context);
    plugin
        .restore(&state, StatePurpose::Project)
        .expect("the test plugin restores");
    assert!(!is_open(&mut plugin), "after a restore");
    close(plugin);
}

fn after_editor(context: &CaseContext<'_>) {
    let mut asked = load(context);
    assert!(asked.editor().is_some(), "the test plugin has an editor");
    assert_eq!(
        is_open(&mut asked),
        !spec::asking_for_the_editor_passes_the_bind_point(context.format)
    );
    close(asked);

    let mut plugin = load(context);
    let mut editor = plugin.editor().expect("the test plugin has an editor");
    crate::editor::open(context.format, &mut editor);
    editor.close();
    assert!(!is_open(&mut plugin), "after the editor was opened");
    close(plugin);
}

fn after_activation(context: &CaseContext<'_>) {
    let plugin = load(context);
    let (controller, processor) = plugin
        .activate::<f32>(setup(layout(context, false)))
        .unwrap_or_else(|e| panic!("the test plugin does not activate: {e:?}"));
    let mut plugin = deactivate(controller, processor);
    assert!(!is_open(&mut plugin), "after an activation");
    close(plugin);
}
