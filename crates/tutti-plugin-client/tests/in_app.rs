//! A connection to a server in the app's own process, with a server that is a stub: it opens the
//! channel and answers what a trial has it answer, and otherwise does nothing, as a frozen main
//! thread does.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::{Duration, Instant};

use tutti_ipc_channel::{HandleReceiver, Sender as ChannelSender};
use tutti_plugin_client::tutti_buffers::MaxBlock;
use tutti_plugin_client::tutti_plugin_db::{AuId, PluginId};
use tutti_plugin_client::tutti_units::{Latency, SampleRate, Samples, Tail};
use tutti_plugin_client::{
    Accepts, Activation, Capacity, Controller, Error, ErrorKind, ExitCause, Front, Host,
    InAppConnector, InstanceId, Layout, Offer, Output, Plugin, Ports, Process, Processor, Reply,
    Reports, Server, Setup, Timeouts, TryWaitError, WaitTimeoutError,
};
use tutti_plugin_wire as wire;
use tutti_plugin_wire::{Answer, Hello, MAX_MESSAGE, Message, PROTOCOL, Request, VERSION};

/// Longer than anything here takes, so that a trial that would hang fails.
const LONG: Duration = Duration::from_secs(20);
/// A limit that a trial passes.
const LIMIT: Duration = Duration::from_millis(200);
/// Past [`LIMIT`] and a tick of the thread that enforces it, by a wide margin.
const PAST_LIMIT: Duration = Duration::from_millis(800);

/// A front that hands each connection to the trial.
struct Handing(Sender<Offer>);

impl Front for Handing {
    fn accept(&self, offer: Offer) -> Result<(), Error> {
        self.0
            .send(offer)
            .map_err(|_| Error::new(ErrorKind::Gone, "no server"))
    }
}

fn front() -> (InAppConnector, Receiver<Offer>) {
    let (sender, offers) = mpsc::channel();
    (InAppConnector::new(Arc::new(Handing(sender))), offers)
}

/// The server's side of one connection.
struct Stub {
    sender: ChannelSender,
    receiver: HandleReceiver,
    progress: tutti_plugin_client::Progress,
    /// The target of the request served last.
    last: InstanceId,
}

impl Stub {
    /// Takes the connection and says it is ready.
    fn take(offer: Offer) -> Stub {
        let (sender, receiver) = offer.end.open(MAX_MESSAGE).expect("the channel opens");
        let mut stub = Stub {
            sender,
            receiver,
            progress: offer.progress,
            last: InstanceId(0),
        };
        stub.progress.take_connection();
        let hello = Hello {
            protocol: PROTOCOL,
            version: VERSION.to_owned(),
        };
        let bytes = wire::encode("hello", &hello).expect("encodes");
        stub.sender.send(&bytes).expect("the client reads");
        stub
    }

    /// The next request: its number, its target and its name. Does not say it is taken.
    fn read(&mut self) -> (u64, InstanceId, &'static str) {
        let mut message = Vec::new();
        self.receiver.recv(&mut message).expect("a request");
        let Request { call, plugin, ask } = wire::decode(&message).expect("a request");
        (call, plugin, ask.name())
    }

    /// Reads the request named `name`, takes it and answers it.
    fn serve(&mut self, name: &str, answer: Answer) {
        let (call, plugin, asked) = self.read();
        assert_eq!(asked, name);
        self.last = plugin;
        self.progress.record_taken(call);
        let message = Message::Answer {
            call,
            plugin,
            answer: Ok(answer),
        };
        let bytes = wire::encode("answer", &message).expect("encodes");
        self.sender.send(&bytes).expect("the client reads");
    }

    fn say(&mut self, message: &Message) {
        let bytes = wire::encode("news", message).expect("encodes");
        self.sender.send(&bytes).expect("the client reads");
    }

    fn serve_load(&mut self) {
        let loaded = Answer::Loaded {
            editor: false,
            plugin_id: delay(),
            name: "Delay".to_owned(),
            vendor: None,
            version: None,
        };
        self.serve("load", loaded);
    }
}

fn connected(timeouts: Timeouts) -> (Server, Stub) {
    let (connector, offers) = front();
    let mut connecting = Server::connect(&connector, timeouts);
    let stub = Stub::take(offers.recv_timeout(LONG).expect("an offer"));
    let server = connecting.wait_timeout(LONG).expect("the server is ready");
    (server, stub)
}

