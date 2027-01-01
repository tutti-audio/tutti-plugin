//! What an app does with one slot, for a plugin in a server. The crate's documentation shows this
//! file.

use std::time::Instant;

use tutti_plugin_client::{Plugin, Reports, Server, Timeouts};
use tutti_plugin_slot::tutti_buffers::MaxBlock;
use tutti_plugin_slot::tutti_plugin_types::{Host, Layout, Output, PluginSource, Process, Setup};
use tutti_plugin_slot::tutti_units::{SampleRate, Samples};
use tutti_plugin_slot::{PluginSlot, SlotEvent, SlotProcessor};

/// One slot of the app.
pub type Slot = PluginSlot<(Plugin, Reports)>;
/// Its half on the audio thread.
pub type Processor = SlotProcessor<(Plugin, Reports)>;
/// Whatever goes wrong.
pub type Failure = Box<dyn std::error::Error>;

/// On the audio thread, for each block, with the newest processor the main thread has sent.
pub fn play(
    processor: &mut Processor,
    block: Process<'_, '_, '_, f32>,
    deadline: Instant,
    out: &mut Output,
) {
    match processor.try_begin() {
        // A block that fails or is late is filled by the slot, and an event says what ended.
        Ok(mut playing) => drop(playing.process_deadline(block, deadline, out)),
        Err(gap) => drop(gap.fill(block.audio_out)),
    }
}

// Loads `source` into the slot: the first time, and after a crash.
fn load(
    slot: &mut Slot,
    server: &Server,
    source: &PluginSource,
    host: &Host,
) -> Result<(), Failure> {
    let loaded = server.load(source.clone(), host).wait()?;
    let call = slot.install(loaded)?;
    Ok(slot.wait(call)?)
}

/// On the main thread. `to_audio` sends a processor to the audio thread.
///
/// # Errors
///
/// What the server or the slot refuses.
pub fn run(
    slot: &mut Slot,
    server: &Server,
    host: &Host,
    setup: Setup,
    first: &PluginSource,
    second: &PluginSource,
    to_audio: &mut dyn FnMut(Processor),
) -> Result<(), Failure> {
    load(slot, server, first, host)?;
    to_audio(slot.processor());

    let call = slot.save()?;
    let saved = slot.wait(call)?;

    // Another plugin in the same place: the one that plays does so until this one is ready.
    let other = server.load(second.clone(), host).wait()?;
    let call = slot
        .replace(other, setup.clone())
        .map_err(|failed| failed.into_parts().1)?;
    slot.wait(call)?;

    while let Some(event) = slot.try_next_event() {
        match event {
            // Its server is gone, a crash for one. The knobs and the last saved state are
            // the slot's, so the new instance gets them.
            SlotEvent::Ended(_) if slot.is_ready() && slot.instance_mut().is_none() => {
                load(slot, server, second, host)?;
            }
            // The ports or the parameters are others: the old processor gets gaps.
            SlotEvent::NeedsNewProcessor => to_audio(slot.processor()),
            _ => {}
        }
    }

    // In another run of the app. What was saved is of `first`, and says so.
    let mut again = Slot::from_saved(saved, setup);
    load(&mut again, server, first, host)
}

fn main() -> Result<(), Failure> {
    let mut arguments = std::env::args_os().skip(1);
    let usage = "app <plugin server> <plugin> <another plugin>";
    let server = arguments.next().ok_or(usage)?;
    let server = Server::spawn(server, Timeouts::new()).wait()?;
    let first = PluginSource::new(arguments.next().ok_or(usage)?);
    let second = PluginSource::new(arguments.next().ok_or(usage)?);
    let host = Host::new("app", "1.0");
    // The layout the app wants: here, what the first plugin offers.
    let ports = server.load(first.clone(), &host).wait()?.0.ports().wait()?;
    let block = MaxBlock::new(Samples::new(512)).ok_or("no frames in a block")?;
    let setup = Setup::new(SampleRate::HZ_44100, block, Layout::default_for(&ports));
    let mut slot = Slot::new(setup.clone());
    // An app with an audio thread sends it the processor, and `play` runs there.
    run(&mut slot, &server, &host, setup, &first, &second, &mut drop)
}
