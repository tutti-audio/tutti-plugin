//! Does a slot hear what is done in an Audio Unit's window, and is it still there after the plugin
//! is loaded again? Only a person at the window can say. On macOS; it makes no sound.
//!
//! ```bash
//! cargo run -p tutti-plugin-slot --features server --example slot_window
//! ```
//!
//! The program is also the server the plugin runs in. It ends after five minutes, whatever it is
//! waiting for.

#[cfg(target_os = "macos")]
fn main() -> std::process::ExitCode {
    if tutti_plugin_server::started_as_server() {
        return tutti_plugin_server::run().into();
    }
    match window::run() {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("it did not work: {error}");
            std::process::ExitCode::FAILURE
        }
    }
}

#[cfg(not(target_os = "macos"))]
fn main() {
    println!("this needs an Audio Unit: run it on macOS");
}

#[cfg(target_os = "macos")]
mod window {
    use std::error::Error;
    use std::io::BufRead as _;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc::{Receiver, channel};
    use std::thread;
    use std::time::{Duration, Instant};

    use tutti_plugin_client::{Plugin, Reports, Server, Timeouts};
    use tutti_plugin_slot::tutti_buffers::{ChannelCount, MaxBlock, Planes, PlanesMut};
    use tutti_plugin_slot::tutti_param::Param;
    use tutti_plugin_slot::tutti_plugin_db::PluginId;
    use tutti_plugin_slot::tutti_plugin_types::{Host, Layout, Output, ParamId, Process, Setup};
    use tutti_plugin_slot::tutti_rt_notify::Notifiers;
    use tutti_plugin_slot::tutti_units::{Normalized, SampleRate, Samples};
    use tutti_plugin_slot::{PluginSlot, SlotProcessor};

    const FRAMES: usize = 512;
    const LIMIT: Duration = Duration::from_secs(30);
    /// For the whole program: the waits for the person and for the plugin add up to more.
    const WHOLE: Duration = Duration::from_secs(300);
    const DELAY: &str = "au:aufx/dely/appl";

    type Slot = PluginSlot<(Plugin, Reports)>;
    type Failure = Box<dyn Error>;

    struct App {
        slot: Slot,
        server: Server,
        host: Host,
        /// The delay's wet mix.
        mix: ParamId,
        layout: Layout,
        lines: Receiver<String>,
    }

    pub(crate) fn run() -> Result<(), Failure> {
        // The server ends with this process.
        thread::spawn(|| {
            thread::sleep(WHOLE);
            eprintln!("\nfive minutes are over: send back all of this terminal");
            std::process::exit(2);
        });
        let host = Host::new("slot window", "1.0");
        let server =
            Server::spawn(std::env::current_exe()?, Timeouts::new().with_spawn(LIMIT)).wait()?;
        let id: PluginId = DELAY.parse()?;
        let mut loaded = server.load(id, &host).wait_timeout(LIMIT)?;
        let mix = loaded
            .0
            .params()
            .wait_timeout(LIMIT)?
            .into_iter()
            .flatten()
            .find(|p| (p.range().start(), p.range().end()) == (0.0, 100.0))
            .ok_or("no wet mix")?
            .id();
        let layout = Layout::default_for(&loaded.0.ports().wait_timeout(LIMIT)?);
        let block = MaxBlock::new(Samples::new(FRAMES)).ok_or("a block size")?;
        let setup = Setup::new(SampleRate::HZ_48000, block, layout.clone());
        let (notifiers, tick) = Notifiers::new();
        let tick = tick.ok_or("no tick")?;
        thread::spawn(move || tick.run());
        let mut slot = Slot::new(setup, &notifiers);
        let call = slot.install(loaded)?;
        slot.wait(call)?;

        let (say, lines) = channel();
        thread::spawn(move || {
            for line in std::io::stdin().lock().lines().map_while(Result::ok) {
                if say.send(line).is_err() {
                    return;
                }
            }
        });
        let mut app = App {
            slot,
            server,
            host,
            mix,
            layout,
            lines,
        };

        let processor = app.slot.processor();
        let is_over = Arc::new(AtomicBool::new(false));
        let audio = {
            let (layout, is_over) = (app.layout.clone(), Arc::clone(&is_over));
            thread::spawn(move || play(processor, &layout, &is_over))
        };
        let answers = app.steps();
        is_over.store(true, Ordering::Relaxed);
        audio.join().map_err(|_| "the audio thread panicked")?;
        let answers = answers?;
        println!("\nSend back all of this terminal. In short:");
        for answer in answers {
            println!("  {answer}");
        }
        Ok(())
    }

