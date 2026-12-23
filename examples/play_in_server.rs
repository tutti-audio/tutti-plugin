//! Plays one note through a plugin in a server process: `play_in_server <plugin file>`.

use std::error::Error;
use std::thread;
use std::time::{Duration, Instant};

use tutti_plugin::buffers::{ChannelCount, MaxBlock, PlanesMut};
use tutti_plugin::events::Timed;
use tutti_plugin::midi::channel_voice::NoteNumber;
use tutti_plugin::server::Server;
use tutti_plugin::units::{SampleRate, Samples, Velocity};
use tutti_plugin::{Event, Host, Layout, Output, Process, ProcessError, Setup};

const LIMIT: Duration = Duration::from_secs(10);

fn main() -> Result<(), Box<dyn Error>> {
    // In the server this program starts as its child, this call does not return.
    let program = tutti_plugin::ChildProgram::init()?;
    let file = std::env::args()
        .nth(1)
        .ok_or("usage: play_in_server <plugin file>")?;

    let server = Server::spawn(&program, LIMIT)?;
    let mut plugin = server
        .load(file.as_str(), &Host::new("play", "1.0"))
        .recv_timeout(LIMIT)?;
    let layout = Layout::default_for(&plugin.ports().recv_timeout(LIMIT)?);
    let frames = Samples::new(512);
    let block = MaxBlock::new(frames).ok_or("a block has a frame")?;
    let setup = Setup::new(SampleRate::HZ_48000, block, layout);
    let mut out = Output::new(&setup.capacity);
    let (controller, mut processor) = plugin.activate::<f32>(setup).recv_timeout(LIMIT)?;

    let note = Event::NoteOn {
        port: 0,
        channel: 0,
        key: NoteNumber::new(60).ok_or("a key")?,
        velocity: Velocity::new(0.8).ok_or("a velocity")?,
        id: None,
    };
    processor.push_event(Timed::new(Samples::ZERO, note))?;

    let mut samples = [0.0; 2 * 512];
    let audio = move || -> Result<_, ProcessError> {
        let mut peak = 0.0_f32;
        for _ in 0..94 {
            let mut outputs =
                [PlanesMut::new(&mut samples, ChannelCount::STEREO).expect("two planes")];
            // Several plugins are sent their blocks first and then waited for, so that they run at once.
            processor.send(&Process::new(frames))?;
            processor.recv_deadline(Instant::now() + LIMIT, &mut outputs, &mut out)?;
            peak = samples
                .iter()
                .fold(peak, |peak, sample| peak.max(sample.abs()));
        }
        Ok((processor, peak))
    };
    let (processor, peak) = thread::spawn(audio).join().expect("the audio thread")?;
    println!("one second played, peak {peak}");
    controller.close(processor).recv_timeout(LIMIT)?;
    Ok(())
}
