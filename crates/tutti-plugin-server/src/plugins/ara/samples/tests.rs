//! The server's side against a client of the test's own, which answers as it likes.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::Duration;
use tutti_plugin_wire as wire;

use tutti_ara::tutti_buffers::ChannelCount;
use tutti_ipc_exchange::Responder;
use tutti_plugin_wire::audio::{DATA, REQUEST};
use tutti_units::Samples;

use super::*;

/// Only a hang runs this out.
const LIMIT: Duration = Duration::from_secs(60);

/// What the client's threads saw, and how to answer: a reply is a tag byte and data.
type Answer = dyn Fn(Request) -> (u8, Vec<u8>) + Send + Sync;

/// `count` exchanges, each answered by a thread with `answer`.
fn linked(count: u32, answer: Arc<Answer>) -> (AppAudio, Ends) {
    let mut handles = Vec::new();
    for _ in 0..count {
        let (mut responder, peer) =
            Responder::create(layout().expect("a layout")).expect("an exchange");
        handles.extend(Vec::from(peer));
        let answer = Arc::clone(&answer);
        thread::spawn(move || {
            let mut request = [0; REQUEST];
            while let Ok(received) = responder.recv(&mut request) {
                let request = wire::decode(&request[..received.len]).expect("a request");
                let (tag, data) = answer(request);
                let mut reply = vec![0; HEADER];
                reply[0] = tag;
                reply.extend(data);
                // A case may have ended the exchange.
                let _ = responder.reply(received.seq, &reply);
            }
        });
    }
    let ends = Ends::default();
    let app = open(count, handles, &ends).expect("opened");
    (app, ends)
}

fn done(data: Vec<u8>) -> (u8, Vec<u8>) {
    (Tag::Done as u8, data)
}

/// What a sample is: it says its channel and its frame.
fn sample(channel: usize, frame: i64) -> f64 {
    (channel as f64) * 10_000_000.0 + frame as f64 + 0.5
}

fn format(channels: u32, is_64_bit: bool) -> ReaderFormat {
    let rate = tutti_units::SampleRate::HZ_48000;
    let channels = ChannelCount::try_from(channels).expect("a count");
    let format = ReaderFormat::new(channels, rate, Samples::new(10_000_000));
    if is_64_bit {
        format.with_64_bit()
    } else {
        format
    }
}

/// A client whose readers have [`sample`]s, and the frames of each read it was asked for.
fn samples(channels: usize, is_64_bit: bool, parts: Sender<(i64, u32)>) -> Arc<Answer> {
    Arc::new(move |request| match request {
        Request::Read {
            position, frames, ..
        } => {
            parts.send((position, frames)).expect("the test listens");
            let data = (0..channels)
                .flat_map(|channel| {
                    (position..position + i64::from(frames)).map(move |f| sample(channel, f))
                })
                .flat_map(|x| {
                    if is_64_bit {
                        x.to_ne_bytes().to_vec()
                    } else {
                        (x as f32).to_ne_bytes().to_vec()
                    }
                })
                .collect();
            done(data)
        }
        _ => done(Vec::new()),
    })
}

const SOURCE: AudioSourceId = AudioSourceId::new(1);

fn read_f32(
    reader: &mut dyn AudioReader,
    position: i64,
    channels: usize,
    frames: usize,
) -> (Result<(), ReadError>, Vec<Vec<f32>>) {
    let mut data = vec![vec![0.0_f32; frames]; channels];
    let planes = data.iter_mut().map(Vec::as_mut_slice);
    let mut buffers = AudioBuffers::from_f32(Samples::new(frames), planes).expect("buffers");
    let read = reader.read(FrameOffset::new(position), &mut buffers);
    drop(buffers);
    (read, data)
}

