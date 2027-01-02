# Changelog

## Unreleased

- An open of the editor of an Audio Unit in another process no longer succeeds with a blank window.
  macOS leaves some requests for a view unanswered when several processes load plugins at once, and
  answers what follows with views that show nothing. Those are no longer shown: the unit is asked
  again, also after a second without an answer, until it gives a view that has something to show or
  you give the open up. A view at most a point each way that has something in it is taken the third
  time it comes, as a plugin may give its view its size later.
- Behaviour change: closing the editor of an Audio Unit in another process hides it. The plugin's
  editor lives as long as the plugin, keeps its size, and goes on while hidden; the next open shows
  it again, and asks the system for no view. Once the system, or a failed block, has said that the
  plugin's process ended, an open fails with `ErrorKind::Gone`. For a process that ends while
  nothing plays, the system says so some 10 seconds later, and until then the plugin may say that it
  has no editor.
- With the server inside your app, an Audio Unit's editor opens inside a view of yours:
  `tutti-plugin-client`'s `Editor::open_in` takes an AppKit view there. Breaking, in
  `tutti-plugin-client`: `Editor::can_open_in` takes `&self`, since the answer depends on the
  server. Write `editor.can_open_in(window)` for `Editor::can_open_in(window)`.
- The server inside your app opens an Audio Unit's editor in a window of its own too, with
  `Editor::open_window`: a panel of your app's, which is not your main window nor your last one.
- An Audio Unit's view that has no size yet is taken to be 600 by 400 points, where an open failed.
  Its size follows as `Notice::EditorResize`.
- An Audio Unit whose process ended asks to be loaded again once, not a second time when the
  system tells of the end itself.
- A gesture the plugin's editor left open ends with the editor, whether you close it or a take of
  the notices ends it because the plugin says its window is destroyed. You get a `Notice::Edit`
  with `EditKind::End`, `Processor::in_gesture` is false, and the plugin's own end of it, if it
  comes later, is not told again. Before, the gesture stayed open, and an app that writes
  automation while one is went on writing. A gesture open before the editor opened is left. Every
  other one is ended, one from a hardware controller among them, as no format says where a gesture
  comes from; the values the plugin gives in it afterwards are still told. The same goes for
  `tutti-plugin-client`.
- `Processor::in_gesture` is false once the controller is dropped.
- An Audio Unit no longer gives a `Notice::Edit` that only repeats what you gave it: the echo of a
  value pushed to a block, which could undo a value set after it, and a late repeat of a value a
  state or a preset of yours loaded. Reports the unit makes before the load returns, also of
  loaded values, come as edits; repeats after it do not. After a load, `Notice::ParamsChanged`
  says to read the values again, also where the unit says nothing of it.
- `Plugin::load_in` with `AudioUnitProcess::Separate` loads an Audio Unit in a process other than
  yours, or fails with `ErrorKind::LoadedInProcess`. `Plugin::load` asks for the same process as
  before.
- An Audio Unit in a process other than yours, also one the system put there, is activated with a
  largest block of 512 frames at least. It, and a unit of version 3 in your process, refuse a state
  or preset that names another unit.
- `tutti-plugin-client`, on macOS: the window of `Editor::open_window` stays above the app's
  windows while the app is in front, and is hidden while another app is. Before, it was an ordinary
  window. An app with no Dock icon sees no change.
- A deactivation flushes the values that wait for a VST 3 plugin, once, before `setActive(false)`.
  A parameter changed while no block ran, on which the plugin's latency or ports depend, was only
  given to it after the next activation, so a restart that it asked for changed nothing.
  `Deactivated::pending` of a VST 3 plugin now has only what the flush did not take.
- A block of an Audio Unit scales a value by the range the unit has now. A range that moved, as
  a filter's highest cutoff does with the sample rate, was scaled by the old one for a value
  pushed to a block or set outside one.
- A plugin server could lose a value set just after an activation, when the activation gave the
  plugin a value that no block had brought before: the value was counted as older.
- A Note Off has `Capacity::notes` places of a block beyond `Capacity::events`, also in
  `tutti-plugin-client`: a full block no longer loses one and leaves the note hanging.
- A block of a VST 3 plugin or an Audio Unit answers `ProcessStatus::Tail` when its tail ends, and
  `Continue` for an endless or unknown one. Before, it always answered `Continue`.
- **Breaking:** events of one frame reach the plugin in the order pushed, but that a note-off of a
  note already sounding goes ahead of the note-ons of its key, and MIDI and SysEx messages for no
  one note go ahead of the note-ons pushed before them. Before, they were grouped by kind, so that
  a key struck, released and struck again in one frame ended silent. A channel mode message that
  ends notes (controllers 120 and 123 to 127) stays where it was pushed.
- `tutti-plugin-client`: a block that fails after its deadline resets the plugin before its next
  block. Before, the failure was dropped.
- `tutti-plugin-client`: events of a block that is not sent, and that a plugin slot keeps, are not
  counted as lost.
- `Processor::end_notes` releases every sounding note at the next block and cuts no sound. The
  processor of `tutti-plugin-client` has it too.
- `Processor::end_notes` and `Processor::reset` lift the sustain, sostenuto and soft pedals that
  were pushed down, in both hostings. Before, a held pedal sustained the notes on after their Note
  Offs, and a VST 3 plugin kept the pedal's parameter down over a reset.
