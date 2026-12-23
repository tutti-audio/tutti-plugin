//! The doors of a library of the ARA test plugin that is open: its log, what it answers for a region's head and tail
//! time, and the calls it makes into the app. A program that has not loaded the plugin asks the one that has over a
//! socket ([`ask`], answered by [`serve`]).

// Each program that has these doors uses some of them.
#![allow(dead_code, reason = "shared by programs that each use some of them")]

use std::ffi::{CStr, c_char, c_void};
use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::Path;
use std::thread;
use std::time::Instant;

use libloading::{Library, Symbol};

pub(crate) fn lines(library: &Library) -> Vec<String> {
    // SAFETY: the shell's doors, whose signatures these are; a line is NUL-terminated and lives until the log is
    // cleared, which nothing here does.
    unsafe {
        let len: Symbol<'_, extern "C" fn() -> usize> =
            library.get(b"ara_shell_log_len\0").expect("the door");
        let line: Symbol<'_, extern "C" fn(usize) -> *const c_char> =
            library.get(b"ara_shell_log_line\0").expect("the door");
        (0..len())
            .map(|i| CStr::from_ptr(line(i)).to_string_lossy().into_owned())
            .collect()
    }
}

pub(crate) fn set_head_tail(library: &Library, head: f64, tail: f64) {
    // SAFETY: the shell's door, whose signature this is; nothing calls the plugin while its caller does.
    unsafe {
        let set: Symbol<'_, extern "C" fn(f64, f64)> =
            library.get(b"ara_shell_set_head_tail\0").expect("the door");
        set(head, tail);
    }
}

/// One `readAudioSamples` of the plug-in's.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Shape {
    /// Which of the readers it made with `hold_readers` on.
    pub(crate) reader: i32,
    pub(crate) position: i64,
    pub(crate) frames: i64,
    pub(crate) channels: u32,
    pub(crate) is_64_bit: bool,
}

/// What a read gave: whether it was answered true, and the samples, one channel after another.
#[derive(Debug)]
pub(crate) struct Read {
    pub(crate) done: bool,
    pub(crate) samples: Vec<f64>,
}

/// The plug-in reads, on the calling thread, into buffers that hold -1 before. How long the call took, in
/// nanoseconds, with what it gave.
fn read(library: &Library, shape: Shape) -> (u64, Read) {
    let len = shape.channels as usize * usize::try_from(shape.frames).expect("a length");
    // Of `f64`, so that it has room and is aligned for either width.
    let mut wide = vec![-1.0_f64; len];
    let mut narrow = vec![-1.0_f32; if shape.is_64_bit { 0 } else { len }];
    let out: *mut c_void = if shape.is_64_bit {
        wide.as_mut_ptr().cast()
    } else {
        narrow.as_mut_ptr().cast()
    };
    // SAFETY: the shell's doors, whose signatures these are; `out` has room for every channel's frames at the width.
    let (done, took) = unsafe {
        let reader: Symbol<'_, extern "C" fn(i32) -> usize> =
            library.get(b"ara_shell_reader\0").expect("the door");
        let door: Symbol<'_, unsafe extern "C" fn(usize, i64, i64, u32, i32, *mut c_void) -> i32> =
            library.get(b"ara_shell_audio_read\0").expect("the door");
        let reader = reader(shape.reader);
        assert!(reader != 0, "the plug-in has no reader {}", shape.reader);
        let started = Instant::now();
        let done = door(
            reader,
            shape.position,
            shape.frames,
            shape.channels,
            i32::from(shape.is_64_bit),
            out,
        );
        (done == 1, started.elapsed())
    };
    let samples = if shape.is_64_bit {
        wide
    } else {
        narrow.into_iter().map(f64::from).collect()
    };
    let took = u64::try_from(took.as_nanos()).unwrap_or(u64::MAX);
    (took, Read { done, samples })
}

/// Asks for playback to start, as the plug-in does.
fn start_playback(library: &Library) {
    // SAFETY: the shell's door, whose signature this is.
    unsafe {
        let door: Symbol<'_, extern "C" fn(i32, f64, f64)> =
            library.get(b"ara_shell_playback\0").expect("the door");
        door(0, 0.0, 0.0);
    }
}

