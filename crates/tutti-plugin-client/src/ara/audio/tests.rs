use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::JoinHandle;
use std::time::Duration;
use tutti_ara::tutti_buffers::ChannelCount;

use tutti_ara::AudioSourceId;
use tutti_ipc_exchange::{Requester, Responder, channel};
use tutti_units::{FrameOffset, SampleRate, Samples};

use super::*;
use crate::ara::factory::AssertCell;

/// Only a hang runs this out.
const LIMIT: Duration = Duration::from_secs(60);

/// What a sample of an [`App`]'s is: it says its channel and its frame.
fn sample(channel: usize, frame: i64) -> f64 {
    (channel as f64) * 1_000_000.0 + frame as f64 + 0.5
}

/// An app's audio: source 2 is refused, source 3 panics on `open`, source 4 on `read`, source 5 fails on `read`,
/// source 6 waits in `read` for another reader to be in one, source 7 panics on drop, source 8 waits in its drop.
#[derive(Default)]
struct App {
    dropped: Arc<AtomicUsize>,
    meet: Arc<Meet>,
    gate: Option<Gate>,
}

/// Where a drop says it has begun, and waits to be let on.
#[derive(Clone)]
struct Gate {
    entered: Sender<()>,
    go: Arc<Mutex<Receiver<()>>>,
}

/// Two reads that each wait for the other to be inside the app.
#[derive(Default)]
struct Meet {
    inside: Mutex<usize>,
    came: std::sync::Condvar,
    missed: AtomicBool,
}

impl Meet {
    fn meet(&self) {
        let mut inside = lock(&self.inside);
        *inside += 1;
        self.came.notify_all();
        let (_inside, waited) = self
            .came
            .wait_timeout_while(inside, LIMIT, |inside| *inside < 2)
            .expect("not poisoned");
        self.missed.fetch_or(waited.timed_out(), Ordering::SeqCst);
    }
}

struct Source {
    of: u64,
    dropped: Arc<AtomicUsize>,
    meet: Arc<Meet>,
    gate: Option<Gate>,
}

impl Drop for Source {
    fn drop(&mut self) {
        if self.of == 8
            && let Some(gate) = &self.gate
        {
            gate.entered.send(()).expect("the test listens");
            lock(&gate.go).recv_timeout(LIMIT).expect("let on");
        }
        self.dropped.fetch_add(1, Ordering::SeqCst);
        if self.of == 7 {
            panic!("a test's drop");
        }
    }
}

impl AudioAccess for App {
    fn open(
        &self,
        source: AudioSourceId,
        _: ReaderFormat,
    ) -> Result<Box<dyn AudioReader>, ReadError> {
        match source.get() {
            2 => Err(ReadError::new("no such file")),
            3 => panic!("a test's open"),
            of => Ok(Box::new(Source {
                of,
                dropped: Arc::clone(&self.dropped),
                meet: Arc::clone(&self.meet),
                gate: self.gate.clone(),
            })),
        }
    }
}

impl AudioReader for Source {
    fn read(
        &mut self,
        position: FrameOffset,
        buffers: &mut AudioBuffers<'_>,
    ) -> Result<(), ReadError> {
        match self.of {
            4 => panic!("a test's read"),
            5 => return Err(ReadError::new("the disk went away")),
            6 => self.meet.meet(),
            _ => {}
        }
        for channel in 0..buffers.channels().count() {
            let at = |frame: usize| sample(channel, position.get() + frame as i64);
            if let Some(out) = buffers.channel_f32(channel) {
                for (frame, out) in out.iter_mut().enumerate() {
                    *out = at(frame) as f32;
                }
            }
            if let Some(out) = buffers.channel_f64(channel) {
                for (frame, out) in out.iter_mut().enumerate() {
                    *out = at(frame);
                }
            }
        }
        Ok(())
    }
}

/// The server's end of one thread's exchange.
struct Asker {
    requester: Requester,
    reply: Vec<u8>,
}

impl Asker {
    fn ask_bytes(&mut self, request: &[u8]) -> (Tag, Vec<u8>) {
        let seq = self.requester.send(request).expect("sent");
        let len = self.requester.recv(seq, &mut self.reply).expect("answered");
        let tag = Tag::read(self.reply[0]).expect("a tag");
        (tag, self.reply[HEADER..len].to_vec())
    }

    fn ask(&mut self, request: Request) -> (Tag, Vec<u8>) {
        self.ask_bytes(&tutti_plugin_wire::encode("test", &request).expect("encoded"))
    }

