//! What a plugin in a server cannot do.
//!
//! The server hosts plugins the same way an app does in its own process, so what cannot be done there cannot be done
//! here either. In addition:
//!
//! - There is no access to a format's own interfaces. Nothing that only CLAP or only VST 3 has can be reached: remote
//!   controls, key switches, units, a state for duplicating a plugin, MIDI learn, port configurations
//!   and so on. Of the track, you can set its name and colour alone.
//! - A CLAP plugin that has only a floating editor window has no editor.
//! - [`editor`](crate::Plugin::editor) is `Some` for every VST 3 plugin: one without a window is found out when you
//!   open it.
//! - You cannot send keys or focus changes to an editor inside your window.
//! - A plugin that draws its own context menus gets no items of your app's in them, and a VST 3 plugin cannot be asked
//!   for its items for a menu of yours.
//! - A context menu a plugin asks for at a position in its window: for an editor in a window of the server's own, your
//!   app does not know where on the screen that window is.
//! - The plugin's log arrives only when the plugin is closed.
//!
//! ARA works in a server.
