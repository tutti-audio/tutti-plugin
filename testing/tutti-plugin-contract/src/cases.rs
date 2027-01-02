//! The cases: load and close here, ports, parameters, lifecycle and processing in their own modules. A case panics with
//! its text when the host breaks the contract.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use tutti_plugin_db::PluginId;
use tutti_plugin_types::{Error, ErrorKind, State, StatePurpose};
use tutti_rt_main_thread::MainThreadMarker;
use tutti_shared_plugin::transcript::{self, Kind, Saved};

use crate::hosting::{Controller, Hosting, Plugin, Processor};
use crate::{Format, PluginFiles, spec};

/// What a case runs with.
#[derive(Debug)]
pub struct CaseContext<'a> {
    /// The test plugin's files.
    pub plugin_files: &'a PluginFiles,
    /// The format the case runs against.
    pub format: Format,
    /// The proof that this is the main thread, which the host's calls take.
    pub main: MainThreadMarker,
    /// Where the plugins run.
    pub hosting: Hosting<'a>,
}

impl CaseContext<'_> {
    /// Whether the plugin has a value when `set` returns. An Audio Unit in process does. A server's client sends every
    /// format's values with the next block, and they are pending until then.
    pub(crate) fn sets_at_the_call(&self) -> bool {
        self.format == Format::Au && matches!(self.hosting, Hosting::InProcess)
    }
}

