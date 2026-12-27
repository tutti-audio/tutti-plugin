//! Plays middle C for a second, like the `play` example, with the plugin in a separate process.
//!
//! ```bash
//! cargo run --example play_in_server -- path/to/plugin.clap
//! ```
//!
//! If the plugin crashes, only that process ends, and this program gets an error.

use std::error::Error;
use std::thread;
use std::time::{Duration, Instant};

use tutti_plugin::buffers::{ChannelCount, MaxBlock, PlanesMut};
use tutti_plugin::midi1::channel_voice::NoteNumber;
use tutti_plugin::server::{Server, Timeouts};
use tutti_plugin::units::{SampleRate, Samples, Velocity};
use tutti_plugin::{
    ChildProgram, Event, Host, Layout, Output, Process, ProcessError, Setup, Timed,
};

/// How many samples per channel the plugin makes at a time.
const BLOCK_SIZE: usize = 512;

/// How long to wait for the plugin before giving up.
const TIMEOUT: Duration = Duration::from_secs(10);

fn main() -> Result<(), Box<dyn Error>> {
    // The server is this same program, started a second time. In that second process, `init` runs the server and never
    // returns, so it must come first.
    let program = ChildProgram::init()?;

    let path = std::env::args()
        .nth(1)
        .ok_or("usage: play_in_server <plugin file>")?;
    let server = Server::spawn(&program, Timeouts::new().with_spawn(TIMEOUT)).recv()?;

    // The plugin is in another process, so each call returns a `Reply` to wait for.
    let host = Host::new("play example", "1.0");
    let (mut plugin, _reports) = server.load(path, &host).recv_timeout(TIMEOUT)?;

    // Use the audio inputs and outputs the plugin has switched on by default.
    let layout = Layout::default_for(&plugin.ports().recv_timeout(TIMEOUT)?);
    let frames = Samples::new(BLOCK_SIZE);
    let setup = Setup::new(SampleRate::HZ_48000, MaxBlock::new(frames).unwrap(), layout);
    let mut output = Output::new(&setup.capacity);
    let (controller, mut processor) = plugin.activate::<f32>(setup).recv_timeout(TIMEOUT)?;

    // Start middle C at the beginning of the first block.
    let note = Event::NoteOn {
        port: 0,
        channel: 0,
        key: NoteNumber::new(60).unwrap(),
        velocity: Velocity::new(0.8).unwrap(),
        id: None,
    };
    processor.push_event(Timed::new(Samples::ZERO, note))?;

    // A real app does this in its audio callback. This example expects no audio inputs and one
    // stereo output, as most instruments have.
    let audio_thread = thread::spawn(move || -> Result<_, ProcessError> {
        // All the samples of the left channel, then all those of the right.
        let mut samples = [0.0_f32; 2 * BLOCK_SIZE];
        let mut peak = 0.0_f32;

        let one_second = 48_000 / BLOCK_SIZE;
        for _ in 0..one_second {
            // Ask for a block, then wait for it. With several plugins, send to all of them before waiting for any, and
            // they work at the same time.
            processor.send(Process::new(frames))?;
            let stereo = PlanesMut::new(&mut samples, ChannelCount::STEREO).unwrap();
            // A real app uses the time its audio device needs the block by.
            let deadline = Instant::now() + TIMEOUT;
            processor.recv_deadline(deadline, &mut [stereo], &mut output)?;

            for sample in samples {
                peak = peak.max(sample.abs());
            }
        }
        Ok((processor, peak))
    });
    let (processor, peak) = audio_thread.join().expect("the audio thread panicked")?;
    println!("played for one second, peak level {peak}");

    controller.close(processor).recv_timeout(TIMEOUT)?;
    Ok(())
}
