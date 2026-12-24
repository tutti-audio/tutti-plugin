//! Loads an instrument plugin, plays middle C for a second and prints how loud it was.
//!
//! ```bash
//! cargo run --example play -- path/to/plugin.clap
//! ```
//!
//! It works with whatever audio inputs and outputs the plugin has: the buffers are made from the layout, before any
//! audio runs.
//!
//! The plugin runs inside this program. To run it in a separate process, see `play_in_server`.

use std::error::Error;
use std::thread;

use tutti_plugin::buffers::{ChannelMap, MaxBlock, Planes, PlanesMut};
use tutti_plugin::in_process::Plugin;
use tutti_plugin::midi1::channel_voice::NoteNumber;
use tutti_plugin::units::{SampleRate, Samples, Velocity};
use tutti_plugin::{
    Event, Host, Layout, MainThreadMarker, Output, Process, ProcessError, Setup, Timed,
};

/// How many samples per channel the plugin makes at a time.
const BLOCK_SIZE: usize = 512;

fn main() -> Result<(), Box<dyn Error>> {
    let path = std::env::args().nth(1).ok_or("usage: play <plugin file>")?;

    // Plugins must be loaded on the main thread. The marker proves that this is it.
    let main_thread = MainThreadMarker::new().ok_or("not on the main thread")?;
    let host = Host::new("play example", "1.0");
    let mut plugin = Plugin::load(path, &host, main_thread).try_recv()?;

    // Use the audio inputs and outputs the plugin has switched on by default.
    let layout = Layout::default_for(&plugin.ports()?);
    // Memory for each port that is switched on, silent for now: all the samples of its first channel, then all those of
    // its second, and so on. A port that is off gets no buffer.
    let buffers = |ports: &[Option<ChannelMap>]| -> Vec<(ChannelMap, Vec<f32>)> {
        let on = ports.iter().flatten();
        on.map(|&map| (map, vec![0.0; map.channels().count() * BLOCK_SIZE]))
            .collect()
    };
    let inputs = buffers(layout.inputs());
    let mut outputs = buffers(layout.outputs());
    let frames = Samples::new(BLOCK_SIZE);
    let setup = Setup::new(SampleRate::HZ_48000, MaxBlock::new(frames).unwrap(), layout);
    // The plugin writes its own events here, such as the notes of an arpeggiator.
    let mut output = Output::new(&setup.capacity);

    // An active plugin has two halves: the controller stays on the main thread, and the processor goes to the audio
    // thread.
    let (controller, mut processor) = plugin.activate::<f32>(setup)?;

    // Start middle C at the beginning of the first block.
    let note = Event::NoteOn {
        port: 0,
        channel: 0,
        key: NoteNumber::new(60).unwrap(),
        velocity: Velocity::new(0.8).unwrap(),
        id: None,
    };
    processor.push_event(Timed::new(Samples::ZERO, note))?;

    // A real app does this in its audio callback.
    let audio_thread = thread::spawn(move || -> Result<_, ProcessError> {
        // The views the plugin reads and writes the buffers through. They are made once: nothing below allocates.
        let inputs: Vec<Planes<'_, f32>> = inputs
            .iter()
            .map(|(map, samples)| Planes::new(samples, map.channels()).expect("whole channels"))
            .collect();
        let mut outputs: Vec<PlanesMut<'_, f32>> = outputs
            .iter_mut()
            .map(|(map, samples)| PlanesMut::new(samples, map.channels()).expect("whole channels"))
            .collect();
        let mut peak = 0.0_f32;

        let one_second = 48_000 / BLOCK_SIZE;
        for _ in 0..one_second {
            let block = Process::new(frames)
                .audio_in(&inputs)
                .audio_out(&mut outputs);
            processor.process(block, &mut output)?;

            for port in &outputs {
                for channel in port.iter() {
                    for sample in channel {
                        peak = peak.max(sample.abs());
                    }
                }
            }
        }
        Ok((processor, peak))
    });
    let (processor, peak) = audio_thread.join().expect("the audio thread panicked")?;
    println!("played for one second, peak level {peak}");

    // Closing needs both halves, so the plugin cannot be closed while it is still playing.
    controller.close(processor)?;
    Ok(())
}
