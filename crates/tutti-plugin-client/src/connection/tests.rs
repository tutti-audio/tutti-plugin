use tutti_param::ParamId;
use tutti_plugin_types::{Notice, RestartReasons};

use super::add_notice;

#[test]
fn a_refused_value_of_each_parameter_is_reported_once() {
    let refused = |id| Notice::SetRefused {
        id: ParamId::new(id),
    };
    let mut waiting = Vec::new();
    for id in [1, 2, 1] {
        add_notice(&mut waiting, refused(id));
    }
    assert_eq!(waiting, [refused(1), refused(2)]);
}

#[test]
fn two_restarts_become_one_with_the_reasons_of_both() {
    let mut waiting = Vec::new();
    for reason in [RestartReasons::PORTS, RestartReasons::LATENCY] {
        add_notice(&mut waiting, Notice::Restart(reason));
    }
    let both = RestartReasons::PORTS | RestartReasons::LATENCY;
    assert_eq!(waiting, [Notice::Restart(both)]);
}
