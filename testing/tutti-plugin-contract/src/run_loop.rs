//! The cases of the run loop: `Plugin::run_loop` and `Controller::run_loop`, over the timers and descriptors the
//! witness registers and the callbacks it records. Every case that drives the loop runs on an inactive plugin, on an
//! active one, and on an active one whose processor another thread has. Time is the instants the cases make from the
//! loop's own deadline, and the descriptors are numbers that name nothing, so nothing waits.

use std::sync::mpsc;
use std::time::Duration;

#[cfg(unix)]
use tutti_plugin_host::FdEvents;
use tutti_plugin_host::web_time::Instant;
use tutti_plugin_host::{Controller, Plugin, Processor, RunLoop};
use tutti_plugin_types::Notice;
use tutti_shared_plugin::transcript::{Kind, Saved};

use crate::Format;
use crate::cases::{
    Case, Ctx, close, controller_transcripts, cue_controller, cue_plugin, deactivate, load,
    transcripts,
};
use crate::process::{Audio, block, end, layout, main_signal, setup};
use crate::spec::{cue, run_loop as figures};

const FRAMES: usize = 64;

/// The cases of the run loop.
pub(crate) fn cases(format: Format) -> Vec<(&'static str, Case)> {
    if !has_run_loop(format) {
        return vec![("no_run_loop_where_the_sdk_has_none", none_here)];
    }
    let mut list: Vec<(&'static str, Case)> = vec![
        ("no_deadline_without_timers", no_timers),
        (
            "a_timer_is_called_at_its_deadline_and_not_before",
            at_deadline,
        ),
        ("a_timer_is_called_once_after_several_periods", once),
        ("an_unregistered_timer_is_gone", unregistered),
        ("a_timer_another_unregisters_is_not_called", killed),
        ("a_changed_run_loop_is_a_notice", told),
        (
            "what_is_registered_is_kept_through_activation",
            across_activation,
        ),
    ];
    #[cfg(unix)]
    list.extend::<[(&'static str, Case); 3]>([
        ("a_descriptor_is_listed_with_its_events", listed),
        ("a_ready_descriptor_reaches_the_plugin", ready),
        ("an_unregistered_descriptor_is_gone", fds_unregistered),
    ]);
    list.extend(format_cases(format));
    list
}

fn format_cases(format: Format) -> Vec<(&'static str, Case)> {
    match format {
        #[cfg(feature = "clap")]
        Format::Clap => vec![],
        #[cfg(feature = "vst3")]
        Format::Vst3 => vec![(
            "what_an_editor_registered_ends_with_it",
            ends_with_the_editor,
        )],
    }
}

/// CLAP's extensions are the host's on every platform; the SDK has `IRunLoop` on Linux alone.
fn has_run_loop(format: Format) -> bool {
    match format {
        #[cfg(feature = "clap")]
        Format::Clap => true,
        #[cfg(feature = "vst3")]
        Format::Vst3 => cfg!(target_os = "linux"),
    }
}

/// The plugin's main-thread half, inactive or active.
trait Subject {
    fn serve(&mut self) -> RunLoop<'_>;

    /// Has the witness register what `cue` names.
    fn tell(&mut self, cue: u8);

    fn saved(&mut self) -> Vec<Saved>;
}

impl Subject for Plugin {
    fn serve(&mut self) -> RunLoop<'_> {
        self.run_loop()
    }

    fn tell(&mut self, cue: u8) {
        cue_plugin(self, 0, cue);
    }

    fn saved(&mut self) -> Vec<Saved> {
        transcripts(self)
    }
}

impl Subject for Controller {
    fn serve(&mut self) -> RunLoop<'_> {
        self.run_loop()
    }

    fn tell(&mut self, cue: u8) {
        cue_controller(self, 0, cue, None);
    }

    fn saved(&mut self) -> Vec<Saved> {
        controller_transcripts(self)
    }
}