- `tutti-plugin-client`: `Processor::process_deadline` sends a block and receives it in one call,
  and checks the output views before it sends. With `send` and `recv_deadline` apart, a block
  refused for its views still waits, and every later `send` fails with `Busy`.
- A preset or a restore stands over a value pushed to a plugin in a server before it was asked,
  also when the server had not yet begun that block. Before, the block gave the older value to the
  plugin over the loaded one.
- `Processor::clear_input` forgets what was pushed for a block that does not run. The processor of
  `tutti-plugin-client` has it too, for a block that is not sent.
- A deactivation flushes a CLAP plugin that asked for a flush while it was active, in this process
  and in a server, whatever has run since and whether or not a take has told the app of the request.
  Before, the edits of it were not reported once a take had: in a server, where every request is
  taken as it is made, that was always. A value that the flush replaced is no longer in `Deactivated::pending`, in either
  hosting.
- A failed activation keeps the notices the plugin had raised, for the next take. A value the
  activation cannot give the plugin is reported after the edits made before it.
- A values change a CLAP plugin reports during a flush the layer runs for it, at a take, a read or a
  deactivation, is taken in with that flush. Before, the first read still answered the value left
  pending, and after a restore the next one dropped the restored pending value.
- A closed or dropped VST 3 plugin no longer keeps the memory of its blocks of audio, values and
  events: about 5 MB a load with blocks of 64 frames and 13 MB with 4096, in your process and in a
  server. An object of the host's that the plugin still holds stays in memory.
- `Host::with_notify` says what tells you that a plugin has ended. The function is not dropped while
  a plugin in your own process keeps one of the host's objects.
- **Breaking:** a plugin keeps the values its deactivation left pending. Its next activation gives
  them to it; until then `Plugin::value` answers them and `Plugin::save` has them in
  `State::pending`. `Plugin::restore` keeps the values of `State::pending` in their place, and a
  preset or a change in the plugin's window replaces them. Before, an app had to set them again
  after the activation, and a save of the inactive plugin lost them: a VST 3 state then had the
  value in its controller's part and not in its component's. Setting them again does no harm.
- **Breaking:** `Plugin::restore` returns the values of `State::pending` it does not keep, for a
  parameter the plugin does not have or one that only reads, each with why.
- A kept value the activation cannot give the plugin is reported as `Notice::SetRefused`.
- An edit the plugin makes while an inactive plugin loads a state no longer replaces that state's
  pending value, and `value` and `save` of an inactive plugin have the values change the plugin
  reported without a take before them.
- An Audio Unit's edit that only repeats the value last set, outside a gesture, is not reported.
- A VST 3 value that the controller refuses is not given to the plugin, in this process and in a
  server.
- In a server, a VST 3 value you set reaches the processing only after the plugin's controller took
  it on the server's main thread: with the first block or flush sent after that, so not with one sent
  right after `set`. To deliver values while not processing, flush until `Report::ValuesTaken` says
  the plugin has them; an Audio Unit takes no value from a flush, only from a block.
  An offline block waits for it, and fails with `TimedOut` after 5 seconds without it.
- **Breaking:** `Deactivated` has no `notices`. What you had not read stays in the stream,
  which `Plugin::try_next_report` and `Plugin::take_notices` give, and the next activation's
  `Controller` goes on with it. It is lost on `close`.
- `Controller::set_all`, `Controller::read_values` and `Controller::try_next_report`: what a
  plugin in a server has, for one in this process. `try_next_report` gives notices, the answers to
  readings and `Report::ValuesTaken` as one stream, and `Host::with_notify`'s function also runs
  when the plugin has what `set_all` gave it. `Report` and `ValueMark` are
  `tutti_plugin_types`'.
- A value is pending until the plugin has it, parameter by parameter: one that went with a block
  is no longer pending while others wait for room.
- A pushed change outlasts an older value of its parameter that the block had no room for, or for
  which there was no queue: that value is no longer given by a later block. So does a value the
  plugin writes itself.
- A value set while a block runs is kept when that block also had a change pushed for its
  parameter.
- A restore and a preset wait for the block that runs, up to two seconds. If they go on without it
  and it ends later, `take_notices` says the values changed.
- A VST 3 edit controller is told what such a late block gave once the block has ended. It could
  miss it: `value` then answered the restored value while the plugin played the block's.
- A pushed value is in `pending` and in a save from the push's block until the plugin has run it.
- A change you make in a VST 3 plugin's window is ordered when it is read, at `take_notices` or a
  call, so it wins over a value pushed between the change and then.
- `Plugin` and `Controller` have `vendor` and `version`, the plugin's own, `None` when it gives none
  or a blank one.
- An Audio Unit is given nothing of a Data Entry LSB sent with no parameter selected, and it is now
  counted refused, as a Data Entry MSB is.
- **Breaking:** `Reply` is `tutti_plugin_types::Reply`, a `Future`; its `wait` takes it, and
  `try_wait`, `wait_timeout` and `wait_deadline` borrow it mutably. The reply of an Audio Unit's load
  or window stays usable after a look from another thread than the main one, `wait` on it fails at
  once with `ErrorKind::WrongThread`, and what a reply dropped on another thread leaves behind is
  dropped at the main thread's next call.
