//! A server does not trust its client to be in order: a client of this file's own sends it what `tutti-plugin-client`
//! never would.

use std::io::Write as _;
use std::process::{Child, Command, Stdio};

use tutti_ipc_channel::{HandleSender, Receiver, channel};
use tutti_ipc_exchange::Responder;
use tutti_plugin_client::tutti_ara::{
    self, AssertMode, DocumentProperties, Generation, HostServices,
};
use tutti_plugin_contract::{Format, Rig};
use tutti_plugin_types::InstanceId;
use tutti_plugin_wire as wire;
use tutti_plugin_wire::{Answer, Ask, Hello, MAX_MESSAGE, Message, Request, ara};

use crate::hosting::example;
use crate::support::{NoAudio, shell_id};

const PLUGIN: InstanceId = InstanceId(1);
const FACTORY: InstanceId = InstanceId(2);
const INITIALIZED: InstanceId = InstanceId(3);
const DOCUMENT: InstanceId = InstanceId(4);
const NOTHING: InstanceId = InstanceId(99);

struct Client {
    child: Child,
    sender: HandleSender,
    receiver: Receiver,
    calls: u64,
    /// The end this client would answer the document's audio on.
    audio: Option<Responder>,
}

impl Drop for Client {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Client {
    fn spawn() -> Client {
        let (sender, mut receiver, child_end) = channel(MAX_MESSAGE).expect("a channel");
        let mut command = Command::new(example("contract-server"));
        command.stdin(Stdio::piped());
        let share = child_end.share_with(&mut command);
        let mut child = command.spawn().expect("the server starts");
        let handles = share.handles(&child).expect("the handles");
        let mut stdin = child.stdin.take().expect("a pipe");
        writeln!(stdin, "{handles}").expect("the server reads");
        let mut message = Vec::new();
        receiver.recv(&mut message).expect("a first message");
        wire::decode::<Hello>(&message).expect("a hello");
        Client {
            child,
            sender,
            receiver,
            calls: 0,
            audio: None,
        }
    }

    /// Sends `ask` and returns its number.
    fn send(&mut self, plugin: InstanceId, ask: Ask<'_>) -> u64 {
        self.calls += 1;
        let request = Request {
            call: self.calls,
            plugin,
            ask,
        };
        let message = wire::encode("test", &request).expect("encoded");
        // A server that has ended takes nothing more, which the wait for its answer finds.
        let _ = self.sender.send(&message);
        self.calls
    }

    fn ara(&mut self, target: InstanceId, ask: ara::Ask<'_>) -> u64 {
        self.send(target, Ask::Ara(ask))
    }

    /// The answer of the call numbered `call`: whatever the server says besides is passed by.
    fn answer(&mut self, call: u64) -> Result<Answer, tutti_plugin_types::Error> {
        let mut message = Vec::new();
        loop {
            self.receiver
                .recv(&mut message)
                .expect("the server answers");
            if let Message::Answer {
                call: answered,
                answer,
                ..
            } = wire::decode(&message).expect("a message")
                && answered == call
            {
                return answer;
            }
        }
    }

    fn ask(
        &mut self,
        target: InstanceId,
        ask: ara::Ask<'_>,
    ) -> Result<ara::Answer, tutti_ara::Error> {
        let call = self.ara(target, ask);
        match self.answer(call) {
            Ok(Answer::Ara(answer)) => answer,
            other => panic!("not an ARA answer: {other:?}"),
        }
    }

    /// With the test plugin loaded, its factory, an initialization and a document.
    fn with_a_document(rig: &Rig) -> Client {
        let mut client = Client::spawn();
        let load = client.send(
            PLUGIN,
            Ask::Load {
                file: rig.file(Format::Clap).into(),
                id: Some(shell_id(Format::Clap)),
                host_name: "raw".to_owned(),
                host_version: "1".to_owned(),
            },
        );
        client.answer(load).expect("loaded");
        client
            .ask(PLUGIN, ara::Ask::Factory { factory: FACTORY })
            .expect("a factory");
        client
            .ask(
                FACTORY,
                ara::Ask::Initialize {
                    initialized: INITIALIZED,
                    generation: Generation::V2_3Final,
                    assert_mode: AssertMode::Count,
                },
            )
            .expect("initialized");
        client.create_document().expect("a document");
        client
    }

