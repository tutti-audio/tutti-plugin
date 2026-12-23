use std::os::fd::AsRawFd as _;
use std::time::Duration;

use tutti_plugin_host::web_time::Instant;

use super::*;
use crate::os::MainLoop;
use crate::os::tests::Unserved;

fn read_of(fd: RawFd) -> Descriptor {
    Descriptor {
        fd,
        events: FdEvents::READ,
    }
}

#[test]
fn a_ready_descriptor_is_reported_and_an_idle_one_is_not() {
    let (mut main_loop, _waker) = MainLoop::new().expect("a main loop");
    let (idle, _idle_writer) = io::pipe().expect("a pipe");
    let (ready, mut writer) = io::pipe().expect("a pipe");
    writer.write_all(&[1]).expect("a byte");
    let watch = [
        (1, read_of(idle.as_raw_fd())),
        (2, read_of(ready.as_raw_fd())),
    ];
    let woken = main_loop.wait(None, &watch, &mut Unserved);
    let told: Vec<_> = woken
        .ready
        .iter()
        .map(|&(key, d)| (key, d.fd, d.events))
        .collect();
    assert_eq!(told, [(2, ready.as_raw_fd(), FdEvents::READ)]);
}

/// A plugin may close a descriptor it still has registered. The wait neither reports it nor returns at once for it,
/// time after time.
#[test]
fn a_closed_descriptor_does_not_end_the_wait() {
    let (mut main_loop, _waker) = MainLoop::new().expect("a main loop");
    // A number far above any this process has open, so no other test's descriptor takes it.
    let watch = [((), read_of(1_000_000))];
    let until = Instant::now() + Duration::from_millis(100);
    let mut returns = 0;
    while Instant::now() < until {
        let woken = main_loop.wait(Some(until), &watch, &mut Unserved);
        assert!(woken.ready.is_empty());
        returns += 1;
    }
    // A wait that lasts returns once; one that does not returns thousands of times.
    assert!(returns < 100, "{returns} returns");
}
