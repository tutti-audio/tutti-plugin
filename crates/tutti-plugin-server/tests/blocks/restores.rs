//! A request whose values were taken before a restore or a preset load, run after it. The client cannot make one run
//! that late at will, so these tests speak to the server themselves.

use std::io::Write as _;
use std::process::{Child, Command, Stdio};
use std::time::Instant;

use tutti_ipc_channel::{HandleSender, OwnedHandle, Receiver, channel};
use tutti_ipc_exchange::{Layout as Slots, Requester};
use tutti_param::ParamId;
use tutti_plugin_db::Format;
use tutti_plugin_types::{InstanceId, PresetLocation, StatePurpose};
use tutti_plugin_wire::block::{self, Header, Put, Shape};
use tutti_plugin_wire::table;
use tutti_plugin_wire::{
    Answer, Ask, Hello, MAX_MESSAGE, Message, Request, SERVER_FLAG, decode, encode,
};
use tutti_units::Normalized;

use crate::support::*;
use crate::{GAIN, fault};

/// The server, and one plugin in it.
struct RawClient {
    server: Child,
    sender: HandleSender,
    receiver: Receiver,
    calls: u64,
}

const PLUGIN: InstanceId = InstanceId(1);

impl RawClient {
    fn spawn() -> RawClient {
        let (sender, receiver, child_end) = channel(MAX_MESSAGE).expect("a channel");
        let mut command = Command::new(SERVER);
        command.arg(SERVER_FLAG).stdin(Stdio::piped());
        let share = child_end.share_with(&mut command);
        let mut server = command.spawn().expect("the server starts");
        let handles = share.handles(&server).expect("the handles");
        let mut stdin = server.stdin.take().expect("a pipe");
        writeln!(stdin, "{handles}").expect("told");
        let mut raw_client = RawClient {
            server,
            sender,
            receiver,
            calls: 0,
        };
        let mut hello = Vec::new();
        raw_client
            .receiver
            .recv(&mut hello)
            .expect("a first message");
        decode::<Hello>(&hello).expect("a hello");
        raw_client
    }

    fn ask(&mut self, ask: Ask<'_>, handles: Vec<OwnedHandle>) -> Answer {
        self.calls += 1;
        let request = Request {
            call: self.calls,
            plugin: PLUGIN,
            ask,
        };
        let message = encode("test", &request).expect("encoded");
        self.sender
            .send_with_handles(&message, &handles)
            .expect("the server listens");
        let mut message = Vec::new();
        loop {
            self.receiver
                .recv(&mut message)
                .expect("the server answers");
            if let Message::Answer { call, answer, .. } = decode(&message).expect("a message")
                && call == self.calls
            {
                return answer.unwrap_or_else(|e| panic!("{e}"));
            }
        }
    }

    fn gain(&mut self) -> Normalized {
        let id = ParamId::new(GAIN);
        match self.ask(Ask::Value { id }, Vec::new()) {
            Answer::Value(value) => value,
            other => panic!("not a value: {other:?}"),
        }
    }
}

impl Drop for RawClient {
    fn drop(&mut self) {
        let _ = self.server.kill();
        let _ = self.server.wait();
    }
}

/// A flush that gives `value` to the gain, as the act of `turn`.
fn flush(exchange: &mut Requester, shape: &Shape, turn: u64, value: Normalized) {
    let mut request = vec![0; shape.request_len()];
    let header = Header {
        mark: 0,
        flush: true,
        reset: false,
        end_notes: false,
        frames: 0,
        pushed_at: 0,
        steady_time: None,
        transport: None,
    };
    let mut put = Put::new(&mut request);
    header.put(&mut put);
    put.count(1);
    block::put_value(&mut put, ParamId::new(GAIN), value, turn);
    for _ in 0..3 {
        put.count(0);
    }
    let len = put.written().expect("room");
    let seq = exchange.send(&request[..len]).expect("sent");
    let mut reply = vec![0; shape.reply_len()];
    exchange
        .recv_deadline(seq, Instant::now() + LIMIT, &mut reply)
        .expect("a reply");
}

/// After what `replace` asks, a request from before it gives the plugin no value, and one from after it does.
fn older_values_are_given_to_nobody(
    format: Format,
    replace: impl FnOnce(&mut RawClient, u64) -> Ask<'static>,
) {
    let plugin_files = PluginFiles::new();
    // The setup of this plugin, read through the client.
    let setup = {
        let server = server();
        let mut plugin = load(&server, &plugin_files.shared(format));
        fault::setup_of(&mut plugin)
    };
    let file = plugin_files.shared(format);
    let mut raw_client = RawClient::spawn();
    let load = Ask::Load {
        file: Some(file.path.into_os_string()),
        id: Some(file.id),
        host_name: "restores".to_owned(),
        host_version: "1.0".to_owned(),
    };
    raw_client.ask(load, Vec::new());
    let shape = Shape::new::<f32>(&setup);
    let slots = Slots::new(shape.request_len(), shape.reply_len(), 2).expect("slots");
    let (mut exchange, peer) = Requester::create(slots).expect("an exchange");
    let activate = Ask::Activate {
        setup,
        wide: false,
        edits: Vec::new(),
        room: 64,
    };
    let (turn_table, table) = table::create(64).expect("a table");
    let mut handles: Vec<OwnedHandle> = peer.into();
    handles.push(table);
    raw_client.ask(activate, handles);

    let before = turn_table.draw();
    let turn = turn_table.draw();
    let ask = replace(&mut raw_client, turn);
    raw_client.ask(ask, Vec::new());
    let replaced = raw_client.gain();
    let other = Normalized::new(0.875).expect("in range");
    assert_ne!(replaced, other);
    flush(&mut exchange, &shape, before, other);
    assert_eq!(
        raw_client.gain(),
        replaced,
        "taken before the values were replaced"
    );
    flush(&mut exchange, &shape, turn_table.draw(), other);
    assert_eq!(raw_client.gain(), other);
}

#[test]
fn values_taken_before_a_restore_are_not_set_over_the_state() {
    for format in FORMATS {
        older_values_are_given_to_nobody(format, |raw_client, turn| {
            let saved = raw_client.ask(Ask::Save(StatePurpose::Project), Vec::new());
            let Answer::Saved { state, .. } = saved else {
                panic!("not a state: {saved:?}")
            };
            Ask::Restore(std::borrow::Cow::Owned(state), StatePurpose::Project, turn)
        });
    }
}

#[test]
fn values_taken_before_a_preset_load_are_not_set_over_the_preset() {
    older_values_are_given_to_nobody(Format::Clap, |_, turn| Ask::LoadPreset {
        location: std::borrow::Cow::Owned(PresetLocation::Plugin),
        key: Some("pad".into()),
        turn,
    });
}