/// The callbacks the witness recorded, in order: the object that registers is the last the format keeps.
struct Calls {
    seen: usize,
}

impl Calls {
    fn since(&mut self, subject: &mut dyn Subject) -> Vec<(Kind, u32, f64)> {
        let saved = subject.saved().pop().expect("a transcript");
        let mut calls: Vec<_> = saved
            .records
            .iter()
            .filter(|r| matches!(r.kind, Kind::TimerCalled | Kind::FdCalled))
            .map(|r| (r.kind, r.id, r.value))
            .collect();
        let new = calls.split_off(self.seen);
        self.seen += new.len();
        new
    }
}

fn timer(slot: u32) -> (Kind, u32, f64) {
    (Kind::TimerCalled, slot, 0.0)
}

fn activate(ctx: &Ctx<'_>, plugin: Plugin) -> (Controller, Processor<f32>) {
    plugin
        .activate::<f32>(setup(layout(ctx, false)))
        .unwrap_or_else(|e| panic!("the witness does not activate: {e:?}"))
}

fn run(processor: &mut Processor<f32>) {
    let inputs = [main_signal(2, FRAMES)];
    let mut outputs = [Audio::unwritten(2, FRAMES)];
    block(processor, FRAMES, None, &inputs, &mut outputs).expect("a block");
}

/// Runs `body` on a fresh witness in each state its main-thread half has.
fn in_every_state(ctx: &Ctx<'_>, body: fn(Format, &mut dyn Subject)) {
    let mut plugin = load(ctx);
    body(ctx.format, &mut plugin);
    close(plugin);

    let (mut controller, processor) = activate(ctx, load(ctx));
    body(ctx.format, &mut controller);
    end(controller, processor);

    // The processor is another thread's while the loop is served, with a block before and after.
    let (mut controller, mut processor) = activate(ctx, load(ctx));
    let (started, has_started) = mpsc::channel();
    let (finish, finished) = mpsc::channel::<()>();
    let processor = std::thread::scope(|scope| {
        let audio = scope.spawn(move || {
            run(&mut processor);
            started.send(()).expect("the case waits");
            // Ends too when a failing case drops its end.
            let _ = finished.recv();
            run(&mut processor);
            processor
        });
        has_started.recv().expect("a block ran");
        body(ctx.format, &mut controller);
        finish.send(()).expect("the audio thread waits");
        audio.join().expect("the audio thread")
    });
    end(controller, processor);
}

fn deadline(subject: &mut dyn Subject) -> Instant {
    subject.serve().deadline().expect("a deadline")
}

fn period(slot: usize) -> Duration {
    Duration::from_millis(figures::PERIODS_MS[slot])
}

/// Later than any timer a case registers is due.
fn late(from: Instant) -> Instant {
    from + Duration::from_secs(3600)
}

fn no_timers(ctx: &Ctx<'_>) {
    in_every_state(ctx, |_, subject| {
        let mut calls = Calls { seen: 0 };
        let mut run_loop = subject.serve();
        assert_eq!(run_loop.deadline(), None);
        #[cfg(unix)]
        {
            assert_eq!(run_loop.fds(), []);
            run_loop.fd_ready(figures::FIRST_FD, FdEvents::READ);
        }
        run_loop.poll(late(Instant::now()));
        assert_eq!(calls.since(subject), []);
    });
}

fn at_deadline(ctx: &Ctx<'_>) {
    in_every_state(ctx, |_, subject| {
        let mut calls = Calls { seen: 0 };
        subject.tell(cue::TIMER);
        let first = deadline(subject);
        subject.tell(cue::SECOND_TIMER);
        assert_eq!(deadline(subject), first, "the earlier of the two");

        subject.serve().poll(first - Duration::from_millis(1));
        assert_eq!(calls.since(subject), []);
        assert_eq!(deadline(subject), first);

        subject.serve().poll(first);
        assert_eq!(calls.since(subject), [timer(0)]);
        // Due again a period after the instant it was called at, still before the second timer's first time.
        assert_eq!(deadline(subject), first + period(0));
    });
}

