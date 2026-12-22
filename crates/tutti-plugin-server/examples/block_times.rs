//! How long an audio callback takes through a server against in process, and how many blocks miss a deadline of half
//! their length. It runs for about a minute; run it on an idle machine:
//!
//! ```sh
//! cargo build --release -p tutti-shared-plugin
//! cargo run --release -p tutti-plugin-server --features clap --example block_times -- measure
//! ```
//!
//! Each callback runs the host's test plugin (stereo and a mono side chain, next to no work of its own, so the figures
//! are the cost of getting there and back) once per loaded instance: in process one after another, in the server all
//! sent and then all received. Callbacks come at the block's period at 48 kHz, so the server's threads are woken from
//! sleep as they are under a device. The server is this program, started by itself.

use std::process::ExitCode;
use std::thread;
use std::time::{Duration, Instant};

use tutti_plugin_client::tutti_buffers::{ChannelCount, MaxBlock, Planes, PlanesMut};
use tutti_plugin_client::tutti_plugin_types::Layout;
use tutti_plugin_client::tutti_units::{SampleRate, Samples};
use tutti_plugin_client::{Output, Process, Server, ServerOptions, Setup};
use tutti_plugin_db::{ClapId, PluginId};
use tutti_rt_main_thread::MainThreadMarker;

const RATE: f64 = 48_000.0;
const RUN: Duration = Duration::from_millis(4500);
const LIMIT: Duration = Duration::from_secs(10);

