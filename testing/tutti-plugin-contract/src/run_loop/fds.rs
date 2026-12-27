//! The descriptors a plugin registers, which only a unix host serves, and the VST 3 editor's run loop, which only Linux
//! has.

use tutti_plugin_host::FdEvents;
use tutti_plugin_types::Notice;
use tutti_shared_plugin::Window;
use tutti_shared_plugin::transcript::Kind;

use super::{Calls, Subject, activate, deadline, in_every_state, late, timer};
use crate::Format;
use crate::cases::{Case, CaseContext, load};
use crate::process::end;
use crate::spec::{run_loop as figures, trigger};

/// The cases of the descriptors.
pub(super) fn cases(format: Format) -> Vec<(&'static str, Case)> {
    let mut list: Vec<(&'static str, Case)> = vec![
        ("no_descriptor_before_one_is_registered", none),
        ("a_descriptor_is_listed_with_its_events", listed),
        ("a_ready_descriptor_reaches_the_plugin", ready),
        ("an_unregistered_descriptor_is_gone", unregistered),
    ];
    if format == Format::Vst3 {
        list.push((
            "what_an_editor_registered_ends_with_it",
            ends_with_the_editor,
        ));
    }
    list
}

/// One the plugin never registered is ready: no callback is made.
fn none(context: &CaseContext<'_>) {
    in_every_state(context, |_, subject| {
        let mut calls = Calls { seen: 0 };
        assert_eq!(subject.serve().fds(), []);
        assert_eq!(
            heard(subject, &mut calls, figures::FIRST_FD, FdEvents::READ),
            []
        );
    });
}

fn listing(format: Format) -> Vec<(i32, FdEvents)> {
    match format {
        Format::Clap => vec![
            (figures::FIRST_FD, FdEvents::READ),
            (figures::SECOND_FD, FdEvents::WRITE | FdEvents::ERROR),
        ],
        // `IRunLoop` names no events; the first has two handlers and is listed once.
        Format::Vst3 => vec![
            (figures::FIRST_FD, FdEvents::READ),
            (figures::SECOND_FD, FdEvents::READ),
        ],
        Format::Au => unreachable!("an Audio Unit has no run loop of its host's"),
    }
}

fn listed(context: &CaseContext<'_>) {
    in_every_state(context, |format, subject| {
        subject.tell(trigger::FDS);
        assert_eq!(subject.serve().fds(), listing(format));
    });
}

/// The calls `fd_ready(fd, events)` makes.
fn heard(
    subject: &mut dyn Subject,
    calls: &mut Calls,
    fd: i32,
    events: FdEvents,
) -> Vec<(u32, f64)> {
    subject.serve().fd_ready(fd, events);
    calls
        .since(subject)
        .into_iter()
        .map(|(kind, id, value)| {
            assert_eq!(kind, Kind::FdCalled);
            (id, value)
        })
        .collect()
}

fn ready(context: &CaseContext<'_>) {
    in_every_state(context, |format, subject| {
        let mut calls = Calls { seen: 0 };
        subject.tell(trigger::FDS);
        let (first, second) = (figures::FIRST_FD, figures::SECOND_FD);
        let all = FdEvents::READ | FdEvents::WRITE | FdEvents::ERROR;
        // The descriptor and the events as given, and what the test plugin records of each: CLAP's `CLAP_POSIX_FD_READ`
        // (1), `WRITE` (2) and `ERROR` (4); the VST 3 handler's slot.
        let expected: &[(i32, FdEvents, &[f64])] = match format {
            Format::Clap => &[
                (first, FdEvents::READ, &[1.0]),
                (second, FdEvents::WRITE, &[2.0]),
                (second, FdEvents::ERROR, &[4.0]),
                (second, all, &[7.0]),
            ],
            Format::Au => unreachable!("an Audio Unit has no run loop of its host's"),
            Format::Vst3 => &[
                (first, FdEvents::READ, &[0.0, 1.0]),
                (second, FdEvents::ERROR, &[1.0]),
                (second, all, &[1.0]),
                (second, FdEvents::WRITE, &[]),
            ],
        };
        for &(fd, events, values) in expected {
            let fd_called = fd.cast_unsigned();
            let expected: Vec<_> = values.iter().map(|&value| (fd_called, value)).collect();
            assert_eq!(
                heard(subject, &mut calls, fd, events),
                expected,
                "{fd} {events:?}"
            );
        }
        for (fd, events) in [(first, FdEvents::empty()), (figures::FRAME_FD, all)] {
            assert_eq!(
                heard(subject, &mut calls, fd, events),
                [],
                "{fd} {events:?}"
            );
        }
    });
}

fn unregistered(context: &CaseContext<'_>) {
    in_every_state(context, |_, subject| {
        let mut calls = Calls { seen: 0 };
        subject.tell(trigger::FDS);
        subject.tell(trigger::FDS_OFF);
        assert_eq!(subject.serve().fds(), []);
        for fd in [figures::FIRST_FD, figures::SECOND_FD] {
            assert_eq!(heard(subject, &mut calls, fd, FdEvents::READ), []);
        }
    });
}

/// The view registers through its frame; the context's timer is the plugin's and stays.
fn ends_with_the_editor(context: &CaseContext<'_>) {
    let (mut controller, processor) = activate(context, load(context));
    let mut calls = Calls { seen: 0 };
    let mut editor = controller.editor().expect("the test plugin has an editor");
    editor
        .open_in(Window::new(0x7000, || {}), 1.0, |_| true)
        .try_recv()
        .unwrap_or_else(|e| panic!("open: {e}"));
    controller.tell(trigger::FRAME_RUN_LOOP);
    let now = late(deadline(&mut controller));
    controller.run_loop().poll(now);
    assert_eq!(calls.since(&mut controller), [timer(2)]);
    assert_eq!(
        controller.run_loop().fds(),
        [(figures::FRAME_FD, FdEvents::READ)]
    );
    assert_eq!(
        heard(
            &mut controller,
            &mut calls,
            figures::FRAME_FD,
            FdEvents::READ
        ),
        [(figures::FRAME_FD.cast_unsigned(), 2.0)]
    );
    controller.tell(trigger::TIMER);
    let _ = controller.take_notices();

    controller.editor().expect("an editor").close();
    assert_eq!(controller.take_notices(), [Notice::RunLoopChanged]);
    assert_eq!(controller.run_loop().fds(), []);
    assert_eq!(
        heard(
            &mut controller,
            &mut calls,
            figures::FRAME_FD,
            FdEvents::READ
        ),
        []
    );
    controller.run_loop().poll(late(now));
    assert_eq!(calls.since(&mut controller), [timer(0)]);
    end(controller, processor);
}
