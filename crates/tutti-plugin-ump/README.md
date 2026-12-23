# tutti-plugin-ump

Universal MIDI Packets (M2-104) to and from a plugin's events. No format binding, no thread, no unsafe code; only
`Converter::new` allocates.

- `Converter::convert(port, packet)`: the `Event`s one packet means for a plugin, in order: a `NoteOn` with an id of
  its own, MIDI 2.0's per-note controllers and per-note pitch bend as note expressions, and the other channel voice
  messages as MIDI 1.0.
- `Converter::counts`: what became no event.
- `to_ump`: a plugin's `OutEvent` as MIDI 2.0 Protocol packets, a SysEx message as SysEx7 and a note expression as a
  per-note message.

A SysEx message on the way in, and System messages, are the app's to hand on; the crate documentation says how, what
each message becomes, and what has no packet on the way out.
