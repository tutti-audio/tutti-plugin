//! What a plugin in a server cannot do.
//!
//! The server hosts plugins the same way an app does in its own process, so what cannot be done
//! there cannot be done here either. In addition:
//!
//! - There is no access to a format's own interfaces. Nothing that only one format has can be
//!   reached: key switches, units, a state for duplicating a plugin, MIDI learn and so on. Of the
//!   track, you can set its name and colour alone.
//! - A CLAP plugin that has only a floating editor window has no editor.
//! - [`editor`](crate::Plugin::editor) is `Some` for every VST 3 plugin: one without a window is
//!   found out when you open it.
//! - You cannot send keys or focus changes to an editor inside your window, and there is no
//!   `open_sized`: an editor is opened with [`open_in`](crate::Editor::open_in), which takes the
//!   size from the plugin.
//! - A value cannot be set on the audio thread: the processor has no `set_value` and the controller
//!   no `set_controller_value`. [`Controller::set`](crate::Controller::set) and
//!   [`Processor::push_param`](crate::Processor::push_param) are the two ways to change a
//!   parameter.
//! - The processor has no `take_gestures` and no `take_for_controller`. Ask
//!   [`in_gesture`](crate::Processor::in_gesture) about a parameter; what else the plugin has for
//!   your app comes in the plugin's [`Reports`](crate::Reports), with no take from the processor.
//!   There is no `take_notices` here: the stream has what that gives.
//! - A plugin that draws its own context menus gets no items of your app's in them, and a VST 3
//!   plugin cannot be asked for its items for a menu of yours.
//! - A context menu a plugin asks for at a position in its window: for an editor in a window of the
//!   server's own, your app does not know where on the screen that window is.
//! - When a plugin reports that its values changed, the values you set that it has not received yet
//!   are treated differently. For a CLAP plugin or an Audio Unit, those set before the report
//!   reached your app are dropped, and later ones are kept. For VST 3, all of them are still sent.
//! - A value you set for an Audio Unit is [pending](crate::Controller::pending) until the next
//!   block, and a flush does not deliver it. In your own process the unit takes it during the call.
//! - The plugin's log arrives only when the plugin is closed.
//!
//! ARA works in a server.
