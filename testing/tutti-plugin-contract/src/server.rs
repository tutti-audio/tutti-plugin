//! Which cases run against a plugin in a server, and why each of the others of those modules does not.

use crate::Format;
use crate::cases::Case;

/// The cases of `format` that a server takes: those of the lifecycle, audio and reset, transport, event input, event
/// output and flush, less [`server_skips`].
///
/// # Panics
///
/// When a skipped name is no case.
pub fn server_cases(format: Format) -> Vec<(&'static str, Case)> {
    let mut list = Vec::new();
    list.extend(crate::lifecycle::cases(format));
    list.extend(crate::process::cases(format));
    list.extend(crate::transport::cases(format));
    list.extend(crate::events::cases(format));
    list.extend(crate::output::cases());
    list.extend(crate::flush::cases(format));
    let skips = server_skips(format);
    for (name, _) in &skips {
        assert!(
            list.iter().any(|(case, _)| case == name),
            "{format}: `{name}` is skipped and is no case"
        );
    }
    list.retain(|(name, _)| !skips.iter().any(|(skip, _)| skip == name));
    list
}

const MAIN_THREAD: &str =
    "a server runs blocks on a thread of its own: no thread of the app's is the plugin's main one";
const PUSH: &str = "what the plugin does not take is refused in the server and counted: a push refuses what does not fit";
const RESET: &str = "a server processor's reset is never refused: it goes with the next request";
const PARAMS: &str = "gestures and `in_gesture` are the next piece's";

/// The cases of those modules that do not run against a server, by name, with why.
pub fn server_skips(format: Format) -> Vec<(&'static str, &'static str)> {
    let mut skips = vec![
        ("a_block_on_the_plugins_main_thread_is_refused", MAIN_THREAD),
        ("a_flush_on_the_plugins_main_thread_is_refused", MAIN_THREAD),
        ("a_reset_on_the_plugins_main_thread_is_refused", MAIN_THREAD),
        (
            "a_block_that_does_not_fit_is_invalid_input",
            "the outputs are given with the receive, so wrong ones are found after the block has run",
        ),
        ("a_refused_push_gives_the_item_back", PUSH),
        ("a_reset_without_a_controller_is_gone", RESET),
    ];
    match format {
        Format::Clap => skips.extend([
            ("a_midi_only_port_is_given_notes_as_midi", PUSH),
            ("a_parameter_with_no_range_is_refused", PUSH),
            ("a_gesture_spans_two_flushes", PARAMS),
            (
                "a_wake_that_panics_in_a_block_is_counted",
                "the app's wake runs on the client's reader thread, never in a block",
            ),
        ]),
        Format::Vst3 => skips.extend([
            ("a_reset_the_plugin_refuses_is_an_error", RESET),
            ("what_the_plugin_writes_in_a_flush_arrives", PARAMS),
        ]),
    }
    skips
}