    fn open(&mut self, reader: u64, source: u64, channels: u32, is_64_bit: bool) -> Tag {
        let channels = ChannelCount::try_from(channels).expect("a count");
        let format = ReaderFormat::new(channels, SampleRate::HZ_48000, Samples::new(1_000_000));
        let format = if is_64_bit {
            format.with_64_bit()
        } else {
            format
        };
        let source = AudioSourceId::new(source);
        self.ask(Request::Open {
            reader,
            source,
            format,
        })
        .0
    }

    fn read(&mut self, reader: u64, position: i64, frames: u32) -> (Tag, Vec<u8>) {
        self.ask(Request::Read {
            reader,
            position,
            frames,
        })
    }
}

/// An app with `threads` threads answering for it.
struct Threads {
    askers: Vec<Asker>,
    serving: Vec<JoinHandle<()>>,
    dropped: Arc<AtomicUsize>,
    meet: Arc<Meet>,
    mailbox: Arc<Mutex<Mailbox>>,
}

fn threads(count: usize) -> Threads {
    serving(count, App::default())
}

fn serving(count: usize, app: App) -> Threads {
    let (dropped, meet) = (Arc::clone(&app.dropped), Arc::clone(&app.meet));
    let access: Arc<dyn AudioAccess> = Arc::new(app);
    let asserts = AssertCell::default();
    let gone = Arc::new(AtomicBool::new(false));
    let mailbox = Arc::new(Mutex::new(Mailbox::new(None, asserts, gone)));
    let readers = Readers::default();
    let (mut askers, mut serving) = (Vec::new(), Vec::new());
    for _ in 0..count {
        let (requester, responder) = channel(layout().expect("a layout")).expect("an exchange");
        let served = Served {
            access: Arc::clone(&access),
            readers: Arc::clone(&readers),
            mailbox: Arc::clone(&mailbox),
        };
        serving.push(thread::spawn(move || served.serve(responder)));
        askers.push(Asker {
            requester,
            reply: vec![0; HEADER + DATA],
        });
    }
    Threads {
        askers,
        serving,
        dropped,
        meet,
        mailbox,
    }
}

fn error(data: &[u8]) -> String {
    let error: ReadError = tutti_plugin_wire::decode(data).expect("an error");
    error.to_string()
}

fn f32s(data: &[u8]) -> Vec<f32> {
    let (samples, rest) = data.as_chunks();
    assert!(rest.is_empty());
    samples
        .iter()
        .map(|&bytes| f32::from_ne_bytes(bytes))
        .collect()
}

fn f64s(data: &[u8]) -> Vec<f64> {
    let (samples, rest) = data.as_chunks();
    assert!(rest.is_empty());
    samples
        .iter()
        .map(|&bytes| f64::from_ne_bytes(bytes))
        .collect()
}

/// Every channel of `frames` frames from `position`, one channel after another.
fn planar(channels: usize, position: i64, frames: i64) -> Vec<f64> {
    (0..channels)
        .flat_map(|channel| (position..position + frames).map(move |frame| sample(channel, frame)))
        .collect()
}

#[test]
fn a_read_is_the_app_s_samples_channel_after_channel_at_either_width() {
    let mut threads = threads(1);
    let asker = &mut threads.askers[0];
    assert_eq!(asker.open(1, 1, 3, false), Tag::Done);
    assert_eq!(asker.open(2, 1, 6, true), Tag::Done);
    let (tag, data) = asker.read(1, -2, 5);
    assert_eq!(tag, Tag::Done);
    let expected: Vec<f32> = planar(3, -2, 5).iter().map(|&x| x as f32).collect();
    assert_eq!(f32s(&data), expected);
    let (tag, data) = asker.read(2, 100, 4);
    assert_eq!(tag, Tag::Done);
    assert_eq!(f64s(&data), planar(6, 100, 4));
}

#[test]
fn what_the_app_answers_comes_back_and_a_panic_is_caught() {
    let mut threads = threads(1);
    let asker = &mut threads.askers[0];
    assert_eq!(asker.open(1, 2, 2, false), Tag::Failed);
    assert_eq!(asker.open(2, 3, 2, false), Tag::Panicked);
    assert_eq!(asker.open(3, 4, 2, false), Tag::Done);
    assert_eq!(asker.read(3, 0, 1).0, Tag::Panicked);
    assert_eq!(asker.open(4, 5, 2, false), Tag::Done);
    let (tag, data) = asker.read(4, 0, 1);
    assert_eq!(tag, Tag::Failed);
    assert!(error(&data).contains("the disk went away"));
}