#[test]
fn a_read_longer_than_a_reply_is_made_in_parts_each_in_its_place() {
    for (channels, is_64_bit) in [(2, false), (6, false), (3, true)] {
        let (parts, asked) = mpsc::channel();
        let (app, _ends) = linked(1, samples(channels, is_64_bit, parts));
        let format = format(channels as u32, is_64_bit);
        let mut reader = app.open(SOURCE, format).expect("opened");
        let most = most_frames(
            ChannelCount::try_from(channels).expect("a count"),
            is_64_bit,
        );
        let frames = 2 * most + 7;
        let position = -5;
        if is_64_bit {
            let mut data = vec![vec![0.0_f64; frames]; channels];
            let planes = data.iter_mut().map(Vec::as_mut_slice);
            let mut buffers =
                AudioBuffers::from_f64(Samples::new(frames), planes).expect("buffers");
            reader
                .read(FrameOffset::new(position), &mut buffers)
                .expect("read");
            drop(buffers);
            for (channel, data) in data.iter().enumerate() {
                let right = (position..).map(|f| sample(channel, f));
                assert!(data.iter().copied().eq(right.take(frames)), "{channel}");
            }
        } else {
            let (read, data) = read_f32(&mut *reader, position, channels, frames);
            read.expect("read");
            for (channel, data) in data.iter().enumerate() {
                let right = (position..).map(|f| sample(channel, f) as f32);
                assert!(data.iter().copied().eq(right.take(frames)), "{channel}");
            }
        }
        drop(reader);
        let most = most as i64;
        assert_eq!(
            asked.try_iter().collect::<Vec<_>>(),
            [
                (position, most as u32),
                (position + most, most as u32),
                (position + 2 * most, 7),
            ]
        );
    }
}

#[test]
fn what_the_client_answers_is_checked() {
    let cases: [(u8, Vec<u8>, &str); 5] = [
        (Tag::Done as u8, vec![0; 7], "cannot be read"),
        (Tag::Done as u8, vec![0; DATA], "cannot be read"),
        (7, Vec::new(), "cannot be read"),
        (Tag::Failed as u8, vec![0xff; 9], "cannot be read"),
        (
            Tag::Failed as u8,
            wire::encode("test", &ReadError::new("the disk")).expect("encoded"),
            "the disk",
        ),
    ];
    for (tag, data, why) in cases {
        let answer: Arc<Answer> = Arc::new(move |request| match request {
            Request::Read { .. } => (tag, data.clone()),
            _ => done(Vec::new()),
        });
        let (app, _ends) = linked(1, answer);
        let mut reader = app.open(SOURCE, format(2, false)).expect("opened");
        let (read, _) = read_f32(&mut *reader, 0, 2, 4);
        let error = read.expect_err("a bad reply").to_string();
        assert!(error.contains(why), "{error}");
    }
}

/// So that `tutti-ara` treats the app's panic as it does one in process.
#[test]
fn a_panic_of_the_app_s_goes_on_in_the_server() {
    let answer: Arc<Answer> = Arc::new(|request| match request {
        Request::Open { source, .. } if source == SOURCE => done(Vec::new()),
        Request::Close { .. } => done(Vec::new()),
        _ => (Tag::Panicked as u8, Vec::new()),
    });
    let (app, _ends) = linked(1, answer);
    let other = AudioSourceId::new(2);
    assert!(catch_unwind(AssertUnwindSafe(|| app.open(other, format(2, false)))).is_err());
    let mut reader = app.open(SOURCE, format(2, false)).expect("opened");
    assert!(catch_unwind(AssertUnwindSafe(|| read_f32(&mut *reader, 0, 2, 4))).is_err());
    // The exchange is free again.
    drop(reader);
    app.open(SOURCE, format(2, false)).expect("opened");
}

/// A client whose reads say they are inside, on `inside`, and wait for a word on the receiver.
fn waiting(inside: Sender<()>, go: Receiver<()>) -> Arc<Answer> {
    let go = Mutex::new(go);
    let reads = AtomicUsize::new(0);
    Arc::new(move |request| match request {
        Request::Read { frames, .. } => {
            // The first two reads wait.
            if reads.fetch_add(1, Ordering::SeqCst) < 2 {
                inside.send(()).expect("the test listens");
                // A case that has ended the client drops the sender.
                let _ = lock(&go).recv_timeout(LIMIT);
            }
            done(vec![0; frames as usize * 8])
        }
        _ => done(Vec::new()),
    })
}

