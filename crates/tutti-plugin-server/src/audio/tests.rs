use std::io;

use tutti_param::ParamId;
use tutti_units::Normalized;

use super::*;

#[test]
fn a_refused_priority_is_what_the_answer_says() {
    let refused = priority_refused(io::Error::other("no rtprio"));
    assert_eq!(refused.kind(), ErrorKind::Refused);
    let cause = std::error::Error::source(&refused).expect("the OS's answer");
    assert_eq!(cause.to_string(), "no rtprio");
}

#[test]
fn a_panic_past_the_guard_runs_it_and_an_ordinary_end_does_not() {
    let ran = |panics: bool| {
        let ran = std::cell::Cell::new(false);
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _guard = OnPanic(|| ran.set(true));
            assert!(!panics, "the thread's own");
        }));
        assert_eq!(outcome.is_err(), panics);
        ran.get()
    };
    assert!(ran(true));
    assert!(!ran(false));
}

#[test]
fn a_requests_values_are_read_with_their_turns() {
    let id = ParamId::new(3);
    let value = Normalized::new(0.25).expect("in range");
    let mut bytes = [0; 64];
    let mut put = Put::new(&mut bytes);
    put.count(1);
    block::put_value(&mut put, id, value, 12);
    let len = put.written().expect("room");
    let mut given = Vec::new();
    let mut get = Get::new(&bytes[..len]);
    apply_request_values(&mut get, |v, turn| given.push((v.id, v.value, turn))).expect("read");
    assert!(get.rest().is_empty());
    assert_eq!(given, [(id, value, 12)]);
}

/// With room for one a reply, a second changed parameter goes with the next reply, and one that changed again before
/// it was said is said once, as it is now.
#[test]
fn gestures_past_a_replys_room_go_with_the_next() {
    let mut waiting = Gestures::new(2);
    let (a, b) = (ParamId::new(1), ParamId::new(2));
    waiting.changed(a, 1, true);
    waiting.changed(b, 1, true);
    waiting.changed(b, 1, false);
    let mut said = || {
        let mut reply = [0; 64];
        let mut put = Put::new(&mut reply);
        waiting.put(&mut put, 1);
        let mut get = Get::new(&reply);
        (0..get.count().expect("a count"))
            .map(|_| block::get_gesture(&mut get).expect("a gesture"))
            .collect::<Vec<_>>()
    };
    assert_eq!(said(), [(a, 1, true)]);
    assert_eq!(said(), [(b, 1, false)]);
    assert_eq!(said(), []);
}
