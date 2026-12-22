use std::time::Duration;

use tutti_ipc_exchange::{Layout as Slots, Responder};
use tutti_param::ParamId;
use tutti_units::Normalized;

use super::*;
use crate::gestures::Gestures;
use crate::values;

/// The count of restores a request's header has, and how many values follow it.
fn read(server: &mut Responder, request: &mut [u8]) -> (u32, usize) {
    // A limit that only a hang runs out.
    let received = server
        .recv_timeout(Duration::from_secs(60), request)
        .expect("a request");
    let mut get = Get::new(&request[..received.len]);
    let header = Header::get(&mut get).expect("a header");
    let values = get.count().expect("a count");
    server.reply(received.seq, &[]).expect("replied");
    (header.restores, values)
}

#[test]
fn a_request_out_before_a_restore_has_the_older_count_and_the_next_one_the_new() {
    let shape = Shape {
        max_block: 64,
        inputs: Vec::new(),
        outputs: Vec::new(),
        events: 4,
        points: 4,
        out_events: 4,
        out_points: 4,
        sample: size_of::<f32>(),
    };
    let slots = Slots::new(shape.request_len(), shape.reply_len(), 2).expect("slots");
    let exchange = Requester::create(slots).expect("an exchange");
    let handles = exchange.try_clone_to_owned().expect("handles");
    let mut server = Responder::open_owned(handles, slots).expect("the other end");
    let mut request = vec![0; shape.request_len()];
    let id = ParamId::new(1);
    let (values, waiting) = values::channel(vec![(id, None)]);
    let mut processor = Processor::<f32>::new(
        InstanceId(1),
        exchange,
        shape,
        waiting,
        Arc::new(Gestures::new(std::iter::empty())),
        Arc::default(),
        Arc::new(()),
    );
    let value = Normalized::new(0.5).expect("in range");
    let block = Process::new(Samples::new(64));

    values.set().store(id, value).expect("stored");
    processor.send(&block).expect("sent");
    // The restore is asked for while that block is out.
    values.begin_restore();
    values.set().new_epoch();
    assert_eq!(read(&mut server, &mut request), (0, 1));

    // Its answer is never read, so the next send takes the late one. What is set now waits for the restore.
    values.set().store(id, value).expect("stored");
    values.end_restore();
    let deadline = Instant::now();
    let _ = processor.recv_deadline(deadline, &mut [], &mut Output::new(&Default::default()));
    processor.send(&block).expect("sent");
    assert_eq!(read(&mut server, &mut request), (1, 1));
}

/// A gesture that a missed flush began is known once the next send has taken the late answer.
#[test]
fn a_gesture_of_a_late_answer_is_known() {
    let shape = Shape {
        max_block: 64,
        inputs: Vec::new(),
        outputs: Vec::new(),
        events: 4,
        points: 4,
        out_events: 4,
        out_points: 4,
        sample: size_of::<f32>(),
    };
    let slots = Slots::new(shape.request_len(), shape.reply_len(), 2).expect("slots");
    let exchange = Requester::create(slots).expect("an exchange");
    let handles = exchange.try_clone_to_owned().expect("handles");
    let mut server = Responder::open_owned(handles, slots).expect("the other end");
    let mut request = vec![0; shape.request_len()];
    let mut reply = vec![0; shape.reply_len()];
    let id = ParamId::new(1);
    let (_values, waiting) = values::channel(vec![(id, None)]);
    let gestures = Arc::new(Gestures::new(waiting.ids()));
    let mut processor = Processor::<f32>::new(
        InstanceId(1),
        exchange,
        shape,
        waiting,
        gestures,
        Arc::default(),
        Arc::new(()),
    );
    let mut out = Output::new(&Default::default());

    processor.flush().expect("sent");
    let missed = processor.recv_deadline(Instant::now(), &mut [], &mut out);
    assert_eq!(missed.expect_err("a miss").kind(), ErrorKind::TimedOut);
    let received = server
        .recv_timeout(Duration::from_secs(60), &mut request)
        .expect("a request");
    let mut put = Put::new(&mut reply);
    let head = Head {
        failure: None,
        settled: true,
        counts: ProcessorCounts::default(),
        lost: Losses::ZERO,
    };
    head.put(&mut put);
    block::put_output(&mut put, &Output::new(&Default::default()));
    put.count(1);
    block::put_gesture(&mut put, id, true);
    let len = put.written().expect("it fits");
    server.reply(received.seq, &reply[..len]).expect("replied");
    assert!(!processor.in_gesture(id), "its answer is not taken yet");

    processor
        .flush()
        .expect("the late answer is out of the way");
    assert!(processor.in_gesture(id));
}
