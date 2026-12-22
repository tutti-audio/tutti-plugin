use std::io;

use tutti_plugin_client::tutti_param::ParamId;
use tutti_plugin_client::tutti_units::Normalized;

use super::*;

#[test]
fn a_refused_priority_is_what_the_answer_says() {
    assert!(refusal(Ok::<(), io::Error>(())).is_none());
    let refused = refusal(Err(io::Error::other("no rtprio"))).expect("a refusal");
    assert_eq!(refused.kind(), ErrorKind::Refused);
    let cause = std::error::Error::source(&refused).expect("the OS's answer");
    assert_eq!(cause.to_string(), "no rtprio");
}

#[test]
fn values_taken_before_a_restore_that_has_run_are_given_to_nobody() {
    let id = ParamId::new(3);
    let value = Normalized::new(0.25).expect("in range");
    let header = Header {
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
        values(&mut get, &header, restores, |v| given.push((v.id, v.value))).expect("read");
        // The values are read either way, so that what follows them is.
        assert!(get.rest().is_empty());
        given
    };
    assert_eq!(given(1), [(id, value)]);
    assert_eq!(given(2), []);
}