/// One case.
pub type Case = fn(&CaseContext<'_>);

/// Every case that applies to `format`, by name. The names are what a `Gap` uses. A case about the controller class
/// is listed only for a format that has one, so no trial passes without checking anything.
pub fn cases(format: Format) -> Vec<(&'static str, Case)> {
    let mut list: Vec<(&'static str, Case)> = vec![
        ("load_by_id", load_by_id),
        ("load_activates_nothing", load_activates_nothing),
        (
            "the_plugin_is_told_the_hosts_name",
            the_plugin_is_told_the_hosts_name,
        ),
        ("instances_are_distinct", instances_are_distinct),
        ("unknown_id_is_not_found", unknown_id_is_not_found),
        ("missing_library_is_io", missing_library_is_io),
        ("not_a_library_is_refused", not_a_library_is_refused),
        (
            "notify_does_not_run_for_a_load",
            notify_does_not_run_for_a_load,
        ),
        ("close_ends_the_plugin", close_ends_the_plugin),
    ];
    if spec::controller_id(format).is_some() {
        list.push((
            "controller_class_is_not_a_plugin",
            controller_class_is_not_a_plugin,
        ));
    }
    list.extend(crate::bind_point::cases());
    if format == Format::Au {
        // It is loaded by its id and not from a file, its load raises the wake with its answer, and Apple's interface
        // tells a unit no name of its host.
        list.retain(|(name, _)| {
            !matches!(
                *name,
                "the_plugin_is_told_the_hosts_name"
                    | "missing_library_is_io"
                    | "not_a_library_is_refused"
                    | "notify_does_not_run_for_a_load"
            )
        });
    }
    list.extend(crate::ports::cases(format));
    list.extend(crate::params::cases(format));
    list.extend(crate::lifecycle::cases(format));
    list.extend(crate::process::cases(format));
    list.extend(crate::transport::cases(format));
    list.extend(crate::events::cases(format));
    list.extend(crate::expression::cases(format));
    list.extend(crate::modulation::cases(format));
    list.extend(crate::choke::cases(format));
    list.extend(crate::ump::cases(format));
    list.extend(crate::track::cases(format));
    list.extend(crate::note_names::cases(format));
    list.extend(crate::control_pages::cases(format));
    list.extend(crate::automation::cases(format));
    list.extend(crate::port_configs::cases(format));
    list.extend(crate::programs::cases(format));
    list.extend(crate::presets::cases(format));
    list.extend(crate::menus::cases(format));
    if format == Format::Vst3 {
        list.extend(crate::midi_mapping::cases());
        list.extend(crate::follow::cases());
        list.extend(crate::vstpreset::cases());
    }
    list.extend(crate::output::cases(format));
    list.extend(crate::values::cases(format));
    list.extend(crate::loads::cases(format));
    list.extend(crate::bypass::cases(format));
    list.extend(crate::replacement::cases(format));
    list.extend(crate::notices::cases(format));
    list.extend(crate::edits::cases(format));
    list.extend(crate::state::cases(format));
    list.extend(crate::flush::cases(format));
    list.extend(crate::editor::cases(format));
    list.extend(crate::run_loop::cases(format));
    list
}

/// The host's load of `id` of `file`, with `wake` as the host's wake when given.
pub(crate) fn try_load(
    context: &CaseContext<'_>,
    path: &Path,
    id: &PluginId,
    wake: Option<Arc<dyn Fn() + Send + Sync>>,
) -> Result<Plugin, Error> {
    Plugin::load(
        context.hosting,
        context.main,
        path,
        id,
        ("contract", "1"),
        wake,
    )
}

pub(crate) fn load(context: &CaseContext<'_>) -> Plugin {
    let id = spec::plugin_id(context.format);
    try_load(
        context,
        context.plugin_files.file(context.format),
        &id,
        None,
    )
    .unwrap_or_else(|e| panic!("the test plugin does not load: {e}"))
}

/// The VST 3 test plugin's instrument, which is its own edit controller.
pub(crate) fn load_single_component(context: &CaseContext<'_>) -> Plugin {
    let path = context.plugin_files.single_component();
    let class = PluginId::Vst3(tutti_plugin_db::ClassUid::from(spec::SINGLE_COMPONENT));
    try_load(context, &path, &class, None).expect("the instrument")
}

pub(crate) fn close(plugin: Plugin) {
    plugin
        .close()
        .unwrap_or_else(|e| panic!("the test plugin does not close: {e}"));
}

/// Deactivates a plugin that must not refuse it, and hands it back.
pub(crate) fn deactivate<F: tutti_buffers::Float>(
    controller: Controller,
    processor: Processor<F>,
) -> Plugin {
    let deactivated = controller
        .deactivate(processor)
        .unwrap_or_else(|e| panic!("deactivate: {e:?}"));
    assert!(
        deactivated.stop_error.is_none(),
        "nothing was refused: {:?}",
        deactivated.stop_error
    );
    deactivated.plugin
}

/// `error` with its causes, one line.
pub(crate) fn chain(error: &dyn std::error::Error) -> String {
    let mut text = error.to_string();
    let mut source = error.source();
    while let Some(cause) = source {
        text = format!("{text}: {cause}");
        source = cause.source();
    }
    text
}

/// What the test plugin recorded of the host's calls to it, one transcript per object the format keeps: CLAP's one
/// plugin; VST 3's component, then its controller. Until the layer has its own `save`, it is read through the binding's
/// state call the hatches reach.
pub(crate) fn transcripts(plugin: &mut Plugin) -> Vec<Saved> {
    if matches!(plugin, Plugin::Remote(..)) {
        let au = plugin.is_au();
        return saved_transcripts(au, plugin.save(StatePurpose::Project));
    }
    if let Some(transcripts) = crate::au::transcripts(plugin) {
        return transcripts;
    }
    match plugin.as_clap_mut() {
        Some(clap) => clap_transcripts(clap),
        None => vst3_transcripts(plugin.as_vst3_mut().expect("a plugin is CLAP or VST 3")),
    }
}

/// [`transcripts`] of an activated plugin.
pub(crate) fn controller_transcripts(controller: &mut Controller) -> Vec<Saved> {
    if matches!(controller, Controller::Remote(..)) {
        let au = controller.is_au();
        return saved_transcripts(au, controller.save(StatePurpose::Project));
    }
    if let Some(transcripts) = crate::au::controller_transcripts(controller) {
        return transcripts;
    }
    match controller.as_clap_mut() {
        Some(clap) => clap_transcripts(clap),
        None => vst3_transcripts(controller.as_vst3_mut().expect("a plugin is CLAP or VST 3")),
    }
}

/// The transcripts in a state a server saved: the component's, and the controller's where it has one of its own.
fn saved_transcripts(au: bool, state: Result<State, Error>) -> Vec<Saved> {
    let state = state.unwrap_or_else(|e| panic!("the test plugin does not save: {e}"));
    [Some(state.component), state.controller]
        .into_iter()
        .flatten()
        .map(|bytes| match au {
            true => crate::au::blob_of(&bytes),
            false => bytes,
        })
        .map(|blob| transcript::parse(&blob).expect("the test plugin saves a transcript"))
        .collect()
}

/// A state with `blob` as the component's, to configure a plugin in a server with.
pub(crate) fn scripted(au: bool, blob: Vec<u8>) -> State {
    let mut state = State::default();
    state.component = match au {
        true => crate::au::property_list(&blob),
        false => blob,
    };
    state
}

fn configure_blob(plugin: &mut Plugin, blob: Vec<u8>) {
    if matches!(plugin, Plugin::Remote(..)) {
        let state = scripted(plugin.is_au(), blob);
        plugin
            .restore(&state, StatePurpose::Project)
            .expect("the test plugin takes its script");
        return;
    }
    if crate::au::configure(plugin, &blob) {
        return;
    }
    match plugin.as_clap_mut() {
        Some(clap) => clap_configure(clap, &blob),
        None => vst3_configure(
            plugin.as_vst3_mut().expect("a plugin is CLAP or VST 3"),
            &blob,
        ),
    }
}

fn configure_controller_blob(controller: &mut Controller, blob: Vec<u8>) {
    if matches!(controller, Controller::Remote(..)) {
        let state = scripted(controller.is_au(), blob);
        controller
            .restore(&state, StatePurpose::Project)
            .expect("the test plugin takes its script");
        return;
    }
    if crate::au::configure_controller(controller, &blob) {
        return;
    }
    match controller.as_clap_mut() {
        Some(clap) => clap_configure(clap, &blob),
        None => vst3_configure(
            controller.as_vst3_mut().expect("a plugin is CLAP or VST 3"),
            &blob,
        ),
    }
}

fn clap_transcripts<S: tutti_plugin_host::tutti_clap::Main>(
    plugin: &mut tutti_plugin_host::tutti_clap::Plugin<S>,
) -> Vec<Saved> {
    let mut bytes = Vec::new();
    plugin
        .state()
        .expect("the test plugin has the state extension")
        .save(&mut bytes)
        .expect("the test plugin saves");
    vec![transcript::parse(&bytes).expect("the test plugin saves a transcript")]
}

fn vst3_transcripts<S: tutti_plugin_host::tutti_vst3::Main>(
    plugin: &mut tutti_plugin_host::tutti_vst3::Plugin<S>,
) -> Vec<Saved> {
    let state = plugin.state();
    let mut component = Vec::new();
    state
        .save_component(&mut component)
        .expect("the test plugin saves its component");
    let mut controller = Vec::new();
    state
        .save_controller(&mut controller)
        .expect("the test plugin saves its controller");
    vec![
        transcript::parse(&component).expect("the component saves a transcript"),
        transcript::parse(&controller).expect("the controller saves a transcript"),
    ]
}

/// How many times the test plugin was given its state, per object, as [`transcripts`] lists them: CLAP's `load` or VST
/// 3's `setState` of a component or controller, and VST 3's `setComponentState`.
pub(crate) fn loads(transcripts: &[Saved]) -> Vec<usize> {
    transcripts
        .iter()
        .map(|t| t.of(Kind::Restore).count() + t.of(Kind::ComponentState).count())
        .collect()
}

/// The state that gives the test plugin the script `word` and the values it had.
fn script_blob(before: &Saved, word: u32) -> Vec<u8> {
    transcript::encode(&Saved {
        word,
        values: before.values,
        ..Saved::default()
    })
}

/// Configures the test plugin the only way it is configured: restores its state with the script `word` and the values
/// it had, through the state call of the format's binding (the layer has no state call yet). A VST 3 component's state
/// reaches its controller too, as a host restores a plugin.
///
/// # Panics
///
/// When the test plugin refuses the state.
pub(crate) fn configure(plugin: &mut Plugin, word: u32) {
    let blob = script_blob(&transcripts(plugin)[0], word);
    configure_blob(plugin, blob);
}

/// [`configure`] of an activated plugin: the script takes effect at its next call, and what it changes in what the
/// plugin reports waits for the next activation.
pub(crate) fn configure_controller(controller: &mut Controller, word: u32) {
    let blob = script_blob(&controller_transcripts(controller)[0], word);
    configure_controller_blob(controller, blob);
}

/// The state that gives the test plugin the script `word`, the `Script` value `trigger` and, when given, `Gain` at
/// `gain`, and the values it had besides.
pub(crate) fn trigger_blob(before: &Saved, word: u32, trigger: u8, gain: Option<f64>) -> Vec<u8> {
    let mut values = before.values;
    values[spec::id::SCRIPT as usize] = f64::from(trigger) / 255.0;
    if let Some(gain) = gain {
        values[spec::id::GAIN as usize] = gain;
    }
    transcript::encode(&Saved {
        word,
        values,
        ..Saved::default()
    })
}

/// Whether the test plugin says for `trigger` itself that its values changed: one notice, the load's or its own.
fn tells_values(trigger: u8) -> bool {
    matches!(
        trigger,
        spec::trigger::VALUES
            | spec::trigger::EVERYTHING
            | spec::trigger::TWICE
            | spec::trigger::AT_ACTIVATION
            | spec::trigger::VALUES_AT_TRACK
    )
}

/// Restores into the inactive test plugin a state with the script `word` and the trigger `trigger`, which it tells its
/// host of.
pub(crate) fn trigger_plugin(plugin: &mut Plugin, word: u32, trigger: u8) {
    let before = &transcripts(plugin)[0];
    // A state load is an Audio Unit's values notice, so its trigger alone is set on the parameter.
    let value = f64::from(trigger) / 255.0;
    let unit = plugin.local().filter(|_| before.word == word);
    if unit.is_some_and(|plugin| crate::au::script(plugin, value)) {
        return;
    }
    let blob = trigger_blob(before, word, trigger, None);
    configure_blob(plugin, blob);
    if plugin.is_au() {
        plugin.hide_load(!tells_values(trigger));
    }
}

/// The value of `param` the component was given last: a VST 3 plugin has what waited from a deactivation's flush.
pub(crate) fn last_given(plugin: &mut Plugin, param: u32) -> Option<f64> {
    let records = transcripts(plugin).swap_remove(0).records;
    records
        .iter()
        .rfind(|record| record.kind == Kind::ParamIn && record.id == param)
        .map(|record| record.value)
}

/// Has the VST 3 test plugin refuse flushes from now on, so that a deactivation, which flushes what waits first, leaves
/// its values pending. Nothing for the other formats. It takes the script's place: another trigger takes it back.
pub(crate) fn refuse_flushes(format: Format, controller: &mut Controller, word: u32) {
    if format == Format::Vst3 {
        trigger_controller(controller, word, crate::spec::trigger::REFUSE_FLUSH, None);
    }
}

/// [`trigger_plugin`] of an activated plugin, which `gain` also gives a `Gain` of its own.
pub(crate) fn trigger_controller(
    controller: &mut Controller,
    word: u32,
    trigger: u8,
    gain: Option<f64>,
) {
    let before = &controller_transcripts(controller)[0];
    let value = f64::from(trigger) / 255.0;
    if gain.is_none() && controller.is_au() && matches!(controller, Controller::Local(..)) {
        if before.word != word {
            // The state load that brings the word is a values notice of its own, which the case is not about.
            configure_controller(controller, word);
            let _ = controller.take_notices();
        }
        crate::au::script_controller(controller, value);
        return;
    }
    let blob = trigger_blob(before, word, trigger, gain);
    configure_controller_blob(controller, blob);
    if controller.is_au() {
        controller.hide_load(gain.is_none() && !tells_values(trigger));
    }
}

fn clap_configure<S: tutti_plugin_host::tutti_clap::Main>(
    plugin: &mut tutti_plugin_host::tutti_clap::Plugin<S>,
    blob: &[u8],
) {
    plugin
        .state()
        .expect("the test plugin has the state extension")
        .load(blob)
        .expect("the test plugin takes its script");
}

fn vst3_configure<S: tutti_plugin_host::tutti_vst3::Main>(
    plugin: &mut tutti_plugin_host::tutti_vst3::Plugin<S>,
    blob: &[u8],
) {
    plugin
        .state()
        .load_component(blob)
        .expect("the test plugin takes its script");
}

/// A plugin is loaded by the id a file's scan gave it, from the file's own library, and the transcript shows the
/// host initialized it once.
fn load_by_id(context: &CaseContext<'_>) {
    let mut plugin = load(context);
    let transcripts = transcripts(&mut plugin);
    let first = transcripts.first().expect("a transcript");
    assert_eq!(
        first.of(Kind::Init).count(),
        1,
        "initialized once: {first:?}"
    );
    close(plugin);
}

/// A load only creates and initializes: the plugin is not activated, set up or started, and it recorded exactly what
/// the format's load does, with nothing dropped.
fn load_activates_nothing(context: &CaseContext<'_>) {
    let mut plugin = load(context);
    let transcripts = transcripts(&mut plugin);
    let component = transcripts.first().expect("a transcript");
    let kinds: Vec<Kind> = component.records.iter().map(|r| r.kind).collect();
    assert_eq!(
        kinds,
        spec::load_records(context.format),
        "what a load records"
    );
    assert_eq!(component.dropped, 0, "nothing was dropped");
    close(plugin);
}

/// The plugin hears the host's name, and, where the format tells one (CLAP), its version.
fn the_plugin_is_told_the_hosts_name(context: &CaseContext<'_>) {
    let host = ("the contract's host", "7.2");
    let id = spec::plugin_id(context.format);
    let file = context.plugin_files.file(context.format);
    let mut plugin = Plugin::load(context.hosting, context.main, file, &id, host, None)
        .unwrap_or_else(|e| panic!("the test plugin does not load: {e}"));
    let saved = transcripts(&mut plugin).swap_remove(0);
    assert_eq!(saved.host_name, "the contract's host");
    assert_eq!(
        saved.host_version,
        spec::host_version(context.format, "7.2")
    );
    close(plugin);
}

/// Two loads of one file are two instances with two names.
fn instances_are_distinct(context: &CaseContext<'_>) {
    let a = load(context);
    let b = load(context);
    assert_ne!(instance(&a), instance(&b), "one name for two instances");
    close(a);
    close(b);
}

/// An id the library does not have is `NotFound` at the call, and the reason names the call.
fn unknown_id_is_not_found(context: &CaseContext<'_>) {
    let id = spec::unknown_id(context.format);
    let error = match try_load(
        context,
        context.plugin_files.file(context.format),
        &id,
        None,
    ) {
        Ok(_) => panic!("an id the library does not have loaded"),
        Err(error) => error,
    };
    assert_eq!(error.kind(), ErrorKind::NotFound, "{error}");
    assert!(
        error.reason().starts_with("load: "),
        "the reason names the call: {error}"
    );
}

/// Where a plugin is two classes, the controller's class id is not a plugin: loading it fails at the call, and the
/// plugin's own class still loads after.
fn controller_class_is_not_a_plugin(context: &CaseContext<'_>) {
    let id = spec::controller_id(context.format).expect("a format with a controller class");
    match try_load(
        context,
        context.plugin_files.file(context.format),
        &id,
        None,
    ) {
        Ok(_) => panic!("the controller class loaded as a plugin"),
        Err(error) => assert_eq!(error.kind(), ErrorKind::Unsupported, "{error}"),
    }
    close(load(context));
}

/// A file that is not there is an `Io` error at the call, and the cause is the binding's.
fn missing_library_is_io(context: &CaseContext<'_>) {
    let path = context.plugin_files.dir().join("missing.lib");
    let id: PluginId = spec::plugin_id(context.format);
    let error = match try_load(context, &path, &id, None) {
        Ok(_) => panic!("a file that is not there loaded"),
        Err(error) => error,
    };
    assert_eq!(error.kind(), ErrorKind::Io, "{error}");
    assert!(error.reason().starts_with("load: "), "{error}");
    assert!(
        std::error::Error::source(&error).is_some(),
        "the binding's error is the cause"
    );
}

/// A file that is not a library of the platform is refused at the call.
fn not_a_library_is_refused(context: &CaseContext<'_>) {
    let path = context.plugin_files.dir().join("text.lib");
    std::fs::write(&path, b"this is not a library").expect("a file");
    let id = spec::plugin_id(context.format);
    match try_load(context, &path, &id, None) {
        Ok(_) => panic!("a text file loaded"),
        Err(error) => assert_eq!(error.kind(), ErrorKind::Io, "{error}"),
    }
}

/// A host's wake is the plugin's to raise: a load and a close raise none.
fn notify_does_not_run_for_a_load(context: &CaseContext<'_>) {
    let woken = Arc::new(AtomicUsize::new(0));
    let wake = {
        let woken = Arc::clone(&woken);
        Arc::new(move || {
            woken.fetch_add(1, Ordering::Relaxed);
        })
    };
    let id = spec::plugin_id(context.format);
    let plugin = try_load(
        context,
        context.plugin_files.file(context.format),
        &id,
        Some(wake),
    )
    .unwrap_or_else(|e| panic!("the test plugin does not load: {e}"));
    close(plugin);
    assert_eq!(woken.load(Ordering::Relaxed), 0, "the wake ran");
}

/// A close ends the plugin; the same library loads again after, as a fresh instance with a fresh transcript. Some OSes
/// keep a library loaded after its last plugin and some do not, so the case also loads one with another plugin of the
/// library still there.
fn close_ends_the_plugin(context: &CaseContext<'_>) {
    let first = load(context);
    let first_id = instance(&first);
    close(first);
    let fresh = |closed| {
        let mut again = load(context);
        assert_ne!(instance(&again), closed, "an instance's name is not reused");
        let transcripts = transcripts(&mut again);
        let kinds: Vec<Kind> = transcripts[0].records.iter().map(|r| r.kind).collect();
        assert_eq!(
            kinds,
            spec::load_records(context.format),
            "a fresh instance"
        );
        close(again);
    };
    fresh(first_id);
    let first = load(context);
    let second = load(context);
    let second_id = instance(&second);
    close(second);
    fresh(second_id);
    close(first);
}

fn instance(plugin: &Plugin) -> tutti_plugin_types::InstanceId {
    plugin.id()
}
