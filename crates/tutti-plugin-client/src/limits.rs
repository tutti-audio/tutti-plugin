//! What a plugin in a server cannot do.
//!
//! The server hosts plugins the same way an app does in its own process, so what cannot be done there cannot be done
//! here either. In addition:
//!
//! - There is no access to a format's own interfaces. Nothing that only CLAP or only VST 3 has can be reached: loading
//!   a preset or choosing a program, note names, remote controls, key switches, units, the context of a state (project
//!   or preset), MIDI learn, port configurations and so on. Of the track, you can set its name and colour alone.
//! - A CLAP plugin that has only a floating editor window has no editor.
//! - [`editor`](crate::Plugin::editor) is `Some` for every VST 3 plugin: one without a window is found out when you
//!   open it.
//! - You cannot send keys or focus changes to an editor inside your window.
//! - A plugin cannot be given objects of your app, such as a context menu.
//! - The plugin's log arrives only when the plugin is closed.
//! - A CLAP plugin's request to clear a parameter's automation does not reach you.
//!
//! ARA works in a server.
