//! What a plugin hosted here cannot do, or can do only through the format's own plugin.
//!
//! # Through the format's own plugin only
//!
//! These have no method that works for every format. Get the format's own plugin with
//! `as_clap_mut`, `as_vst3_mut` or, on macOS, `as_au_mut`, on a [`Plugin`] or [`Controller`].
//!
//! CLAP:
//!
//! - voice info and a state for duplicating a plugin
//! - what kind of track the plugin is on and its channels
//! - note port dialects, and the 64-bit and in-place flags of audio ports
//! - a floating editor window, and the plugin's log while it runs
//!
//! VST 3:
//!
//! - units, program data, note expression types and their physical controls, and key switches
//! - parameter function names and ids of replaced parameters
//! - the rest of the channel context (beside the track's name and colour)
//! - a `Default` state, and a preset's name and file path in a state's stream
//! - the XML of a remote control other than the generic one of eight cells or the quick controls,
//!   and what the XML says beside the parameters
//! - MIDI learn, MIDI 2.0 controller mappings and routing information
//! - knob mode, help and about boxes, presentation latency and the parameter under the mouse
//! - whether a sample type can be processed, and the mouse wheel in the editor
//!
//! Audio Units:
//!
//! - the user's presets that the unit keeps, and the current preset
//! - the channel counts it supports, and the number of its buses and their names
//! - the render quality, MPE support, context presentation latency and the sizes of the view
//! - of a parameter: the names of its values, its unit name, its short name, its display scale and
//!   the parameters that depend on it
//!
//! A CLAP plugin that has only a floating editor window has no [`editor`](crate::Plugin::editor)
//! here.
//!
//! # Port layouts
//!
//! A [`Layout`](crate::Layout) cannot change how many audio ports a plugin has. To do that,
//! [select](crate::Plugin::select_port_config) one of the plugin's port configurations and make the
//! layout from the ports it has then. Only CLAP has configurations.
//!
//! CLAP: a plugin that changes its channels through configurations alone has one selected when you
//! activate with a layout that asks for other channels. CLAP describes only the main ports of a
//! configuration, unless the plugin has the optional `audio-ports-config-info` extension. Without
//! it, what the other ports are is not known until the configuration is selected, so a layout that
//! also changes one of them can be [`Refused`](crate::ErrorKind::Refused).
//!
//! # Events and audio
//!
//! In every format:
//!
//! - Of what a plugin sends, you get note ons and offs, note expressions, MIDI 1.0 channel
//!   messages, System Exclusive messages and parameter values.
//! - Everything else it sends is lost and counted
//!   in [`Output::losses`](crate::Output::losses): note chokes, other system messages, MIDI 2.0,
//!   chords and scales, parameter modulation, a parameter value for one note, and a note expression
//!   of a type that is not one of [`Expression`](crate::Expression)'s.
//! - SysEx messages have a room of their own,
//!   [`Capacity::out_sysex_bytes`](crate::Capacity::out_sysex_bytes) a block. One that does not fit
//!   whole is dropped and counted.
//! - You cannot send MIDI 2.0. [`Event::Midi`](crate::Event::Midi) is MIDI 1.0: convert it first.
//! - A block's input and output are separate buffers; a plugin cannot process in place.
//! - No channel is marked silent or constant, in either direction.
//!
//! CLAP:
//!
//! - A parameter value or modulation cannot be for one note, key or channel.
//! - Events are not marked as played live or not to be recorded.
//! - The transport has no pre-roll and no tempo ramp.
//!
//! VST 3:
//!
//! - Only the predefined note expressions can be sent: no custom, text, phoneme or integer ones.
//! - A plugin without `INoteExpressionController` supports no note expressions, so `push_event`
//!   refuses them all but [`Pressure`](crate::Expression::Pressure), which is an event of its own.
//!   A plugin that has the interface may support only some, and ignores the others.
//! - Chord and scale events cannot be sent, and a note has no tuning or length.
//! - A note expression a plugin sends names its note by id alone, with no channel or key.
//! - The transport has no chord, no video frame rate and no MIDI clock.
//! - No block is a prefetch block.
//! - A plugin does not say whether it needs more blocks: the
//!   [`ProcessStatus`](crate::ProcessStatus) of a block follows its tail, `Tail`, or `Continue`
//!   for an endless or unknown one. An instrument may report no tail and still have a release.
//!
//! Audio Units:
//!
//! - Blocks are 32-bit: an activation for `f64` is [`Unsupported`](crate::ErrorKind::Unsupported).
//! - Notes, note expressions, MIDI and SysEx arrive as MIDI messages. A note's id is not sent, so
//!   an expression reaches the note by its channel and key.
//! - A unit takes values only while it renders: [`Processor::flush`](crate::Processor::flush)
//!   leaves them for the next block.
//! - A SysEx message is sent only if it starts with `F0`, ends with `F7` and has 7-bit bytes
//!   between. Another is dropped with its block and counted in
//!   [`input_events_lost`](crate::ProcessorCounts::input_events_lost).
//! - MIDI messages the unit itself refuses are counted there too, a SysEx message once for each of
//!   its packets, which have six bytes.
//! - The parameter values a unit changes itself are in the notices, as
//!   [`Notice::Edit`](crate::Notice::Edit), and not in the block's output.
//! - A unit does not say whether it needs more blocks: the
//!   [`ProcessStatus`](crate::ProcessStatus) of a block follows its tail, as for VST 3.
//! - The system closes a version 2 unit a quarter of a second after you close it, while the main
//!   thread's run loop turns. One that still waits when your app ends is never closed.
//! - A unit tells of a value a block brought, or a state or a preset loaded, as it does of a
//!   change in its window, and later. Such a report with no gesture around it is no
//!   [`Notice::Edit`](crate::Notice::Edit) when it only repeats what you gave: the last value, or
//!   an earlier one of the last 32 pushed to blocks that the parameter no longer reads. An older
//!   one comes to you as an edit. What the unit changes by itself is an edit, also after it says
//!   its values are new. Reports the unit makes before a load of a state or a preset returns,
//!   also of loaded values, come as edits; repeats after it do not. In another process a parameter may still read the value from before a
//!   block as the unit says so, and a turn back to just that value is then no edit. After a state
//!   or a preset,
//!   [`Notice::ParamsChanged`](crate::Notice::ParamsChanged) says to read the values again. A
//!   deactivation forgets what was set and pushed, so a late report of it then comes as an edit.
//!   Telling them apart reads the parameter a report names, and every parameter when the unit has
//!   new values: for a unit in another process these may be calls to it.
//! - Around a load three cases are left. Of two loads with no turn of the main thread's run loop
//!   between them, the late repeats of the first come as edits. In another process a parameter may
//!   read a value less than a millisecond old as the load returns, which can keep an edit the load
//!   replaced. A knob turned during a load can lose its edit. In each,
//!   [`Notice::ParamsChanged`](crate::Notice::ParamsChanged) says to read the values again.
//! - ARA is for version 2 units. One of version 3, or one the system runs in a process of its own,
//!   has no ARA factory.
//!
//! An Audio Unit in a process other than yours, which
//! [`AudioUnitProcess::Separate`](crate::AudioUnitProcess::Separate) asks for and which the system
//! often chooses for a unit of version 3:
//!
//! - It does not say that it did not take a state or a preset, and a unit of version 3 in your
//!   process does not either. For both, a state or preset that names another unit is refused here,
//!   also one the unit would have taken from a related unit. One that names none, has damaged
//!   contents, or is turned down for another reason is answered with success and changes nothing.
//! - The system may refuse to activate it with a short largest block, so it is activated with one
//!   of 512 frames at least. Your blocks are still checked against your
//!   [`Setup::max_block`](crate::Setup::max_block).
//! - Your app must have its `NSApplication` before it opens the editor, or the open fails with
//!   [`ErrorKind::Refused`](crate::ErrorKind::Refused). Beyond that the editor, and what a block
//!   does when its process hangs or ends, are not tested.
//!
//! # What the plugin is not offered
//!
//! The format's own plugin cannot add to what your app offers the plugin. A plugin does without
//! these:
//!
//! - CLAP: the thread pool (the plugin does that work itself), transport control, undo, triggers,
//!   webview, tuning and resource folders.
//! - VST 3: data exchange (the plugin falls back to messages), progress, the system time, requests
//!   to switch a bus on, the host context of the factory, and a choice of I/O mode.
//! - Audio Units: MIDI-CI profiles, message channels and migration data.
//!
//! # What an Audio Unit does not list
//!
//! - [`note_names`](crate::Plugin::note_names), [`programs`](crate::Plugin::programs),
//!   [`port_configs`](crate::Plugin::port_configs) and [`menu_items`](crate::Plugin::menu_items)
//!   are empty.
//! - No parameter has [`HIDDEN`](crate::ParamFlags::HIDDEN),
//!   [`PERIODIC`](crate::ParamFlags::PERIODIC), [`BYPASS`](crate::ParamFlags::BYPASS) or
//!   [`MODULATABLE`](crate::ParamFlags::MODULATABLE). [`set_bypass`](crate::Controller::set_bypass)
//!   bypasses a unit all the same.
//!
//! # Context menus
//!
//! - A plugin that draws its own menus gets no items of your app's in them.
//! - Audio Units have no such menus.
//! - VST 3: a plugin cannot be asked for its items, so [`menu_items`](crate::Plugin::menu_items) is
//!   empty. You get them only in a menu the plugin asks for.
//! - VST 3: an item of a menu the plugin asks for cannot be told from one that only marks something
//!   on: its [`checked`](crate::MenuItem::Entry::checked) is `Some(true)` or `None`. A submenu is
//!   always enabled.
//! - A menu holds at most 1024 items for CLAP and 64 for VST 3; the plugin is refused further ones.
//!
//! # Presets
//!
//! - [`load_preset`](crate::Plugin::load_preset) is for CLAP plugins and Audio Units. A VST 3
//!   plugin loads no preset itself.
//! - This crate does not list the presets installed for a plugin.
//!
//! # Note names
//!
//! VST 3: [`note_names`](crate::Plugin::note_names) leaves out the pitch names of a unit whose
//! program list has several programs and that has no program change parameter to say which is
//! selected, and of a unit other than the root that no channel of an event input leads to. Choosing
//! another program is not reported.
//!
//! # Hardware controllers
//!
//! - [`control_pages`](crate::Plugin::control_pages) of a VST 3 plugin has one parameter for a
//!   cell, that of its first control. A plugin that makes its pages from templates is
//!   [`Unsupported`](crate::ErrorKind::Unsupported): the SDK names templates and does not say how
//!   they work.
//! - [`show_automation`](crate::Controller::show_automation) reaches CLAP and VST 3 plugins, and
//!   [`show_mapping`](crate::Controller::show_mapping) only CLAP plugins.
//!
//! # Replacing a plugin
//!
//! Only a VST 3 plugin says which plugins it replaces, and this crate asks it only of other VST 3
//! plugins: one that replaces a VST 2 plugin is asked through
//! `Plugin::as_vst3_mut`.
//!
//! # Changes that are not reported
//!
//! [`take_notices`](crate::Controller::take_notices) does not tell you about these, so read them
//! again when you need them:
//!
//! - CLAP: voice info, port configurations, and surround and ambisonic layouts.
//! - VST 3: note expression types, key switches, control pages, routing, units, and the program the
//!   plugin selected, of which you hear only as a change of its parameter.
//! - Audio Units: a state that changed since it was saved, changed note names, control pages and
//!   renamed ports.
//!
//! # `.vstpreset` files
//!
//! VST 3 alone, with the `vstpreset` module:
//!
//! - A file that holds the data of one program or unit, and no state of the whole plugin, is not
//!   read.
//! - Program data beside a state, and what a file says about the preset (its category and such), is
//!   not read, and none is written.
//!
//! If none of this is enough, host the plugin with the `tutti_clap`, `tutti_vst3` or `tutti_au`
//! crate, re-exported here. They cover more of each format than this crate, though not all of it.
//!
//! [`Plugin`]: crate::Plugin
//! [`Controller`]: crate::Controller
