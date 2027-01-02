//! The plugins' run loops, which the main loop serves: every plugin's, inactive or active.

use tutti_plugin_host::RunLoop;
use tutti_plugin_host::web_time::Instant;
use tutti_plugin_types::InstanceId;

use crate::os::{self, Descriptor, Woken};
use crate::plugins::{Editors, Instance, Plugins, State};

impl Instance {
    /// `None` once the app has dropped the plugin's controller.
    fn run_loop(&mut self) -> Option<RunLoop<'_>> {
        match &mut self.state {
            State::Inactive(plugin) => Some(plugin.run_loop()),
            State::Active(active) => active
                .controller
                .as_mut()
                .map(tutti_plugin_host::Controller::run_loop),
        }
    }
}

impl Plugins {
    /// What the plugins' run loops wait for: their descriptors, each with its plugin, and when the
    /// earliest timer is due. Read before each wait, since any call into a plugin may change them.
    /// The editor windows' descriptor is among them, under `None`.
    pub(crate) fn waits(&mut self) -> (Vec<(Option<InstanceId>, Descriptor)>, Option<Instant>) {
        let mut watch = Vec::new();
        let mut deadline: Option<Instant> = None;
        for (&id, instance) in &mut self.plugins {
            let Some(mut run_loop) = instance.run_loop() else {
                continue;
            };
            os::watch(&mut run_loop, Some(id), &mut watch);
            if let Some(due) = run_loop.deadline() {
                deadline = Some(deadline.map_or(due, |other| other.min(due)));
            }
        }
        // A plugin that never makes its editor wakes nothing.
        deadline = deadline.into_iter().chain(self.open_deadline()).min();
        #[cfg_attr(not(feature = "in-app"), allow(irrefutable_let_patterns))]
        if let Editors::Windows(windows) = &self.fronted.editors {
            windows.watch(None, &mut watch);
        }
        (watch, deadline)
    }

    /// Calls the plugins for what a wait found, each once: its ready descriptors and its due
    /// timers. Then takes what each plugin that was called raised, since what a plugin raises on
    /// this thread runs no wake.
    pub(crate) fn serve(&mut self, woken: Woken<Option<InstanceId>>) {
        let mut called = Vec::new();
        for (&id, instance) in &mut self.plugins {
            let Some(mut run_loop) = instance.run_loop() else {
                continue;
            };
            let mut served = os::tell(&mut run_loop, &Some(id), &woken.ready) || woken.called;
            let now = Instant::now();
            if run_loop.deadline().is_some_and(|due| due <= now) {
                run_loop.poll(now);
                served = true;
            }
            if served {
                called.push(id);
            }
        }
        for id in called {
            self.send_notices(id);
        }
    }
}
