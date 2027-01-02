use std::time::Duration;

use tutti_ipc_exchange::{Layout as Slots, Responder};
use tutti_midi1::channel_voice::NoteNumber;
use tutti_param::ParamId;
use tutti_plugin_types::turn_table::TurnTable;
use tutti_plugin_types::{ParamAccepts, ParamFlags};
use tutti_units::{Normalized, Velocity};

use super::*;
use crate::gestures::Gestures;
use crate::values;

/// The values that follow a request's header, each with its turn.
fn read(server: &mut Responder, request: &mut [u8]) -> Vec<(u32, u64)> {
    // A limit that only a hang runs out.
    let received = server
        .recv_timeout(Duration::from_secs(60), request)
        .expect("a request");
    let mut get = Get::new(&request[..received.len]);
    Header::get(&mut get).expect("a header");
    let count = get.count().expect("a count");
    let values = (0..count)
        .map(|_| {
            let (value, turn) = block::get_value(&mut get).expect("a value");
            (value.id.get(), turn)
        })
        .collect();
    server.reply(received.seq, &[]).expect("replied");
    values
}

#[test]
fn a_request_out_before_a_restore_has_older_turns_and_the_next_one_newer() {
    let shape = Shape {
        max_block: 64,
        inputs: Vec::new(),
        outputs: Vec::new(),
        events: 4,
        notes: 4,
        param_changes: 4,
        out_events: 4,
        out_sysex_bytes: 8,
        out_param_changes: 4,
        sample: size_of::<f32>(),
    };
    let slots = Slots::new(shape.request_len(), shape.reply_len(), 2).expect("slots");
    let (exchange, peer) = Requester::create(slots).expect("an exchange");
    let mut server = Responder::open_owned(peer.into(), slots).expect("the other end");
    let mut request = vec![0; shape.request_len()];
    let id = ParamId::new(1);
    let (values, waiting) = values::channel(vec![(id, None)], TurnTable::new(1));
    let mut processor = Processor::<f32>::new(
        InstanceId(1),
        exchange,
        shape,
        waiting,
        Accepts::default(),
        Arc::new(Gestures::new(std::iter::empty())),
        Arc::default(),
        Arc::new(()),
        Arc::default(),
    );
    let value = Normalized::new(0.5).expect("in range");
    let block = || Process::new(Samples::new(64));

    let before = values.store(id, value).expect("stored");
    processor.send(block()).expect("sent");
    // The restore is asked for while that block is out.
    let (restore, turn) = values.begin_restore(Vec::new());
    assert_eq!(read(&mut server, &mut request), [(1, before)]);
    assert!(before < turn);

    // Its answer is never read, so the next send takes the late one. What is set now waits for the restore.
    let after = values.store(id, value).expect("stored");
    values.lock_table().finish_restore(restore, Some(&[]));
    let deadline = Instant::now();
    let _ = processor.recv_deadline(deadline, &mut [], &mut Output::new(&Default::default()));
    processor.send(block()).expect("sent");
    assert_eq!(read(&mut server, &mut request), [(1, after)]);
    assert!(after > turn);
}

/// A flush is no block: one that is given up loses none.
#[test]
fn a_missed_flush_counts_no_block() {
    let (mut processor, _server) = processor();
    processor.flush().expect("sent");
    let out = &mut Output::new(&Default::default());
    // Nothing answers, so the deadline has passed.
    let error = processor
        .recv_deadline(Instant::now(), &mut [], out)
        .expect_err("no answer");
    assert_eq!(error.kind(), ErrorKind::TimedOut, "{error}");
    assert_eq!(processor.counts().blocks_lost, Losses::ZERO);
}