fn main() -> ExitCode {
    if std::env::args().nth(1).as_deref() != Some("measure") {
        return tutti_plugin_server::run();
    }
    match measure() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

type Failure = Box<dyn std::error::Error>;

/// The figures of one run: each callback's time, sorted, and the blocks that missed.
struct Figures {
    times: Vec<Duration>,
    missed: u64,
    blocks: u64,
}

impl Figures {
    fn print(&mut self, hosting: &str, frames: usize, plugins: usize) {
        self.times.sort_unstable();
        let at = |part: usize| {
            let index = (self.times.len() * part / 100).min(self.times.len() - 1);
            self.times[index].as_secs_f64() * 1e6
        };
        println!(
            "{frames:>4} frames {plugins:>2} plugins {hosting:<10} median {:>8.1} us  99% {:>8.1} us  worst {:>8.1} us  \
             missed {} of {} blocks",
            at(50),
            at(99),
            at(100),
            self.missed,
            self.blocks,
        );
    }
}

/// The audio of one plugin's block.
struct Audio {
    main: Vec<f32>,
    side: Vec<f32>,
    out: Vec<f32>,
}

impl Audio {
    fn new(frames: usize) -> Audio {
        Audio {
            main: vec![0.25; 2 * frames],
            side: vec![0.25; frames],
            out: vec![0.0; 2 * frames],
        }
    }
}

fn setup(layout: Layout, frames: usize) -> Result<Setup, Failure> {
    let rate = SampleRate::new(RATE).ok_or("no rate")?;
    let block = MaxBlock::new(Samples::new(frames)).ok_or("no block")?;
    Ok(Setup::new(rate, block, layout))
}

/// Runs `callback` at the block's period for [`RUN`], on this thread.
fn paced(frames: usize, mut callback: impl FnMut(Instant)) -> Vec<Duration> {
    let period = Duration::from_secs_f64(frames as f64 / RATE);
    let count = (RUN.as_secs_f64() / period.as_secs_f64()) as usize;
    let mut times = Vec::with_capacity(count);
    let mut next = Instant::now() + period;
    for _ in 0..count {
        thread::sleep(next.saturating_duration_since(Instant::now()));
        let start = Instant::now();
        callback(start);
        times.push(start.elapsed());
        next = (next + period).max(Instant::now());
    }
    times
}

/// Gives the calling thread the priority an audio callback has, as the server gives its own.
#[cfg(unix)]
fn prioritize_realtime() -> Result<(), thread_priority::Error> {
    use thread_priority::unix::{
        RealtimeThreadSchedulePolicy, ThreadSchedulePolicy, set_thread_priority_and_policy,
        thread_native_id,
    };
    let priority = thread_priority::ThreadPriorityValue::try_from(70_u8)
        .map_err(|_| thread_priority::Error::Priority("out of range"))?;
    set_thread_priority_and_policy(
        thread_native_id(),
        thread_priority::ThreadPriority::Crossplatform(priority),
        ThreadSchedulePolicy::Realtime(RealtimeThreadSchedulePolicy::Fifo),
    )
}

/// Gives the calling thread the priority an audio callback has, as the server gives its own.
#[cfg(not(unix))]
fn prioritize_realtime() -> Result<(), thread_priority::Error> {
    thread_priority::set_current_thread_priority(thread_priority::ThreadPriority::Max)
}

fn library() -> Result<std::path::PathBuf, Failure> {
    let name = format!(
        "{}tutti_shared_plugin{}",
        std::env::consts::DLL_PREFIX,
        std::env::consts::DLL_SUFFIX
    );
    let exe = std::env::current_exe()?;
    exe.ancestors()
        .skip(1)
        .map(|dir| dir.join(&name))
        .find(|path| path.is_file())
        .ok_or_else(|| {
            "build the test plugin first: cargo build --release -p tutti-shared-plugin".into()
        })
}

fn in_process(path: &std::path::Path, frames: usize, plugins: usize) -> Result<Figures, Failure> {
    let main = MainThreadMarker::new().ok_or("not the main thread")?;
    let id = PluginId::Clap(ClapId::new("tutti.shared".to_owned()).ok_or("an id")?);
    let mut controllers = Vec::new();
    let mut active = Vec::new();
    for _ in 0..plugins {
        let host = tutti_plugin_host::Host::new("block_times", "1");
        let mut plugin = tutti_plugin_host::Load::new(path, &id, host).run(main)?;
        let layout = Layout::default_for(&plugin.ports()?);
        let (controller, processor) = plugin
            .activate::<f32>(setup(layout, frames)?)
            .map_err(|failed| failed.into_parts().1)?;
        controllers.push(controller);
        active.push((processor, Audio::new(frames)));
    }
    let figures = thread::scope(|scope| {
        let active = &mut active;
        scope
            .spawn(move || {
                let _ = prioritize_realtime();
                let mut out = Output::new(&Default::default());
                let mut missed = 0;
                let half = Duration::from_secs_f64(frames as f64 / RATE / 2.0);
                let times = paced(frames, |start| {
                    for (processor, audio) in active.iter_mut() {
                        let (Ok(main), Ok(side)) = (
                            Planes::new(&audio.main, ChannelCount::STEREO),
                            Planes::new(&audio.side, ChannelCount::MONO),
                        ) else {
                            return;
                        };
                        let Ok(output) = PlanesMut::new(&mut audio.out, ChannelCount::STEREO)
                        else {
                            return;
                        };
                        let (inputs, mut outputs) = ([main, side], [output]);
                        let block = Process::new(Samples::new(frames))
                            .audio_in(&inputs)
                            .audio_out(&mut outputs);
                        let _ = processor.process(block, &mut out);
                    }
                    // A serial host is late for every plugin of a callback that is.
                    if start.elapsed() > half {
                        missed += active.len() as u64;
                    }
                });
                let blocks = (times.len() * active.len()) as u64;
                Figures {
                    times,
                    missed,
                    blocks,
                }
            })
            .join()
    });
    for (controller, (processor, _)) in controllers.into_iter().zip(active) {
        controller
            .close(processor)
            .map_err(|failed| failed.into_parts().1)?;
    }
    figures.map_err(|_| "the callback panicked".into())
}

fn in_server(path: &std::path::Path, frames: usize, plugins: usize) -> Result<Figures, Failure> {
    let server = Server::spawn(ServerOptions::new(std::env::current_exe()?))?;
    let id = PluginId::Clap(ClapId::new("tutti.shared".to_owned()).ok_or("an id")?);
    let mut controllers = Vec::new();
    let mut active = Vec::new();
    for _ in 0..plugins {
        let host = tutti_plugin_client::Host::new("block_times", "1");
        let mut plugin = server.load(path, &id, host).recv_timeout(LIMIT)?;
        let layout = Layout::default_for(&plugin.ports().recv_timeout(LIMIT)?);
        let (controller, processor) = plugin
            .activate::<f32>(setup(layout, frames)?)
            .recv_timeout(LIMIT)?
            .map_err(|failed| failed.into_parts().1)?;
        if let (0, Some(refused)) = (active.len(), controller.realtime_refused()) {
            println!("the server's audio threads have no real-time priority: {refused:?}");
        }
        controllers.push(controller);
        active.push((processor, Audio::new(frames)));
    }
    let figures = thread::scope(|scope| {
        let active = &mut active;
        scope
            .spawn(move || {
                let _ = prioritize_realtime();
                let mut out = Output::new(&Default::default());
                let half = Duration::from_secs_f64(frames as f64 / RATE / 2.0);
                let times = paced(frames, |start| {
                    for (processor, audio) in active.iter_mut() {
                        let (Ok(main), Ok(side)) = (
                            Planes::new(&audio.main, ChannelCount::STEREO),
                            Planes::new(&audio.side, ChannelCount::MONO),
                        ) else {
                            return;
                        };
                        // A refused send is counted by the processor.
                        let _ = processor
                            .send(&Process::new(Samples::new(frames)).audio_in(&[main, side]));
                    }
                    for (processor, audio) in active.iter_mut() {
                        let Ok(output) = PlanesMut::new(&mut audio.out, ChannelCount::STEREO)
                        else {
                            return;
                        };
                        // So is a miss.
                        let _ = processor.recv_deadline(start + half, &mut [output], &mut out);
                    }
                });
                let blocks = (times.len() * active.len()) as u64;
                let missed = active
                    .iter()
                    .map(|(processor, _)| processor.counts().blocks_lost.total())
                    .sum();
                Figures {
                    times,
                    missed,
                    blocks,
                }
            })
            .join()
    });
    for (controller, (processor, _)) in controllers.into_iter().zip(active) {
        controller
            .close(processor)
            .recv_timeout(LIMIT)?
            .map_err(|failed| failed.into_parts().1)?;
    }
    figures.map_err(|_| "the callback panicked".into())
}

fn measure() -> Result<(), Failure> {
    let folder = std::env::current_exe()?
        .parent()
        .ok_or("no folder")?
        .join("block_times-plugin");
    std::fs::create_dir_all(&folder)?;
    let path = folder.join("shared.clap");
    std::fs::copy(library()?, &path)?;

    match thread::spawn(prioritize_realtime).join() {
        Ok(Ok(())) => println!("real-time priority is granted to this process"),
        Ok(Err(e)) => println!("real-time priority is refused to this process: {e:?}"),
        Err(_) => return Err("the priority check panicked".into()),
    }
    for frames in [64, 128, 512] {
        for plugins in [1, 16] {
            in_process(&path, frames, plugins)?.print("in process", frames, plugins);
            in_server(&path, frames, plugins)?.print("server", frames, plugins);
        }
    }
    Ok(())
}