/// Has the plug-in read a frame of its first reader in every block it processes from now on.
fn read_in_process(library: &Library) {
    // SAFETY: the shell's door, whose signature this is.
    unsafe {
        let door: Symbol<'_, extern "C" fn(i32)> = library
            .get(b"ara_shell_set_process_reads\0")
            .expect("the door");
        door(1);
    }
}

/// Runs one command on the calling thread:
///
/// - `read <reader> <position> <frames> <channels> <64>`: a byte, 1 for a read answered true, then the samples as
///   `f64`;
/// - `time <reader> <position> <frames> <channels> <64> <reads>`: `<answered> <median ns> <99th percentile ns>`;
/// - `playback`;
/// - `read-in-process`: every block the plug-in processes from now on reads a frame of its first reader.
pub(crate) fn run(library: &Library, command: &str) -> Vec<u8> {
    let mut words = command.split_whitespace();
    let kind = words.next().expect("a command");
    if kind == "playback" {
        start_playback(library);
        return Vec::new();
    }
    if kind == "read-in-process" {
        read_in_process(library);
        return vec![1];
    }
    let mut number = || -> i64 {
        let word = words.next().expect("an argument");
        word.parse().expect("a number")
    };
    let shape = Shape {
        reader: i32::try_from(number()).expect("an index"),
        position: number(),
        frames: number(),
        channels: u32::try_from(number()).expect("a count"),
        is_64_bit: number() != 0,
    };
    if kind == "read" {
        let (_, read) = read(library, shape);
        let samples = read.samples.iter().flat_map(|sample| sample.to_le_bytes());
        return std::iter::once(u8::from(read.done))
            .chain(samples)
            .collect();
    }
    let mut answered = 0_u32;
    let mut times: Vec<u64> = (0..number())
        .map(|_| {
            let (took, read) = read(library, shape);
            answered += u32::from(read.done);
            took
        })
        .collect();
    times.sort_unstable();
    let at = |per_cent: usize| times[(times.len() - 1) * per_cent / 100];
    format!("{answered} {} {}", at(50), at(99)).into_bytes()
}

/// The command of [`run`] that reads `shape`.
pub(crate) fn command(kind: &str, shape: Shape) -> String {
    let Shape {
        reader,
        position,
        frames,
        channels,
        is_64_bit,
    } = shape;
    format!(
        "{kind} {reader} {position} {frames} {channels} {}",
        u8::from(is_64_bit)
    )
}

/// What [`run`] answered a `read` with.
pub(crate) fn read_of(answer: &[u8]) -> Read {
    let (done, bytes) = answer.split_first().expect("an answer");
    let (samples, _) = bytes.as_chunks();
    Read {
        done: *done == 1,
        samples: samples
            .iter()
            .map(|&bytes| f64::from_le_bytes(bytes))
            .collect(),
    }
}

/// Listens for [`ask`], each on a thread of its own, which is one of the plug-in's: its address.
pub(crate) fn serve() -> SocketAddr {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("a port");
    let address = listener.local_addr().expect("its address");
    thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else {
                continue;
            };
            thread::spawn(move || {
                let mut lines = BufReader::new(&stream).lines().map_while(Result::ok);
                let (Some(library), Some(command)) = (lines.next(), lines.next()) else {
                    return;
                };
                // SAFETY: the ARA test shell, whose loading runs no code that asks anything of its loader.
                let library = unsafe { Library::new(&library) }.expect("the library opens");
                let answer = run(&library, &command);
                // An asker that is gone takes no answer.
                let _ = stream.write_all(&answer);
            });
        }
    });
    address
}

/// Has the program that [`serve`]s at `address` run `command` over the plug-in in `library`; `None` when it ended
/// first. Every command but `playback` answers at least a byte.
pub(crate) fn ask(address: SocketAddr, library: &Path, command: &str) -> Option<Vec<u8>> {
    let mut stream = TcpStream::connect(address).ok()?;
    let library = library.to_str().expect("a UTF-8 path");
    write!(stream, "{library}\n{command}\n").ok()?;
    let mut answer = Vec::new();
    stream.read_to_end(&mut answer).ok()?;
    (!answer.is_empty() || command == "playback").then_some(answer)
}