/// A gesture that a missed flush began is known once the next send has taken the late answer.
#[test]
fn a_gesture_of_a_late_answer_is_known() {
    let shape = Shape {
        max_block: 64,
        inputs: Vec::new(),
        outputs: Vec::new(),
        events: 4,
        notes: 4,
        param_changes: 4,
        out_events: 4,
        out_sysex_bytes: 8,
        out_param_changes: 4,
        sample: size_of::<f32>(),
    };
    let slots = Slots::new(shape.request_len(), shape.reply_len(), 2).expect("slots");
    let (exchange, peer) = Requester::create(slots).expect("an exchange");
    let mut server = Responder::open_owned(peer.into(), slots).expect("the other end");
    let mut request = vec![0; shape.request_len()];
    let mut reply = vec![0; shape.reply_len()];
    let id = ParamId::new(1);
    let (_values, waiting) = values::channel(vec![(id, None)], TurnTable::new(1));
    let gestures = Arc::new(Gestures::new(waiting.ids()));
    let mut processor = Processor::<f32>::new(
        InstanceId(1),
        exchange,
        shape,
        waiting,
        Accepts::default(),
        gestures,
        Arc::default(),
        Arc::new(()),
        Arc::default(),
    );
    let mut out = Output::new(&Default::default());

    processor.flush().expect("sent");
    let is_past_deadline = processor.recv_deadline(Instant::now(), &mut [], &mut out);
    assert_eq!(
        is_past_deadline.expect_err("a miss").kind(),
        ErrorKind::TimedOut
    );
    let received = server
        .recv_timeout(Duration::from_secs(60), &mut request)
        .expect("a request");
    let mut put = Put::new(&mut reply);
    let head = Head {
        failure: None,
        status: None,
        settled: true,
        mark: 0,
        counts: ProcessorCounts::default(),
        lost: Losses::ZERO,
    };
    head.put(&mut put);
    block::put_output(&mut put, &Output::new(&Default::default()));
    put.count(1);
    block::put_gesture(&mut put, id, 1, true);
    let len = put.written().expect("it fits");
    server.reply(received.seq, &reply[..len]).expect("replied");
    assert!(!processor.in_gesture(id), "its answer is not taken yet");

    processor
        .flush()
        .expect("the late answer is out of the way");
    assert!(processor.in_gesture(id));
}