/// The numbers of the server's are checked: a reader that is not open, a read longer than a reply, and bytes that
/// are no request.
#[test]
fn a_bad_request_of_the_server_s_is_an_error_and_the_thread_goes_on() {
    let mut threads = threads(1);
    let asker = &mut threads.askers[0];
    let (tag, data) = asker.read(9, 0, 1);
    assert_eq!(tag, Tag::Failed);
    assert!(error(&data).contains("not open"));
    assert_eq!(asker.open(1, 1, 2, false), Tag::Done);
    let most = tutti_plugin_wire::audio::most_frames(ChannelCount::STEREO, false) as u32;
    let (tag, data) = asker.read(1, 0, most + 1);
    assert_eq!(tag, Tag::Failed);
    assert!(error(&data).contains("longer than a reply"));
    assert_eq!(asker.read(1, 0, u32::MAX).0, Tag::Failed);
    assert_eq!(asker.open(2, 1, u32::from(u16::MAX), true), Tag::Failed);
    assert_eq!(asker.read(2, 0, 0).0, Tag::Failed);
    let (tag, data) = asker.ask_bytes(&[0xff; 16]);
    assert_eq!(tag, Tag::Failed);
    assert!(error(&data).contains("cannot be read"));
    assert_eq!(asker.read(1, 0, most).0, Tag::Done);
}

#[test]
fn a_reader_is_dropped_by_its_close_and_the_rest_when_the_server_is_gone() {
    let mut threads = threads(2);
    let asker = &mut threads.askers[0];
    assert_eq!(asker.open(1, 1, 2, false), Tag::Done);
    assert_eq!(asker.open(2, 1, 2, false), Tag::Done);
    assert_eq!(asker.ask(Request::Close { reader: 1 }).0, Tag::Done);
    // Dropped before the reply was sent.
    assert_eq!(threads.dropped.load(Ordering::SeqCst), 1);
    assert_eq!(asker.read(1, 0, 1).0, Tag::Failed);
    threads.askers.clear();
    for serving in threads.serving {
        serving.join().expect("the thread ends");
    }
    assert_eq!(threads.dropped.load(Ordering::SeqCst), 2);
}

/// The server hears a reader is closed when the app's is dropped, not before.
#[test]
fn a_close_is_answered_after_the_drop() {
    let (entered, inside) = mpsc::channel();
    let (go, gone_on) = mpsc::channel();
    let gate = Gate {
        entered,
        go: Arc::new(Mutex::new(gone_on)),
    };
    let mut threads = serving(
        1,
        App {
            gate: Some(gate),
            ..App::default()
        },
    );
    let asker = &mut threads.askers[0];
    assert_eq!(asker.open(1, 8, 2, false), Tag::Done);
    let close = tutti_plugin_wire::encode("test", &Request::Close { reader: 1 }).expect("encoded");
    let seq = asker.requester.send(&close).expect("sent");
    inside.recv_timeout(LIMIT).expect("the drop begins");
    assert!(
        asker.requester.try_recv(seq, &mut asker.reply).is_err(),
        "answered inside the drop"
    );
    go.send(()).expect("waited for");
    asker
        .requester
        .recv(seq, &mut asker.reply)
        .expect("answered");
}

#[test]
fn a_panic_in_the_drop_of_a_reader_is_counted() {
    let mut threads = threads(1);
    let asker = &mut threads.askers[0];
    assert_eq!(asker.open(1, 7, 2, false), Tag::Done);
    assert_eq!(asker.ask(Request::Close { reader: 1 }).0, Tag::Done);
    assert_eq!(lock(&threads.mailbox).panics, 1);
}

/// A server that answers the request without opening the exchanges ends nothing by itself.
#[test]
fn threads_a_server_never_took_are_ended() {
    let (responder, _peer) = Responder::create(layout().expect("a layout")).expect("an exchange");
    let starting = Starting {
        stops: vec![responder.disconnect_handle()],
    };
    let served = Served {
        access: Arc::new(App::default()),
        readers: Readers::default(),
        mailbox: threads(0).mailbox,
    };
    let (ended, serving) = mpsc::channel();
    thread::spawn(move || {
        served.serve(responder);
        ended.send(())
    });
    drop(starting);
    serving.recv_timeout(LIMIT).expect("the thread ends");
}

#[test]
fn two_threads_are_inside_the_app_at_once() {
    let mut threads = threads(2);
    let mut second = threads.askers.pop().expect("two");
    let mut first = threads.askers.pop().expect("two");
    assert_eq!(first.open(1, 6, 2, false), Tag::Done);
    assert_eq!(first.open(2, 6, 2, false), Tag::Done);
    let (done, both): (Sender<Tag>, Receiver<Tag>) = mpsc::channel();
    let other = done.clone();
    thread::spawn(move || done.send(first.read(1, 0, 1).0));
    thread::spawn(move || other.send(second.read(2, 0, 1).0));
    for _ in 0..2 {
        assert_eq!(both.recv_timeout(LIMIT * 2), Ok(Tag::Done));
    }
    assert!(
        !threads.meet.missed.load(Ordering::SeqCst),
        "one read waited for the other to end"
    );
}