fn once(ctx: &Ctx<'_>) {
    in_every_state(ctx, |_, subject| {
        let mut calls = Calls { seen: 0 };
        subject.tell(cue::TIMER);
        let now = deadline(subject) + 10 * period(0);
        subject.serve().poll(now);
        assert_eq!(calls.since(subject), [timer(0)]);
        assert_eq!(deadline(subject), now + period(0));
        subject.serve().poll(now);
        assert_eq!(calls.since(subject), []);
    });
}

fn unregistered(ctx: &Ctx<'_>) {
    in_every_state(ctx, |_, subject| {
        let mut calls = Calls { seen: 0 };
        subject.tell(cue::TIMER);
        subject.tell(cue::SECOND_TIMER);
        let first = deadline(subject);
        subject.tell(cue::TIMERS_OFF);
        let mut run_loop = subject.serve();
        assert_eq!(run_loop.deadline(), None);
        run_loop.poll(late(first));
        assert_eq!(calls.since(subject), []);
    });
}

/// Both timers are due; the first one's callback unregisters the second.
fn killed(ctx: &Ctx<'_>) {
    in_every_state(ctx, |_, subject| {
        let mut calls = Calls { seen: 0 };
        subject.tell(cue::TIMER_KILLER);
        let now = late(deadline(subject));
        subject.serve().poll(now);
        assert_eq!(calls.since(subject), [timer(0)]);
        assert_eq!(deadline(subject), now + period(0));
    });
}

#[cfg(unix)]
fn listing(format: Format) -> Vec<(i32, FdEvents)> {
    match format {
        #[cfg(feature = "clap")]
        Format::Clap => vec![
            (figures::FIRST_FD, FdEvents::READ),
            (figures::SECOND_FD, FdEvents::WRITE | FdEvents::ERROR),
        ],
        // `IRunLoop` names no events; the first has two handlers and is listed once.
        #[cfg(feature = "vst3")]
        Format::Vst3 => vec![
            (figures::FIRST_FD, FdEvents::READ),
            (figures::SECOND_FD, FdEvents::READ),
        ],
    }
}

#[cfg(unix)]
fn listed(ctx: &Ctx<'_>) {
    in_every_state(ctx, |format, subject| {
        subject.tell(cue::FDS);
        assert_eq!(subject.serve().fds(), listing(format));
    });
}

/// The calls `fd_ready(fd, events)` makes.
#[cfg(unix)]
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

