//! Follows a plugin in a separate process: gives it values, hears what it says, and learns how its
//! process ends.
//!
//! ```bash
//! cargo run --example follow_in_server -- path/to/plugin.clap
//! ```

use std::error::Error;
use std::time::{Duration, Instant};

use tutti_plugin::buffers::{ChannelCount, MaxBlock, PlanesMut};
use tutti_plugin::server::{Report, Server, Timeouts};
use tutti_plugin::units::{Normalized, SampleRate, Samples};
use tutti_plugin::{ChildProgram, Host, Layout, Notice, Output, Process, Setup};

const BLOCK_SIZE: usize = 512;

/// How long to wait for an answer before giving up.
const TIMEOUT: Duration = Duration::from_secs(30);

fn main() -> Result<(), Box<dyn Error>> {
    let program = ChildProgram::init()?;
    let path = std::env::args()
        .nth(1)
        .ok_or("usage: follow_in_server <plugin file>")?;
    let server = Server::spawn(&program, Timeouts::new().with_spawn(TIMEOUT)).wait()?;
    // A plugin that hangs is killed with its server, and the reports say so.
    server.set_timeouts(
        Timeouts::new()
            .with_call(TIMEOUT)
            .with_load(Duration::from_secs(600))
            .with_block(TIMEOUT),
    );

    let host = Host::new("follow example", "1.0");
    let (mut plugin, mut reports) = server.load(path, &host).wait()?;
    let layout = Layout::default_for(&plugin.ports().wait()?);
    let frames = Samples::new(BLOCK_SIZE);
    let setup = Setup::new(SampleRate::HZ_48000, MaxBlock::new(frames).unwrap(), layout);
    let mut output = Output::new(&setup.capacity);
    let (mut controller, mut processor) = plugin.activate::<f32>(setup).wait()?;

    // Every parameter the plugin lets you set, halfway, in one message.
    let values: Vec<_> = controller
        .check_writable()
        .into_iter()
        .filter_map(|(id, can)| can.ok().map(|()| (id, Normalized::clamped(0.5))))
        .collect();
    let given = controller.set_all(&values)?;

    // With no audio running, a flush takes the values to the plugin.
    processor.flush()?;
    processor.recv_deadline(Instant::now() + TIMEOUT, &mut [], &mut output)?;

    // A real app does this in its audio callback. This example expects no audio inputs and one
    // stereo output, as most instruments have.
    let mut samples = [0.0_f32; 2 * BLOCK_SIZE];
    let until = Instant::now() + Duration::from_secs(5);
    while Instant::now() < until {
        processor.send(Process::new(frames))?;
        let stereo = PlanesMut::new(&mut samples, ChannelCount::STEREO).unwrap();
        processor.recv_deadline(Instant::now() + TIMEOUT, &mut [stereo], &mut output)?;

        while let Some(report) = reports.try_next() {
            match report {
                Report::ValuesTaken(mark) if mark >= given => println!("the plugin has the values"),
                // A preset loaded in its window, say: read the values again.
                Report::Notice(Notice::ParamsChanged { values: true, .. }) | Report::Lost(_) => {
                    controller.read_values()?;
                }
                Report::ValuesRead { values, .. } => match values {
                    Ok(values) => println!("{} values", values.len()),
                    // If the server ended, the report of how comes next.
                    Err(error) => println!("the values were not read: {error}"),
                },
                Report::Ended(exit) => return Err(format!("the server ended: {exit:?}").into()),
                other => println!("{other:?}"),
            }
        }
    }

    controller.close(processor).wait()?;
    Ok(())
}