    /// Asks for the document, with one exchange for its audio.
    fn create_document(&mut self) -> Result<ara::Answer, tutti_ara::Error> {
        let (audio, peer) =
            Responder::create(wire::audio::layout().expect("a layout")).expect("memory");
        let handles = Vec::from(peer);
        self.audio = Some(audio);
        let ask = ara::Ask::Create {
            document: DOCUMENT,
            services: HostServices::builder(NoAudio).build().facts(),
            audio: 1,
            properties: DocumentProperties::new(),
        };
        self.calls += 1;
        let request = Request {
            call: self.calls,
            plugin: INITIALIZED,
            ask: Ask::Ara(ask),
        };
        let message = wire::encode("test", &request).expect("encoded");
        self.sender
            .send_with_handles(&message, &handles)
            .expect("the server reads");
        match self.answer(self.calls) {
            Ok(Answer::Ara(answer)) => answer,
            other => panic!("not an ARA answer: {other:?}"),
        }
    }
}

#[track_caller]
fn refused(answer: Result<ara::Answer, tutti_ara::Error>) {
    assert!(answer.is_err(), "not refused: {answer:?}");
}

fn end(cycle: u64) -> ara::Ask<'static> {
    ara::Ask::End {
        cycle,
        finish: true,
    }
}

#[test]
fn what_comes_out_of_order_is_an_error_and_the_server_goes_on() {
    let rig = Rig::ara_shell();
    let mut client = Client::with_a_document(&rig);
    let store = || ara::Ask::Store { filter: None };
    refused(client.ask(NOTHING, store()));
    refused(client.ask(
        NOTHING,
        ara::Ask::Initialize {
            initialized: InstanceId(5),
            generation: Generation::V2_3Final,
            assert_mode: AssertMode::Count,
        },
    ));
    // An end with no begin, then one after its cycle has ended.
    refused(client.ask(DOCUMENT, end(1)));
    client.ara(DOCUMENT, ara::Ask::Begin { cycle: 2 });
    client.ask(DOCUMENT, end(2)).expect("the cycle ends");
    refused(client.ask(DOCUMENT, end(2)));
    // A call outside its cycle.
    let call = ara::Ask::Edit {
        cycle: 3,
        place: 0,
        call: ara::Call::DestroyPlaybackRegion(tutti_ara::PlaybackRegionId::new(9)),
    };
    client.ara(DOCUMENT, call);
    refused(client.ask(DOCUMENT, end(3)));
    client.ara(NOTHING, ara::Ask::Release);
    client.ara(NOTHING, ara::Ask::Unbind);
    client
        .ask(DOCUMENT, store())
        .expect("the document works on");
}

#[test]
fn an_ara_request_that_cannot_be_read_ends_the_server() {
    let mut client = Client::spawn();
    // An ARA request of no kind there is, after the fields before it.
    let ask = ara::Ask::Release;
    let request = Request {
        call: 1,
        plugin: PLUGIN,
        ask: Ask::Ara(ask),
    };
    let mut bytes = wire::encode("test", &request).expect("encoded");
    bytes.truncate(bytes.len() - 1);
    bytes.extend([0xff; 16]);
    client.calls = 1;
    client.sender.send(&bytes).expect("the server reads");
    // One that a server going on would answer.
    let after = client.ara(PLUGIN, ara::Ask::Factory { factory: FACTORY });
    let mut message = Vec::new();
    while client.receiver.recv(&mut message).is_ok() {
        if let Message::Answer { call, .. } = wire::decode(&message).expect("a message") {
            assert_ne!(call, after, "the server went on");
        }
    }
    client.child.wait().expect("the server has ended");
}