#[cfg(unix)]
fn ready(ctx: &Ctx<'_>) {
    in_every_state(ctx, |format, subject| {
        let mut calls = Calls { seen: 0 };
        subject.tell(cue::FDS);
        let (first, second) = (figures::FIRST_FD, figures::SECOND_FD);
        let all = FdEvents::READ | FdEvents::WRITE | FdEvents::ERROR;
        // The descriptor and the events as given, and what the witness records of each: CLAP's `CLAP_POSIX_FD_READ`
        // (1), `WRITE` (2) and `ERROR` (4); the VST 3 handler's slot.
        let expected: &[(i32, FdEvents, &[f64])] = match format {
            #[cfg(feature = "clap")]
            Format::Clap => &[
                (first, FdEvents::READ, &[1.0]),
                (second, FdEvents::WRITE, &[2.0]),
                (second, FdEvents::ERROR, &[4.0]),
                (second, all, &[7.0]),
            ],
            #[cfg(feature = "vst3")]
            Format::Vst3 => &[
                (first, FdEvents::READ, &[0.0, 1.0]),
                (second, FdEvents::ERROR, &[1.0]),
                (second, all, &[1.0]),
                (second, FdEvents::WRITE, &[]),
            ],
        };
        for &(fd, events, values) in expected {
            let fd_called = fd.cast_unsigned();
            let wanted: Vec<_> = values.iter().map(|&value| (fd_called, value)).collect();
            assert_eq!(
                heard(subject, &mut calls, fd, events),
                wanted,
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

#[cfg(unix)]
fn fds_unregistered(ctx: &Ctx<'_>) {
    in_every_state(ctx, |_, subject| {
        let mut calls = Calls { seen: 0 };
        subject.tell(cue::FDS);
        subject.tell(cue::FDS_OFF);
        assert_eq!(subject.serve().fds(), []);
        for fd in [figures::FIRST_FD, figures::SECOND_FD] {
            assert_eq!(heard(subject, &mut calls, fd, FdEvents::READ), []);
        }
    });
}

/// Each registration and each end of one, and nothing for serving the loop.
fn told(ctx: &Ctx<'_>) {
    let (mut controller, processor) = activate(ctx, load(ctx));
    let mut cues = vec![cue::TIMER, cue::TIMERS_OFF];
    if cfg!(unix) {
        cues.extend([cue::FDS, cue::FDS_OFF]);
    }
    for told in cues {
        cue_controller(&mut controller, 0, told, None);
        assert_eq!(
            controller.take_notices(),
            [Notice::RunLoopChanged],
            "cue {told}"
        );
        if let Some(due) = controller.run_loop().deadline() {
            controller.run_loop().poll(due);
        }
        assert_eq!(controller.take_notices(), [], "after cue {told}");
    }
    end(controller, processor);
}

/// Registered while inactive: the first take after the activation says so, and the active plugin, and then the
/// inactive one again, have the same timer.
fn across_activation(ctx: &Ctx<'_>) {
    let mut plugin = load(ctx);
    cue_plugin(&mut plugin, 0, cue::TIMER);
    let due = plugin.run_loop().deadline().expect("a deadline");
    let (mut controller, processor) = activate(ctx, plugin);
    assert_eq!(controller.take_notices(), [Notice::RunLoopChanged]);
    assert_eq!(controller.run_loop().deadline(), Some(due));
    let mut plugin = deactivate(controller, processor);
    assert_eq!(plugin.run_loop().deadline(), Some(due));
    close(plugin);
}

/// The view registers through its frame; the context's timer is the plugin's and stays.
#[cfg(feature = "vst3")]
fn ends_with_the_editor(ctx: &Ctx<'_>) {
    use tutti_shared_plugin::Window;

    let (mut controller, processor) = activate(ctx, load(ctx));
    let mut calls = Calls { seen: 0 };
    let mut editor = controller.editor().expect("the witness has an editor");
    editor
        .open(Window::new(0x7000, || {}), 1.0)
        .unwrap_or_else(|e| panic!("open: {e}"));
    controller.tell(cue::FRAME_RUN_LOOP);
    let now = late(deadline(&mut controller));
    controller.run_loop().poll(now);
    assert_eq!(calls.since(&mut controller), [timer(2)]);
    #[cfg(unix)]
    {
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
    }
    controller.tell(cue::TIMER);
    let _ = controller.take_notices();

    controller.editor().expect("an editor").close();
    assert_eq!(controller.take_notices(), [Notice::RunLoopChanged]);
    #[cfg(unix)]
    {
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
    }
    controller.run_loop().poll(late(now));
    assert_eq!(calls.since(&mut controller), [timer(0)]);
    end(controller, processor);
}

/// A VST 3 plugin off Linux is offered no run loop: what it would register is nowhere.
fn none_here(ctx: &Ctx<'_>) {
    let (mut controller, processor) = activate(ctx, load(ctx));
    for told in [cue::TIMER, cue::FDS] {
        cue_controller(&mut controller, 0, told, None);
    }
    assert_eq!(controller.run_loop().deadline(), None);
    #[cfg(unix)]
    assert_eq!(controller.run_loop().fds(), []);
    assert_eq!(controller.take_notices(), []);
    end(controller, processor);
}