/// Two readers of one document, each read on a thread of its own.
fn two_reads(app: &AppAudio) -> Receiver<Result<(), ReadError>> {
    let (read, reads) = mpsc::channel();
    let readers = [(); 2].map(|()| app.open(SOURCE, format(2, false)).expect("opened"));
    for mut reader in readers {
        let read = read.clone();
        thread::spawn(move || read.send(read_f32(&mut *reader, 0, 2, 4).0));
    }
    reads
}

#[test]
fn with_two_exchanges_two_reads_are_out_at_once() {
    let (inside, entered) = mpsc::channel();
    let (go, gone_on) = mpsc::channel();
    // Both threads of the client share one answer, whose lock is taken one at a time: the second read says it is
    // inside before it asks for the lock.
    let (app, _ends) = linked(2, waiting(inside, gone_on));
    let reads = two_reads(&app);
    for _ in 0..2 {
        entered
            .recv_timeout(LIMIT)
            .expect("both reads reach the client");
    }
    go.send(()).expect("waited for");
    go.send(()).expect("waited for");
    for _ in 0..2 {
        reads.recv_timeout(LIMIT).expect("done").expect("read");
    }
}

#[test]
fn with_one_exchange_a_second_read_waits_for_it() {
    let (inside, entered) = mpsc::channel();
    let (go, gone_on) = mpsc::channel();
    let (app, _ends) = linked(1, waiting(inside, gone_on));
    let reads = two_reads(&app);
    entered
        .recv_timeout(LIMIT)
        .expect("a read reaches the client");
    go.send(()).expect("waited for");
    entered.recv_timeout(LIMIT).expect("and then the other");
    go.send(()).expect("waited for");
    for _ in 0..2 {
        reads.recv_timeout(LIMIT).expect("done").expect("read");
    }
}

#[test]
fn a_read_waiting_ends_when_the_client_is_gone() {
    let (inside, entered) = mpsc::channel();
    let (go, gone_on) = mpsc::channel();
    let (app, ends) = linked(1, waiting(inside, gone_on));
    let reads = two_reads(&app);
    entered
        .recv_timeout(LIMIT)
        .expect("a read reaches the client");
    // The one waiting for the answer and the one waiting for the exchange.
    ends.end();
    for _ in 0..2 {
        let read = reads.recv_timeout(LIMIT).expect("the wait ends");
        let error = read.expect_err("no answer").to_string();
        assert!(error.contains("gone"), "{error}");
    }
    let opened = app.open(SOURCE, format(2, false));
    assert!(opened.is_err());
    drop(go);
}

#[test]
fn a_reader_s_drop_waits_for_the_client_to_have_dropped_the_app_s() {
    let (inside, entered) = mpsc::channel();
    let (go, gone_on) = mpsc::channel::<()>();
    let gone_on = Mutex::new(gone_on);
    let answer: Arc<Answer> = Arc::new(move |request| {
        if matches!(request, Request::Close { .. }) {
            inside.send(()).expect("the test listens");
            let _ = lock(&gone_on).recv_timeout(LIMIT);
        }
        done(Vec::new())
    });
    let (app, _ends) = linked(1, answer);
    let reader = app.open(SOURCE, format(2, false)).expect("opened");
    let (dropped, after) = mpsc::channel();
    thread::spawn(move || {
        drop(reader);
        dropped.send(()).expect("the test listens");
    });
    entered
        .recv_timeout(LIMIT)
        .expect("the close reaches the client");
    assert!(after.try_recv().is_err(), "dropped before the client had");
    go.send(()).expect("waited for");
    after.recv_timeout(LIMIT).expect("dropped");
}

#[test]
fn a_document_made_after_the_client_is_gone_waits_for_nothing() {
    let ends = Ends::default();
    ends.end();
    let (_responder, peer) = Responder::create(layout().expect("a layout")).expect("an exchange");
    let app = open(1, peer.into(), &ends).expect("opened");
    assert!(app.open(SOURCE, format(2, false)).is_err());
}

#[test]
fn handles_that_are_not_the_exchanges_are_refused() {
    let ends = Ends::default();
    assert!(open(0, Vec::new(), &ends).is_err());
    assert!(open(2, Vec::new(), &ends).is_err());
    let (_responder, peer) = Responder::create(layout().expect("a layout")).expect("an exchange");
    assert!(open(u32::MAX, peer.into(), &ends).is_err());
}
