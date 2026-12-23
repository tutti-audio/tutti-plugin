//! Which cases run against a plugin in a server, and why each of the others of those modules does not.

use crate::Format;
use crate::cases::Case;

/// The cases of `format` that a server takes: those of the lifecycle, audio and reset, transport, event input (notes,
/// expression, modulation, chokes, UMP and MIDI mappings), event output, flush, parameters, values, notices, edits and
/// state, and those of the run loop the server serves, less [`server_skips`]. The editor's cases in a server are
/// [`server_editor_cases`](crate::server_editor_cases).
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
    list.extend(crate::params::cases(format));
    list.extend(crate::values::cases(format));
    list.extend(crate::notices::cases(format));
    list.extend(crate::edits::cases(format));
    list.extend(crate::state::cases(format));
    list.extend(crate::expression::cases());
    list.extend(crate::modulation::cases(format));
    list.extend(crate::choke::cases(format));
    list.extend(crate::ump::cases());
    list.extend(crate::run_loop::served_cases(format));
    if format == Format::Vst3 {
        list.extend(crate::midi_mapping::cases());
        list.extend(crate::follow::cases());
    }
    let skips = server_skips(format);
    let editor = crate::editor::cases(format);
    for (name, _) in &skips {
        assert!(
            list.iter().chain(&editor).any(|(case, _)| case == name),
            "{format}: `{name}` is skipped and is no case"
        );
    }
    list.retain(|(name, _)| !skips.iter().any(|(skip, _)| skip == name));
    list
}

const ANSWER: &str =
    "the server answers a plugin's resize with its own window, not with a closure of the app's";
const MAIN_THREAD: &str =
    "a server runs blocks on a thread of its own: no thread of the app's is the plugin's main one";
const PUSH: &str = "what the plugin does not take is refused in the server and counted: a push refuses what does not fit";
const RESET: &str = "a server processor's reset is never refused: it goes with the next request";
const TAKES: &str = "the server takes as its plugin raises, so callbacks, levels and edits do not wait for the app's take";
const RESCRIPT: &str = "the case rescripts the plugin through its state while a value waits: a server can only restore it, which drops the value";
const TELL: &str =
    "`tell_edit_controller` is what the server calls for its client's `set`: the client has none";
const WAKE: &str =
    "the app's wake runs when an answer or a notice reaches the client, not when the plugin raises";

/// The cases of those modules that do not run against a server, by name, with why.
pub fn server_skips(format: Format) -> Vec<(&'static str, &'static str)> {
    let mut skips = vec![
        ("a_resize_during_the_answer_is_refused", ANSWER),
        ("an_answer_that_panics_is_counted", ANSWER),
        ("a_resize_the_app_does_not_answer_is_refused", ANSWER),
        (
            "sizes_and_scales_out_of_range_are_invalid",
            "a client gives no size and no scale",
        ),
        ("a_block_on_the_plugins_main_thread_is_refused", MAIN_THREAD),
        ("a_flush_on_the_plugins_main_thread_is_refused", MAIN_THREAD),
        ("a_reset_on_the_plugins_main_thread_is_refused", MAIN_THREAD),
        (
            "a_block_that_does_not_fit_is_invalid_input",
            "the outputs are given with the receive, so wrong ones are found after the block has run",
        ),
        ("a_refused_push_gives_the_item_back", PUSH),
        ("a_reset_without_a_controller_is_gone", RESET),
        ("the_wake_runs_once_between_takes", WAKE),
        ("a_block_the_plugin_fails_keeps_its_values", RESCRIPT),
        ("a_values_change_and_a_waiting_value", RESCRIPT),
        (
            "telling_the_edit_controller_gives_the_processor_nothing",
            TELL,
        ),
        (
            "the_processors_value_is_newer",
            "`set_value` on the processor is in process only",
        ),
    ];
    match format {
        Format::Clap => skips.extend([
            (
                "a_closed_of_an_ended_editor_does_not_end_the_next",
                "the server closes as soon as the plugin says so: there is no take of the app's to be late",
            ),
            ("a_midi_only_port_is_given_notes_as_midi", PUSH),
            ("a_midi_only_port_is_given_no_choke", PUSH),
            ("a_refused_modulation_is_given_back", PUSH),
            ("a_callback_runs_in_the_take", TAKES),
            ("a_callback_runs_in_an_inactive_plugins_take", TAKES),
            ("a_callback_from_before_activation_runs", TAKES),
            ("a_callback_outlives_the_activation", TAKES),
            ("a_callback_asked_again_runs_at_the_next_take", TAKES),
            ("notices_raised_in_a_block_are_taken", TAKES),
            ("a_gesture_event_out_of_turn_is_counted", TAKES),
            ("a_parameter_with_no_range_is_refused", PUSH),
            (
                "a_wake_that_panics_in_a_block_is_counted",
                "the app's wake runs on the client's reader thread, never in a block",
            ),
        ]),
        Format::Vst3 => skips.extend([
            ("a_reset_the_plugin_refuses_is_an_error", RESET),
            ("a_choke_is_not_delivered", PUSH),
            ("no_parameter_is_modulatable", PUSH),
            ("a_message_that_is_not_mapped_is_refused", PUSH),
            ("a_mapping_changed_during_activation_is_the_one_used", PUSH),
            ("a_read_only_parameter_is_given_its_controller", PUSH),
            ("each_controller_has_its_own_parameter", PUSH),
            (
                "a_mapped_point_takes_the_room_of_a_change",
                "the client counts every event against the events' room: which of them the server maps is not known to it",
            ),
            ("a_changed_mapping_is_read_again_at_the_take", TAKES),
            ("a_pushed_change_reaches_the_controller", TAKES),
            ("a_mapped_controller_reaches_the_controller", TAKES),
            ("a_value_the_plugin_wrote_reaches_the_controller", TAKES),
            ("an_older_value_does_not_replace_a_pending_one", TAKES),
            ("an_edit_after_a_block_is_not_overwritten", TAKES),
            ("an_earlier_block_does_not_undo_a_values_change", TAKES),
            ("an_earlier_blocks_value_is_not_told_after_a_restore", TAKES),
            ("a_save_does_not_undo_a_values_change", TAKES),
            ("a_value_told_to_the_controller_follows_the_earlier_blocks", TELL),
            ("a_values_change_does_not_send_the_value_told", TELL),
        ]),
    }
    skips
}
