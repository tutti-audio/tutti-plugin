//! Plays one note through a plugin in this process: `play <plugin file>`.

use std::error::Error;
use std::thread;

use tutti_plugin::buffers::{ChannelCount, MaxBlock, PlanesMut};
use tutti_plugin::events::Timed;
use tutti_plugin::in_process::Plugin;
use tutti_plugin::midi::channel_voice::NoteNumber;
use tutti_plugin::units::{SampleRate, Samples, Velocity};
use tutti_plugin::{Event, Host, Layout, MainThreadMarker, Output, Process, ProcessError, Setup};

fn main() -> Result<(), Box<dyn Error>> {
    let main = MainThreadMarker::new().ok_or("not the main thread")?;
    let file = std::env::args().nth(1).ok_or("usage: play <plugin file>")?;

    let mut plugin = Plugin::load(file.as_str(), &Host::new("play", "1.0"), main)?;
    let layout = Layout::default_for(&plugin.ports()?);
    let frames = Samples::new(512);
    let block = MaxBlock::new(frames).ok_or("a block has a frame")?;
    let setup = Setup::new(SampleRate::HZ_48000, block, layout);
    let mut out = Output::new(&setup.capacity);
    let (controller, mut processor) = plugin.activate::<f32>(setup)?;

    let note = Event::NoteOn {
        port: 0,
        channel: 0,
        key: NoteNumber::new(60).ok_or("a key")?,
        velocity: Velocity::new(0.8).ok_or("a velocity")?,
        id: None,
    };
    processor.push_event(Timed::new(Samples::ZERO, note))?;

    // The processor is the audio thread's.
    let mut samples = [0.0; 2 * 512];
    let audio = move || -> Result<_, ProcessError> {
        let mut peak = 0.0_f32;
        for _ in 0..94 {
            let mut outputs =
                [PlanesMut::new(&mut samples, ChannelCount::STEREO).expect("two planes")];
            processor.process(Process::new(frames).audio_out(&mut outputs), &mut out)?;
            peak = samples
                .iter()
                .fold(peak, |peak, sample| peak.max(sample.abs()));
        }
        Ok((processor, peak))
    };
    let (processor, peak) = thread::spawn(audio).join().expect("the audio thread")?;
    println!("one second played, peak {peak}");
    controller.close(processor)?;
    Ok(())
}
