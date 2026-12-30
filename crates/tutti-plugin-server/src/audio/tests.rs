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
fn values_taken_before_a_restore_that_has_run_are_given_to_nobody() {
    let id = ParamId::new(3);
    let value = Normalized::new(0.25).expect("in range");
    let header = Header {
        mark: 0,
        flush: false,
        reset: false,
        frames: 0,
        restores: 1,
        steady_time: None,
        transport: None,
    };
    let mut bytes = [0; 64];
    let mut put = Put::new(&mut bytes);
    put.count(1);
    block::put_value(&mut put, id, value);
    let len = put.written().expect("room");
    let given = |restores| {
        let mut given = Vec::new();
        let mut get = Get::new(&bytes[..len]);
        let is_current =
            apply_request_values(&mut get, &header, restores, |v| given.push((v.id, v.value)))
                .expect("read");
        // The values are read either way, so that what follows them is.
        assert!(get.rest().is_empty());
        (given, is_current)
    };
    assert_eq!(given(1), (vec![(id, value)], true));
    // Nor does the request's mark count: the plugin never has what it stands for.
    assert_eq!(given(2), (vec![], false));
}

/// With room for one a reply, a second changed parameter goes with the next reply, and one that changed again before
/// it was said is said once, as it is now.
#[test]
fn gestures_past_a_replys_room_go_with_the_next() {
    let mut waiting = Gestures::new(2);
    let (a, b) = (ParamId::new(1), ParamId::new(2));
    waiting.changed(a, true);
    waiting.changed(b, true);
    waiting.changed(b, false);
    let mut said = || {
        let mut reply = [0; 64];
        let mut put = Put::new(&mut reply);
        waiting.put(&mut put, 1);
        let mut get = Get::new(&reply);
        (0..get.count().expect("a count"))
            .map(|_| block::get_gesture(&mut get).expect("a gesture"))
            .collect::<Vec<_>>()
    };
    assert_eq!(said(), [(a, true)]);
    assert_eq!(said(), [(b, false)]);
    assert_eq!(said(), []);
}