    impl App {
        fn steps(&mut self) -> Result<Vec<String>, Failure> {
            let mut answers = Vec::new();
            let knob = self.knob()?;
            self.open()?;
            println!(
                "\n1. In the window, drag Dry/Wet Mix from the middle to somewhere near one end.\n   \
                 Then press Enter here."
            );
            let edits = self.wait_for_enter(&knob)?;
            let turned = knob.load().get();
            answers.push(format!(
                "1. after the drag the slot's knob reads {turned:.2} (0.50 before); {edits} edits told"
            ));

            println!("\n2. The plugin is saved, taken out and loaded again.");
            let call = self.slot.save()?;
            let saved = self.slot.wait(call)?;
            let call = self.slot.remove()?;
            self.slot.wait(call)?;
            let loaded = self
                .server
                .load(DELAY.parse::<PluginId>()?, &self.host)
                .wait_timeout(LIMIT)?;
            let call = self.slot.install(loaded)?;
            self.slot.wait(call)?;
            self.open()?;
            println!(
                "   Is Dry/Wet Mix in the new window where you left it? Type y or n, then Enter."
            );
            let answer = self.answer(&knob)?;
            let kept = saved.params.iter().find(|p| p.id == self.mix);
            answers.push(format!(
                "2. where you left it: {answer}; saved {:?}, the knob now reads {:.2}",
                kept.map(|p| p.value.get()),
                knob.load().get()
            ));

            println!("\n3. Now the program turns the knob, four times. Watch the window.");
            for to in [0.9, 0.1, 0.9, 0.1] {
                println!("   {to:.1}");
                knob.store(Normalized::clamped(to));
                self.go_on(Duration::from_secs(3));
            }
            println!("   Did Dry/Wet Mix in the window jump each time? Type y or n, then Enter.");
            let answer = self.answer(&knob)?;
            answers.push(format!("3. the window followed the knob: {answer}"));
            Ok(answers)
        }

        fn knob(&self) -> Result<Param<Normalized>, Failure> {
            Ok(self.slot.params().param(self.mix).ok_or("no knob")?)
        }

        fn open(&mut self) -> Result<(), Failure> {
            let controller = self.slot.instance_mut().ok_or("no plugin")?;
            let mut editor = controller.editor().ok_or("the unit has no window")?;
            editor.open_window("slot window").wait_timeout(LIMIT)?;
            Ok(())
        }

        /// Takes what the slot tells for `time`, and prints it. Returns how many edits it told.
        fn go_on(&mut self, time: Duration) -> usize {
            let end = Instant::now() + time;
            let mut edits = 0;
            loop {
                while let Some(event) = self.slot.try_next_event() {
                    let text = format!("{event:?}");
                    edits += usize::from(text.contains("Edit {"));
                    println!("     told {text}");
                }
                if Instant::now() >= end {
                    return edits;
                }
                thread::sleep(Duration::from_millis(20));
            }
        }

        /// A line from the terminal, while the slot is looked after.
        fn line(&mut self, knob: &Param<Normalized>) -> Result<(String, usize), Failure> {
            // What was typed before the question is no answer to it.
            while self.lines.try_recv().is_ok() {}
            let end = Instant::now() + Duration::from_secs(90);
            let mut edits = 0;
            let mut last = knob.load().get();
            loop {
                edits += self.go_on(Duration::from_millis(100));
                let now = knob.load().get();
                if (now - last).abs() > 0.05 {
                    println!("     the slot's knob reads {now:.2}");
                    last = now;
                }
                if let Ok(line) = self.lines.try_recv() {
                    return Ok((line, edits));
                }
                if Instant::now() > end {
                    return Ok(("(no answer in 90 s)".to_owned(), edits));
                }
            }
        }

        fn wait_for_enter(&mut self, knob: &Param<Normalized>) -> Result<usize, Failure> {
            Ok(self.line(knob)?.1)
        }

        fn answer(&mut self, knob: &Param<Normalized>) -> Result<String, Failure> {
            Ok(self.line(knob)?.0)
        }
    }

    /// Blocks of silence, as an audio callback would have them. No device is opened.
    fn play(
        mut processor: SlotProcessor<(Plugin, Reports)>,
        layout: &Layout,
        is_over: &AtomicBool,
    ) {
        let silence = vec![0.0_f32; FRAMES * 8];
        let inputs: Vec<_> = layout
            .inputs()
            .iter()
            .flatten()
            .filter_map(|map| {
                let length = FRAMES * map.channels().count();
                Planes::new(&silence[..length], map.channels()).ok()
            })
            .collect();
        let mut audio = vec![0.0_f32; FRAMES * 2];
        let mut out = Output::new(&Default::default());
        while !is_over.load(Ordering::Relaxed) {
            let Ok(output) = PlanesMut::new(&mut audio, ChannelCount::STEREO) else {
                return;
            };
            let mut outputs = [output];
            match processor.try_begin() {
                Ok(playing) => {
                    let block = Process::new(Samples::new(FRAMES))
                        .audio_in(&inputs)
                        .audio_out(&mut outputs);
                    let deadline = Instant::now() + Duration::from_millis(100);
                    let _ = playing.process_deadline(block, deadline, &mut out);
                }
                Err(gap) => drop(gap.fill(&mut outputs)),
            }
            thread::sleep(Duration::from_millis(10));
        }
    }
}
