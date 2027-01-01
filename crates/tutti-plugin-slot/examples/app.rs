//! What an app does with one slot, for a plugin in a server. The crate's documentation shows this
//! file.

use std::path::PathBuf;
use std::sync::mpsc::{Receiver, SyncSender, TrySendError, sync_channel};
use std::time::Instant;

use tutti_plugin_client::{Plugin, Reports, Server, Timeouts};
use tutti_plugin_slot::tutti_buffers::MaxBlock;
use tutti_plugin_slot::tutti_plugin_types::{Host, Layout, Output, PluginSource, Process, Setup};
use tutti_plugin_slot::tutti_rt_notify::Notifiers;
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

/// On the audio thread, between blocks: takes the newest processor the main thread has sent, and
/// sends the one it had back, since dropping one frees memory.
pub fn take_new(
    processor: &mut Processor,
    new: &Receiver<Processor>,
    retired: &SyncSender<Processor>,
) {
    while let Ok(newer) = new.try_recv() {
        let old = std::mem::replace(processor, newer);
        // The channel has room while the main thread empties it as often as it sends one. If it
        // has none, the old one is leaked: it is not to be freed here.
        if let Err(TrySendError::Full(old) | TrySendError::Disconnected(old)) =
            retired.try_send(old)
        {
            std::mem::forget(old);
        }
    }
}

/// What the app keeps for the slot, on the main thread.
#[derive(Debug)]
pub struct App {
    /// The place for the plugin.
    pub slot: Slot,
    /// The server the plugin is in. A crash of the plugin ends it.
    pub server: Server,
    /// Wakes a task that polls the slot. An app has one for all it is woken by.
    pub notifiers: Notifiers,
    server_path: PathBuf,
    source: PluginSource,
    setup: Setup,
    host: Host,
}

impl App {
    /// Starts a server and puts the plugin of `source` in a new slot, with the layout the app
    /// wants: here, what the plugin offers.
    ///
    /// # Errors
    ///
    /// What the server or the slot refuses.
    pub fn new(server_path: PathBuf, source: PluginSource) -> Result<App, Failure> {
        let host = Host::new("app", "1.0");
        let server = Server::spawn(&server_path, Timeouts::new()).wait()?;
        let mut loaded = server.load(source.clone(), &host).wait()?;
        let ports = loaded.0.ports().wait()?;
        let block = MaxBlock::new(Samples::new(512)).ok_or("no frames in a block")?;
        let setup = Setup::new(SampleRate::HZ_44100, block, Layout::default_for(&ports));
        let (notifiers, tick) = Notifiers::new();
        let tick = tick.ok_or("no tick for the notifiers")?;
        std::thread::spawn(move || tick.run());
        let mut slot = Slot::new(setup.clone(), &notifiers);
        let call = slot.install(loaded)?;
        slot.wait(call)?;
        Ok(App {
            slot,
            server,
            notifiers,
            server_path,
            source,
            setup,
            host,
        })
    }

    /// The setup its plugin is activated with.
    pub fn setup(&self) -> &Setup {
        &self.setup
    }

    /// Each time the app's loop goes round. `to_audio` sends a processor to the audio thread.
    ///
    /// # Errors
    ///
    /// What a new server or the slot refuses.
    pub fn go_on(&mut self, to_audio: &mut dyn FnMut(Processor)) -> Result<(), Failure> {
        while let Some(event) = self.slot.try_next_event() {
            // The ports or the layout are others: the old processor gets gaps.
            if matches!(event, SlotEvent::NeedsNewProcessor) {
                to_audio(self.slot.processor());
            }
        }
        // The plugin crashed, and its server is gone with it. The knobs and the last saved state
        // are the slot's, so the next instance gets them. A try that fails is made again the next
        // time round; an app would wait longer between tries.
        if self.slot.is_empty() && !self.slot.is_moving() {
            self.server = Server::spawn(&self.server_path, Timeouts::new()).wait()?;
            let loaded = self.server.load(self.source.clone(), &self.host).wait()?;
            let call = self.slot.install(loaded)?;
            self.slot.wait(call)?;
        }
        Ok(())
    }

    /// Another plugin in the same place: the one that plays does so until this one is ready.
    ///
    /// # Errors
    ///
    /// What the server or the slot refuses. The old plugin then stays.
    pub fn replace(&mut self, source: PluginSource) -> Result<(), Failure> {
        let mut loaded = self.server.load(source.clone(), &self.host).wait()?;
        // The new plugin has ports of its own: an instrument in the place of an effect has no
        // audio input.
        let mut setup = self.setup.clone();
        setup.layout = Layout::default_for(&loaded.0.ports().wait()?);
        let call = self.slot.replace(loaded, setup.clone())?;
        self.slot.wait(call)?;
        self.setup = setup;
        self.source = source;
        Ok(())
    }
}

fn main() -> Result<(), Failure> {
    let mut arguments = std::env::args_os().skip(1);
    let usage = "app <plugin server> <plugin> <another plugin>";
    let server = PathBuf::from(arguments.next().ok_or(usage)?);
    let first = PluginSource::new(arguments.next().ok_or(usage)?);
    let second = PluginSource::new(arguments.next().ok_or(usage)?);

    let mut app = App::new(server, first)?;
    // An app with an audio thread sends it the processors by a channel. There, `take_new` takes
    // them and `play` runs; the old ones come back to be dropped.
    let (send, receive) = sync_channel(8);
    let (retire, retired) = sync_channel(8);
    let mut processor = app.slot.processor();
    let mut to_audio = |processor| {
        retired.try_iter().for_each(drop);
        // Full only if the audio thread has stopped.
        drop(send.try_send(processor));
    };

    // For the project file.
    let call = app.slot.save()?;
    let saved = app.slot.wait(call)?;

    app.replace(second)?;
    app.go_on(&mut to_audio)?;
    take_new(&mut processor, &receive, &retire);

    // In another run of the app. What was saved is of `first`, and says so: a plugin that is
    // not installed is still named by it, with its knobs.
    let again = Slot::from_saved(saved, app.setup().clone(), &app.notifiers);
    println!("saved: {:?}", again.to_saved().plugin);
    Ok(())
}