/// What late answers wrote comes with the next answer's output, at offset 0 and before its own; a SysEx message that no
/// longer fits in one block's room is dropped whole and counted.
#[test]
fn late_sysex_messages_come_with_the_next_block_or_are_counted() {
    let shape = Shape {
        max_block: 64,
        inputs: vec![],
        outputs: vec![],
        events: 4,
        notes: 4,
        param_changes: 4,
        out_events: 4,
        out_sysex_bytes: 8,
        out_param_changes: 4,
        sample: size_of::<f32>(),
    };
    let slots = Slots::new(shape.request_len(), shape.reply_len(), 2).expect("slots");
    let (exchange, mut server) = tutti_ipc_exchange::channel(slots).expect("an exchange");
    let (mut request, mut reply) = (vec![0; shape.request_len()], vec![0; shape.reply_len()]);
    let (_values, waiting) = values::channel(Vec::new(), TurnTable::new(0));
    let gestures = Arc::new(Gestures::new(waiting.ids()));
    let mut processor = Processor::<f32>::new(
        InstanceId(1),
        exchange,
        shape,
        waiting,
        Accepts::default(),
        gestures,
        Arc::default(),
        Arc::new(()),
        Arc::default(),
    );
    let mut out = Output::new(&Default::default());
    // Answers a flush with one SysEx message of five bytes, numbered `n`, at offset 3.
    let mut answer = |n: u8| {
        let received = server
            .recv_timeout(Duration::from_secs(60), &mut request)
            .expect("a request");
        let mut put = Put::new(&mut reply);
        Head {
            failure: None,
            status: None,
            settled: true,
            mark: 0,
            counts: ProcessorCounts::default(),
            lost: Losses::ZERO,
        }
        .put(&mut put);
        let mut written = Output::new(&Default::default());
        let data = [0xF0, n, n, n, 0xF7];
        written.push_event(Timed::new(
            Samples::new(3),
            OutEvent::SysEx {
                port: 0,
                data: &data,
            },
        ));
        block::put_output(&mut put, &written);
        put.count(0);
        let len = put.written().expect("it fits");
        server.reply(received.seq, &reply[..len]).expect("replied");
    };

    // Two misses, each answered late: the second's message does not fit beside the first's.
    for n in [1, 2] {
        processor.flush().expect("sent");
        let is_past_deadline = processor.recv_deadline(Instant::now(), &mut [], &mut out);
        assert_eq!(
            is_past_deadline.expect_err("a miss").kind(),
            ErrorKind::TimedOut
        );
        answer(n);
    }
    // A third, answered in time.
    processor.flush().expect("sent");
    answer(3);
    processor
        .recv_deadline(Instant::now() + Duration::from_secs(60), &mut [], &mut out)
        .expect("an answer");
    let got: Vec<(usize, Vec<u8>)> = out
        .events()
        .map(|e| match e.value {
            OutEvent::SysEx { data, .. } => (e.offset.get(), data.to_vec()),
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(
        got,
        [
            (0, vec![0xF0, 1, 1, 1, 0xF7]),
            (3, vec![0xF0, 3, 3, 3, 0xF7])
        ]
    );
    assert_eq!(out.losses(), Losses::lost(1));
}

/// With a spin longer than the wait, a wait still ends at its deadline, and an answer that is there is taken.
#[test]
fn a_spinning_wait_takes_an_answer_and_ends_at_its_deadline() {
    let shape = Shape {
        max_block: 64,
        inputs: Vec::new(),
        outputs: Vec::new(),
        events: 4,
        notes: 4,
        param_changes: 4,
        out_events: 4,
        out_sysex_bytes: 8,
        out_param_changes: 4,
        sample: size_of::<f32>(),
    };
    let slots = Slots::new(shape.request_len(), shape.reply_len(), 2).expect("slots");
    let (exchange, peer) = Requester::create(slots).expect("an exchange");
    let mut server = Responder::open_owned(peer.into(), slots).expect("the other end");
    let mut request = vec![0; shape.request_len()];
    let mut reply = vec![0; shape.reply_len()];
    let (_values, waiting) = values::channel(Vec::new(), TurnTable::new(0));
    let mut processor = Processor::<f32>::new(
        InstanceId(1),
        exchange,
        shape,
        waiting,
        Accepts::default(),
        Arc::new(Gestures::new(std::iter::empty())),
        Arc::default(),
        Arc::new(()),
        Arc::default(),
    );
    processor.set_spin(Duration::MAX);
    let mut out = Output::new(&Default::default());

    processor.flush().expect("sent");
    let soon = Instant::now() + Duration::from_millis(1);
    let is_past_deadline = processor.recv_deadline(soon, &mut [], &mut out);
    assert_eq!(
        is_past_deadline.expect_err("a miss").kind(),
        ErrorKind::TimedOut
    );

    let mut answer = |server: &mut Responder| {
        let received = server
            .recv_timeout(Duration::from_secs(60), &mut request)
            .expect("a request");
        let mut put = Put::new(&mut reply);
        let head = Head {
            failure: None,
            status: None,
            settled: true,
            mark: 0,
            counts: ProcessorCounts::default(),
            lost: Losses::ZERO,
        };
        head.put(&mut put);
        block::put_output(&mut put, &Output::new(&Default::default()));
        put.count(0);
        let len = put.written().expect("it fits");
        server.reply(received.seq, &reply[..len]).expect("replied");
    };
    answer(&mut server);
    processor
        .flush()
        .expect("the late answer is out of the way");
    std::thread::scope(|scope| {
        scope.spawn(|| answer(&mut server));
        let far = Instant::now() + Duration::from_secs(60);
        processor
            .recv_deadline(far, &mut [], &mut out)
            .expect("the answer");
    });
}

/// A processor without audio ports, and the server's end of its exchange.
fn processor() -> (Processor<f32>, Responder) {
    let shape = Shape {
        max_block: 64,
        inputs: Vec::new(),
        outputs: Vec::new(),
        events: 4,
        notes: 4,
        param_changes: 4,
        out_events: 4,
        out_sysex_bytes: 8,
        out_param_changes: 4,
        sample: size_of::<f32>(),
    };
    let slots = Slots::new(shape.request_len(), shape.reply_len(), 2).expect("slots");
    let (exchange, peer) = Requester::create(slots).expect("an exchange");
    let server = Responder::open_owned(peer.into(), slots).expect("the other end");
    let processor = Processor::new(
        InstanceId(1),
        exchange,
        shape,
        values::channel(Vec::new(), TurnTable::new(0)).1,
        Accepts::default(),
        Arc::new(Gestures::new(std::iter::empty())),
        Arc::default(),
        Arc::new(()),
        Arc::default(),
    );
    (processor, server)
}

/// Receives with a limit that only a hang runs out.
fn recv(processor: &mut Processor<f32>) -> ErrorKind {
    let deadline = Instant::now() + Duration::from_secs(60);
    let out = &mut Output::new(&Default::default());
    let error = processor.recv_deadline(deadline, &mut [], out);
    error.expect_err("no answer that can be read").kind()
}

#[test]
fn a_block_the_server_ended_in_is_counted() {
    let (mut processor, server) = processor();
    processor
        .send(Process::new(Samples::new(64)))
        .expect("sent");
    drop(server);
    assert_eq!(recv(&mut processor), ErrorKind::Gone);
    assert_eq!(processor.counts().blocks_lost, Losses::lost(1));
}

#[test]
fn a_block_with_an_unreadable_answer_is_counted_and_a_flush_is_not() {
    let (mut processor, mut server) = processor();
    let mut request = vec![0; processor.shape.request_len()];
    for flush in [false, true] {
        if flush {
            processor.flush().expect("sent");
        } else {
            processor
                .send(Process::new(Samples::new(64)))
                .expect("sent");
        }
        read(&mut server, &mut request);
        assert_eq!(recv(&mut processor), ErrorKind::Malformed);
        assert_eq!(processor.counts().blocks_lost, Losses::lost(1));
    }
}

/// A note that a late block started is over once the plugin was reset, and its later events are not.
#[test]
fn a_note_of_a_late_block_from_before_a_reset_does_not_come_after_it() {
    let (mut processor, mut server) = processor();
    let mut request = vec![0; processor.shape.request_len()];
    let mut reply = vec![0; processor.shape.reply_len()];
    // Answers a flush with a note on and a note off of `key`.
    let mut answer = |key: u8| {
        let received = server
            .recv_timeout(Duration::from_secs(60), &mut request)
            .expect("a request");
        let mut put = Put::new(&mut reply);
        Head {
            failure: None,
            status: None,
            settled: true,
            mark: 0,
            counts: ProcessorCounts::default(),
            lost: Losses::ZERO,
        }
        .put(&mut put);
        let mut written = Output::new(&Default::default());
        let key = NoteNumber::new(key).expect("a key");
        let (port, channel, velocity, id) = (0, 0, Velocity::MIN, None);
        for event in [
            OutEvent::NoteOn {
                port,
                channel,
                key,
                velocity,
                id,
            },
            OutEvent::NoteOff {
                port,
                channel,
                key,
                velocity,
                id,
            },
        ] {
            written.push_event(Timed::new(Samples::ZERO, event));
        }
        block::put_output(&mut put, &written);
        put.count(0);
        let len = put.written().expect("it fits");
        server.reply(received.seq, &reply[..len]).expect("replied");
    };
    let mut out = Output::new(&Default::default());
    processor.flush().expect("sent");
    let is_past_deadline = processor.recv_deadline(Instant::now(), &mut [], &mut out);
    assert_eq!(
        is_past_deadline.expect_err("a miss").kind(),
        ErrorKind::TimedOut
    );
    answer(60);
    processor.reset();
    processor.flush().expect("sent");
    answer(61);
    processor
        .recv_deadline(Instant::now() + Duration::from_secs(60), &mut [], &mut out)
        .expect("an answer");
    let got: Vec<_> = out
        .events()
        .map(|event| match event.value {
            OutEvent::NoteOn { key, .. } => ("on", key.get()),
            OutEvent::NoteOff { key, .. } => ("off", key.get()),
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(got, [("off", 60), ("on", 61), ("off", 61)]);
}

/// A block that could not be sent because the server has ended carried its push nowhere.
#[test]
fn a_push_of_a_block_not_sent_is_not_pending() {
    let shape = Shape {
        max_block: 64,
        inputs: Vec::new(),
        outputs: Vec::new(),
        events: 4,
        notes: 4,
        param_changes: 4,
        out_events: 4,
        out_sysex_bytes: 8,
        out_param_changes: 4,
        sample: size_of::<f32>(),
    };
    let slots = Slots::new(shape.request_len(), shape.reply_len(), 2).expect("slots");
    let (exchange, peer) = Requester::create(slots).expect("an exchange");
    let server = Responder::open_owned(peer.into(), slots).expect("the other end");
    let disconnect = exchange.disconnect_handle();
    let id = ParamId::new(1);
    let (values, waiting) = values::channel(vec![(id, None)], TurnTable::new(1));
    let gestures = Arc::new(Gestures::new(waiting.ids()));
    let mut processor = Processor::<f32>::new(
        InstanceId(1),
        exchange,
        shape,
        waiting,
        Accepts {
            event_inputs: Vec::new(),
            params: vec![ParamAccepts::new(id, ParamFlags::AUTOMATABLE)],
            most_params_changed: 4,
        },
        gestures,
        Arc::default(),
        Arc::new(()),
        Arc::default(),
    );
    disconnect.disconnect();
    drop(server);
    let change = ParamChange {
        id,
        value: Normalized::MAX,
    };
    processor
        .push_param(Timed::new(Samples::ZERO, change))
        .expect("pushed");
    processor
        .send(Process::new(Samples::new(64)))
        .expect_err("the server has ended");
    assert_eq!(values.lock_table().pending(), []);
}