/// An Audio Unit, as the in-app server loads.
fn delay() -> PluginId {
    PluginId::Au(AuId {
        kind: *b"aufx",
        subtype: *b"dely",
        manufacturer: *b"appl",
    })
}

fn host() -> Host {
    Host::new("trial", "1.0")
}

fn loaded(server: &Server, stub: &mut Stub, host: &Host) -> (Plugin, Reports) {
    let mut loading = server.load(delay(), host);
    stub.serve_load();
    loading.wait_timeout(LONG).expect("loads")
}

/// `plugin`, active, with a server that runs no block.
fn activated(plugin: Plugin, stub: &mut Stub) -> (Controller, Processor<f32>) {
    let block = MaxBlock::new(Samples::new(64)).expect("a block size");
    let setup = Setup::new(SampleRate::HZ_48000, block, Layout::default());
    let mut activating = plugin.activate::<f32>(setup);
    let activation = Activation::new(
        Latency::default(),
        Tail::default(),
        Ports::default(),
        Layout::default(),
    )
    .expect("no ports, no layout");
    stub.serve(
        "activate",
        Answer::Activated {
            activation: Box::new(activation),
            params: Vec::new(),
            bypass_param: None,
            realtime: None,
            accepts: Box::new(Accepts::default()),
            edits: Vec::new(),
        },
    );
    activating.wait_timeout(LONG).expect("activates")
}

fn kind_of<T>(reply: &mut Reply<T>) -> ErrorKind {
    match reply.wait_timeout(LONG) {
        Err(WaitTimeoutError::Failed(error)) => error.kind(),
        Err(WaitTimeoutError::Timeout) => panic!("no answer in time"),
        Ok(_) => panic!("it did not fail"),
    }
}

fn assert_ended(server: &Server, cause: ExitCause) {
    let exit = server.ended().wait_timeout(LONG).expect("it ends");
    assert_eq!(exit.cause(), cause);
    assert_eq!(exit.status(), None);
    assert_eq!(server.exit_status(), None);
}

#[test]
fn no_limit_counts_before_the_server_takes_the_connection() {
    let (connector, offers) = front();
    let mut connecting = Server::connect(&connector, Timeouts::new().with_spawn(LIMIT));
    let offer = offers.recv_timeout(LONG).expect("an offer");
    thread::sleep(PAST_LIMIT);
    assert!(matches!(connecting.try_wait(), Err(TryWaitError::Pending)));
    // Taken, and then nothing: now the limit runs.
    offer.progress.take_connection();
    assert_eq!(kind_of(&mut connecting), ErrorKind::TimedOut);
}

#[test]
fn no_limit_counts_before_the_server_takes_the_call() {
    let (server, mut stub) = connected(Timeouts::new().with_load(LIMIT));
    let mut loading = server.load(delay(), &host());
    let (call, _, name) = stub.read();
    assert_eq!(name, "load");
    thread::sleep(PAST_LIMIT);
    assert!(matches!(loading.try_wait(), Err(TryWaitError::Pending)));
    stub.progress.record_taken(call);
    assert_eq!(kind_of(&mut loading), ErrorKind::Gone);
    assert_ended(&server, ExitCause::TimedOut);
}

#[test]
fn kill_ends_a_connection_whose_server_does_nothing() {
    for by_killer in [false, true] {
        let (server, stub) = connected(Timeouts::new());
        let mut loading = server.load(delay(), &host());
        if by_killer {
            server.killer().kill();
        } else {
            server.kill();
        }
        assert_eq!(kind_of(&mut loading), ErrorKind::Gone);
        assert_ended(&server, ExitCause::Killed);
        assert_eq!(kind_of(&mut server.load(delay(), &host())), ErrorKind::Gone);
        drop(stub);
    }
}

#[test]
fn a_server_that_closes_the_channel_has_exited() {
    let (server, stub) = connected(Timeouts::new());
    let mut loading = server.load(delay(), &host());
    drop(stub);
    assert_eq!(kind_of(&mut loading), ErrorKind::Gone);
    assert_ended(&server, ExitCause::Exited);
}

