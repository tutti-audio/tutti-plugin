//! Which cases run against a plugin in a server, and why each of the others of those modules does not.

use crate::Format;
use crate::cases::Case;

/// The cases of `format` that a server takes: those of the lifecycle, audio and reset, transport, event input (notes,
/// expression, modulation, chokes, UMP and MIDI mappings), event output, flush, parameters, values, notices, edits,
/// state, the track and note names, the programs, the presets and preset files, and those of the run loop the server
/// serves, less [`server_skips`]. The editor's
/// cases in a server are [`server_editor_cases`](crate::server_editor_cases).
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
    list.extend(crate::output::cases(format));
    list.extend(crate::flush::cases(format));
    list.extend(crate::params::cases(format));
    list.extend(crate::values::cases(format));
    list.extend(crate::loads::cases(format));
    list.extend(crate::loads::server_only_cases(format));
    list.extend(crate::bypass::cases(format));
    list.extend(crate::replacement::cases(format));
    list.extend(crate::notices::cases(format));
    list.extend(crate::edits::cases(format));
    list.extend(crate::state::cases(format));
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
    list.extend(crate::run_loop::served_cases(format));
    if format == Format::Vst3 {
        list.extend(crate::midi_mapping::cases());
        list.extend(crate::follow::cases());
        list.extend(crate::vstpreset::cases());
    }
    if format == Format::Au {
        list.push(crate::values::pending_case());
    }
    if format == Format::Au {
        // A value waits for a block here, as every format's does.
        list.push(crate::events::changes_and_values_case());
        list.extend(crate::state::waiting_value_cases());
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

const UNSENT: &str = "a server's client keeps a value it has not sent over the plugin's values change: a VST 3 value can be what caused the change";
const SET_VALUE: &str = "`set_value` on the processor is in process only";
const ANSWER: &str =
    "the server answers a plugin's resize with its own window, not with a closure of the app's";
const MAIN_THREAD: &str =
    "a server runs blocks on a thread of its own: no thread of the app's is the plugin's main one";
const MAPPED: &str = "which messages a VST 3 plugin has given parameters is not known to the client: the server refuses and counts the others";
const RESET: &str = "a server processor's reset is never refused: it goes with the next request";
const TAKES: &str = "the server takes as its plugin raises, so callbacks, levels and edits do not wait for the app's take";
const RESCRIPT: &str = "the case rescripts the plugin through its state while a value waits: a server can only restore it, which drops the value";
const TELL: &str =
    "`set_controller_value` is what the server calls for its client's `set`: the client has none";
const WAKE: &str =
    "the app's wake runs when an answer or a notice reaches the client, not when the plugin raises";

/// The cases of those modules that do not run against a server, by name, with why.
pub fn server_skips(format: Format) -> Vec<(&'static str, &'static str)> {
    let mut skips = vec![
        (
            "sizes_and_scales_out_of_range_are_invalid",
            "a client gives no size and no scale",
        ),
        (
            "a_block_that_does_not_fit_is_invalid_input",
            "the outputs are given with the receive, so wrong ones are found after the block has run",
        ),
        ("a_reset_without_a_controller_is_gone", RESET),
        ("notify_runs_once_between_takes", WAKE),
        ("a_block_the_plugin_fails_keeps_its_values", RESCRIPT),
        (
            "telling_the_edit_controller_gives_the_processor_nothing",
            TELL,
        ),
        ("a_value_told_to_the_window_leaves_the_one_that_waits", TELL),
        ("the_processors_value_is_newer", SET_VALUE),
        (
            "the_processors_waiting_value_comes_back_at_the_deactivation",
            SET_VALUE,
        ),
        ("a_load_that_fails_keeps_the_processors_value", SET_VALUE),
    ];
    // An Audio Unit has no such case.
    if format != Format::Au {
        skips.extend([
            ("an_answer_that_panics_is_counted", ANSWER),
            ("a_block_on_the_plugins_main_thread_is_refused", MAIN_THREAD),
            ("a_flush_on_the_plugins_main_thread_is_refused", MAIN_THREAD),
            ("a_reset_on_the_plugins_main_thread_is_refused", MAIN_THREAD),
            (
                "a_block_says_what_it_left_for_the_take",
                "`take_for_controller` is what the server asks its own processor",
            ),
        ]);
    }
    if format == Format::Clap {
        skips.push((
            "a_values_change_in_a_deactivations_flush_is_read_at_once",
            "a server's takes have told the app of the request, so its deactivation runs no flush",
        ));
    }
    match format {
        Format::Au => skips.extend([
            (
                "a_value_is_the_units_at_the_call",
                "a server's client sends an Audio Unit's values with the next block, as it does every format's",
            ),
            (
                "a_restore_drops_a_processors_value_waiting_for_room",
                SET_VALUE,
            ),
            ("pushed_changes_go_before_a_processors_value", SET_VALUE),
        ]),
        Format::Clap => skips.extend([
            (
                "the_plugin_reads_the_track_it_is_given",
                "what only CLAP's track says is set through `as_clap_mut`, which is in process only",
            ),
            (
                "a_closed_of_an_ended_editor_does_not_end_the_next",
                "the server closes as soon as the plugin says so: there is no take of the app's to be late",
            ),
            ("a_callback_runs_in_the_take", TAKES),
            ("a_callback_runs_in_an_inactive_plugins_take", TAKES),
            ("a_callback_from_before_activation_runs", TAKES),
            ("a_callback_outlives_the_activation", TAKES),
            ("a_callback_asked_again_runs_at_the_next_take", TAKES),
            ("notices_raised_in_a_block_are_taken", TAKES),
            ("a_gesture_event_out_of_turn_is_counted", TAKES),
            (
                "a_notify_function_that_panics_in_a_block_is_counted",
                "the app's wake runs on the client's reader thread, never in a block",
            ),
        ]),
        Format::Vst3 => skips.extend([
            ("a_values_change_and_a_waiting_value", UNSENT),
            ("a_refused_push_gives_the_item_back", MAPPED),
            ("a_message_that_is_not_mapped_is_refused", MAPPED),
            ("a_mapping_changed_during_activation_is_the_one_used", MAPPED),
            ("each_controller_has_its_own_parameter", MAPPED),
            ("a_reset_the_plugin_refuses_is_an_error", RESET),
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
