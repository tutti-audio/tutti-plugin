//! The run loop of a plugin in a server, which the server serves: seen in the plugin's record of its callbacks, and in
//! the dirty state it raises when a case's wait is over. Between a case's trigger and that notice the case calls nothing,
//! so what the server does it does on its own. Each case runs on an inactive plugin and on an active one.

use std::sync::Arc;
use std::sync::mpsc::{self, Receiver};
use std::time::Duration;

use tutti_plugin_types::Notice;
use tutti_shared_plugin::transcript::{Kind, Saved};

use super::{Subject, activate, has_run_loop};
use crate::Format;
use crate::cases::{Case, CaseContext, close, try_load};
use crate::hosting::{Controller, Plugin};
use crate::process::end;
use crate::spec::{self, trigger};

/// Only a hang runs this out.
const LIMIT: Duration = Duration::from_secs(60);

pub(crate) fn cases(format: Format) -> Vec<(&'static str, Case)> {
    if !has_run_loop(format) {
        return Vec::new();
    }
    let mut list: Vec<(&'static str, Case)> = vec![
        ("a_timer_is_called_with_nothing_else_happening", timer),
        ("a_changed_run_loop_is_no_notice", no_notice),
    ];
    if cfg!(unix) {
        list.extend([
            (
                "a_descriptor_that_becomes_ready_is_told_until_it_is_unregistered",
                descriptor as Case,
            ),
            ("a_descriptor_always_ready_starves_nothing", stuck),
            ("a_descriptor_that_names_nothing_does_no_harm", closed),
        ]);
    }
    list
}

/// The plugin's main-thread half in a server, with what its host's wake says.
struct Served<'a> {
    subject: &'a mut dyn Arrives,
    woken: &'a Receiver<()>,
}

trait Arrives: Subject {
    fn arrived(&mut self) -> Vec<Notice>;

    /// After a call the server answers, as a case in process takes after a call.
    fn taken(&mut self) -> Vec<Notice>;
}

impl Arrives for Plugin {
    fn arrived(&mut self) -> Vec<Notice> {
        self.arrived_notices()
    }

    fn taken(&mut self) -> Vec<Notice> {
        self.take_notices()
    }
}

impl Arrives for Controller {
    fn arrived(&mut self) -> Vec<Notice> {
        self.arrived_notices()
    }

    fn taken(&mut self) -> Vec<Notice> {
        self.take_notices()
    }
}

impl Served<'_> {
    /// Waits until the plugin's state is dirty, with no call to the server.
    fn dirty(&mut self) {
        while !self.subject.arrived().contains(&Notice::StateDirty) {
            self.woken
                .recv_timeout(LIMIT)
                .expect("the server does not serve the plugin's run loop");
        }
    }

    /// The callbacks the plugin has recorded: the kind and the id of each.
    fn calls(&mut self) -> Vec<(Kind, u32)> {
        let saved: Saved = self.subject.saved().pop().expect("a transcript");
        saved
            .records
            .iter()
            .filter(|r| matches!(r.kind, Kind::TimerCalled | Kind::FdCalled))
            .map(|r| (r.kind, r.id))
            .collect()
    }

    fn timers(&mut self) -> usize {
        let calls = self.calls();
        calls.iter().filter(|c| c.0 == Kind::TimerCalled).count()
    }

    fn descriptors(&mut self) -> usize {
        let calls = self.calls();
        calls.iter().filter(|c| c.0 == Kind::FdCalled).count()
    }
}

/// Runs `body` on a fresh test plugin in a server, inactive and then active.
fn in_both_states(context: &CaseContext<'_>, body: fn(&mut Served<'_>)) {
    let load = || {
        let (wake, woken) = mpsc::channel();
        let wake = Arc::new(move || {
            let _ = wake.send(());
        });
        let id = spec::plugin_id(context.format);
        let plugin = try_load(
            context,
            context.plugin_files.file(context.format),
            &id,
            Some(wake),
        )
        .unwrap_or_else(|e| panic!("the test plugin does not load: {e}"));
        (plugin, woken)
    };

    let (mut plugin, woken) = load();
    body(&mut Served {
        subject: &mut plugin,
        woken: &woken,
    });
    close(plugin);

    let (plugin, woken) = load();
    let (mut controller, processor) = activate(context, plugin);
    body(&mut Served {
        subject: &mut controller,
        woken: &woken,
    });
    end(controller, processor);
}

/// Three calls, a period apart, with the client silent; the third unregisters the timer.
fn timer(context: &CaseContext<'_>) {
    in_both_states(context, |served| {
        served.subject.tell(trigger::TIMER_DIRTY);
        served.dirty();
        assert_eq!(served.timers(), 3);
    });
}

/// The server serves the loop, so its client is not told that it changed, in either format.
fn no_notice(context: &CaseContext<'_>) {
    in_both_states(context, |served| {
        for told in [trigger::TIMER, trigger::TIMERS_OFF, trigger::FDS] {
            served.subject.tell(told);
            let notices = served.subject.taken();
            assert!(
                !notices.contains(&Notice::RunLoopChanged),
                "trigger {told}: {notices:?}"
            );
        }
    });
}

/// The descriptor becomes readable while the server waits, from a timer of the plugin's. Its callback unregisters it and
/// leaves it readable; three calls of another timer later it has been called that once.
fn descriptor(context: &CaseContext<'_>) {
    in_both_states(context, |served| {
        served.subject.tell(trigger::FD_LATER);
        served.dirty();
        assert_eq!((served.timers(), served.descriptors()), (1, 1));
        served.subject.tell(trigger::TIMER_DIRTY);
        served.dirty();
        assert_eq!((served.timers(), served.descriptors()), (4, 1));
    });
}

/// The server's requests are answered and the plugin's timer is called while its descriptor never stops being ready.
fn stuck(context: &CaseContext<'_>) {
    in_both_states(context, |served| {
        served.subject.tell(trigger::FD_STUCK);
        for _ in 0..20 {
            assert_eq!(served.descriptors(), 1);
        }
        served.subject.tell(trigger::TIMER_DIRTY);
        served.dirty();
        assert_eq!((served.timers(), served.descriptors()), (3, 1));
    });
}

/// The descriptors the plugin registers here are numbers that are open nowhere, as ones it closed without unregistering
/// are. It hears of none, and the loop goes on.
fn closed(context: &CaseContext<'_>) {
    in_both_states(context, |served| {
        served.subject.tell(trigger::FDS);
        served.subject.tell(trigger::TIMER_DIRTY);
        served.dirty();
        assert_eq!((served.timers(), served.descriptors()), (3, 0));
    });
}