#[test]
fn a_processor_that_waits_is_told_when_the_connection_ends() {
    let (server, mut stub) = connected(Timeouts::new());
    let (plugin, _reports) = loaded(&server, &mut stub, &host());
    let (mut controller, mut processor) = activated(plugin, &mut stub);
    processor
        .send(Process::new(Samples::new(64)))
        .expect("sends a block");
    let killer = server.killer();
    let killing = thread::spawn(move || {
        thread::sleep(LIMIT);
        killer.kill();
    });
    // The stub runs no block: only the end of the connection ends this wait in time.
    let mut out = Output::new(&Capacity::default());
    let error = processor
        .recv_deadline(Instant::now() + LONG, &mut [], &mut out)
        .expect_err("the server is killed");
    assert_eq!(error.kind(), ErrorKind::Gone);
    killing.join().expect("killed");
    assert_ended(&server, ExitCause::Killed);
    let error = processor
        .send(Process::new(Samples::new(64)))
        .expect_err("the server has ended");
    assert_eq!(error.kind(), ErrorKind::Gone);
    let error = controller.set_all(&[]).expect_err("the server has ended");
    assert_eq!(error.kind(), ErrorKind::Gone);
    drop(stub);
}

/// A `ServerKiller` may be an audio thread's: it ends nothing itself, and neither does the reader
/// while a notify function keeps it.
#[test]
fn a_killer_tells_the_processors_while_the_reader_is_in_a_notify_function() {
    let (server, mut stub) = connected(Timeouts::new().without_call().without_block());
    let is_holding = Arc::new(AtomicBool::new(false));
    let (release, held) = mpsc::channel::<()>();
    let held = std::sync::Mutex::new(held);
    let (entered, in_notify) = mpsc::channel();
    let hold = Arc::clone(&is_holding);
    let host = host().with_notify(move || {
        if hold.load(Ordering::Acquire) {
            let _ = entered.send(());
            let _ = held.lock().map(|held| held.recv_timeout(LONG));
        }
    });
    let (plugin, _reports) = loaded(&server, &mut stub, &host);
    let (mut controller, mut processor) = activated(plugin, &mut stub);
    is_holding.store(true, Ordering::Release);
    stub.say(&Message::Reached {
        plugin: stub.last,
        mark: 1,
    });
    in_notify.recv_timeout(LONG).expect("the function runs");
    processor
        .send(Process::new(Samples::new(64)))
        .expect("sends a block");
    let mut ended = server.ended();
    server.killer().kill();
    let mut out = Output::new(&Capacity::default());
    let error = processor
        .recv_deadline(Instant::now() + LONG, &mut [], &mut out)
        .expect_err("the server is killed");
    assert_eq!(error.kind(), ErrorKind::Gone);
    let error = controller.set_all(&[]).expect_err("the server has ended");
    assert_eq!(error.kind(), ErrorKind::Gone);
    // The reader says the rest, once the function returns.
    assert!(matches!(ended.try_wait(), Err(TryWaitError::Pending)));
    // For every later run of the function too: the one that holds may be the activation's, which the
    // reader runs after the answer.
    drop(release);
    let exit = ended.wait_timeout(LONG).expect("it ends");
    assert_eq!(exit.cause(), ExitCause::Killed);
}

#[test]
fn dropping_the_last_handle_waits_for_neither_the_server_nor_the_notify_function() {
    let (server, mut stub) = connected(Timeouts::new());
    let (release, held) = mpsc::channel::<()>();
    let (entered, in_notify) = mpsc::channel();
    let held = std::sync::Mutex::new(held);
    // Runs on the client's reader, and stays there as one that waits for the app's main thread.
    let host = host().with_notify(move || {
        let _ = entered.send(());
        let _ = held.lock().map(|held| held.recv_timeout(LONG));
    });
    let (plugin, reports) = loaded(&server, &mut stub, &host);
    in_notify.recv_timeout(LONG).expect("the function runs");
    let (dropped, is_dropped) = mpsc::channel();
    let dropping = thread::spawn(move || {
        drop((plugin, reports, server));
        let _ = dropped.send(());
    });
    is_dropped
        .recv_timeout(LONG / 2)
        .expect("the drop returns while the function runs");
    dropping.join().expect("dropped");
    drop(release);
}

#[test]
fn dropping_a_connection_no_server_took_closes_it() {
    let (connector, offers) = front();
    drop(Server::connect(&connector, Timeouts::new()));
    let offer = offers.recv_timeout(LONG).expect("an offer");
    let (_sender, mut receiver) = offer.end.open(MAX_MESSAGE).expect("the channel opens");
    assert!(receiver.recv(&mut Vec::new()).is_err());
}
