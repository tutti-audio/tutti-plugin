//! Values given to an active plugin, and how what it says is ordered with them.

use std::num::NonZeroU32;
use std::sync::{Arc, Barrier};
use std::thread;
use std::time::{Duration, Instant};

use tutti_plugin_client::Timed;
use tutti_plugin_client::WaitTimeoutError;
use tutti_plugin_client::tutti_buffers::{MaxBlock, Planes, PlanesMut};
use tutti_plugin_client::tutti_param::ParamId;
use tutti_plugin_client::tutti_plugin_types::{
    Capacity, EditKind, ParamChange, PresetLocation, Process, ProcessError, ProcessMode, TrackInfo,
};
use tutti_plugin_client::tutti_plugin_types::{Layout, Setup};
use tutti_plugin_client::tutti_units::{Losses, Normalized, SampleRate, Samples};
use tutti_plugin_client::{
    Controller, ErrorKind, Notice, Output, Processor, Report, Reports, Server, StatePurpose,
    Timeouts, ValueMark,
};
use tutti_plugin_db::Format;
use tutti_shared_plugin::transcript;

use crate::script::{VALUES, state, telling};
use crate::support::*;

const GAIN: ParamId = ParamId::new(0);
const MODE: ParamId = ParamId::new(1);
const TONE: ParamId = ParamId::new(5);
/// Script triggers of the test plugin.
const EDIT_LONE: u8 = 28;
const EDIT_TWICE: u8 = 29;
const EDIT_HIDDEN: u8 = 32;
/// Tells the host that the values changed.
const VALUES_CHANGED: u8 = 8;
const VALUES_AT_TRACK: u8 = 101;
const EDIT_AT_TRACK: u8 = 102;
/// The script word with which every block fails.
const REFUSE_PROCESS: u32 = 1 << 18;
const EDIT_THEN_VALUES: u8 = 115;

fn value(of: f64) -> Normalized {
    Normalized::new(of).expect("in range")
}

fn active(format: Format, plugin_files: &PluginFiles) -> (tutti_plugin_client::Server, Active) {
    activate_with_capacity(format, plugin_files, Capacity::default())
}

fn activate_with_capacity(
    format: Format,
    plugin_files: &PluginFiles,
    capacity: Capacity,
) -> (tutti_plugin_client::Server, Active) {
    activate_in_mode(format, plugin_files, capacity, ProcessMode::Realtime)
}

fn activate_in_mode(
    format: Format,
    plugin_files: &PluginFiles,
    capacity: Capacity,
    mode: ProcessMode,
) -> (tutti_plugin_client::Server, Active) {
    activate_on(server(), format, plugin_files, capacity, mode)
}

fn activate_on(
    server: tutti_plugin_client::Server,
    format: Format,
    plugin_files: &PluginFiles,
    capacity: Capacity,
    mode: ProcessMode,
) -> (tutti_plugin_client::Server, Active) {
    let (mut plugin, reports) = reported(&server, &plugin_files.shared(format), &host());
    let ports = get(plugin.ports());
    let setup = Setup::new(
        SampleRate::HZ_44100,
        MaxBlock::new(Samples::new(64)).expect("a block size"),
        Layout::default_for(&ports),
    )
    .with_capacity(capacity)
    .with_mode(mode);
    let (controller, processor) = get(plugin.activate::<f32>(setup));
    let active = Active {
        controller,
        processor,
        reports,
        seen: Vec::new(),
    };
    (server, active)
}

struct Active {
    controller: Controller,
    processor: Processor<f32>,
    reports: Reports,
    seen: Vec<Report>,
}

impl Active {
    /// Runs a block of silence, with `change` pushed at its start.
    fn push_and_run(&mut self, change: Option<(ParamId, Normalized)>) {
        if let Some((id, value)) = change {
            let change = ParamChange { id, value };
            self.processor
                .push_param(Timed::new(Samples::ZERO, change))
                .expect("pushed");
        }
        self.send_silence();
        self.receive();
    }

    /// Receives the reply to the block that is out.
    fn receive(&mut self) {
        let layout = self.controller.activation().layout().clone();
        let mut out = Output::new(&Capacity::default());
        let mut audio: Vec<_> = layout
            .outputs()
            .iter()
            .flatten()
            .map(|map| (vec![0.0_f32; 64 * map.channels().count()], map.channels()))
            .collect();
        let mut outputs: Vec<_> = audio
            .iter_mut()
            .map(|(samples, channels)| PlanesMut::new(samples, *channels).expect("planes"))
            .collect();
        self.processor
            .recv_deadline(Instant::now() + LIMIT, &mut outputs, &mut out)
            .expect("a reply");
    }

    /// Sends a block of silence, whose reply is still to be received.
    fn send_silence(&mut self) {
        let layout = self.controller.activation().layout().clone();
        let silence = [0.0_f32; 64 * 8];
        let inputs: Vec<_> = layout
            .inputs()
            .iter()
            .flatten()
            .map(|map| {
                let channels = map.channels();
                Planes::new(&silence[..64 * channels.count()], channels).expect("planes")
            })
            .collect();
        let block = Process::new(Samples::new(64)).audio_in(&inputs);
        self.processor.send(block).expect("sent");
    }

    /// Returns once the plugin's controller has every value set so far, so that a block or flush
    /// sent from here on brings them: any request is answered after them.
    fn wait_for_the_controller(&mut self) {
        get(self.controller.value_to_text(GAIN, Normalized::MIN));
    }

    fn flush(&mut self) {
        let mut out = Output::new(&Capacity::default());
        self.processor.flush().expect("sent");
        self.processor
            .recv_deadline(Instant::now() + LIMIT, &mut [], &mut out)
            .expect("a reply");
    }

    /// Sends a flush, or a block of silence, and returns whether the plugin ran it.
    fn runs(&mut self, is_flush: bool) -> bool {
        self.run(is_flush).is_ok()
    }

    /// Sends a flush, or a block of silence, and returns what became of it.
    fn run(&mut self, is_flush: bool) -> Result<(), ProcessError> {
        let mut out = Output::new(&Capacity::default());
        if is_flush {
            self.processor.flush().expect("sent");
            return self
                .processor
                .recv_deadline(Instant::now() + LIMIT, &mut [], &mut out)
                .map(drop);
        }
        let block = Process::new(Samples::new(64));
        let layout = self.controller.activation().layout().clone();
        let silence = [0.0_f32; 64 * 8];
        let inputs: Vec<_> = layout
            .inputs()
            .iter()
            .flatten()
            .map(|map| {
                let channels = map.channels();
                Planes::new(&silence[..64 * channels.count()], channels).expect("planes")
            })
            .collect();
        let mut audio: Vec<_> = layout
            .outputs()
            .iter()
            .flatten()
            .map(|map| (vec![0.0_f32; 64 * map.channels().count()], map.channels()))
            .collect();
        let mut outputs: Vec<_> = audio
            .iter_mut()
            .map(|(samples, channels)| PlanesMut::new(samples, *channels).expect("planes"))
            .collect();
        self.processor.send(block.audio_in(&inputs)).expect("sent");
        self.processor
            .recv_deadline(Instant::now() + LIMIT, &mut outputs, &mut out)
            .map(drop)
    }

    /// Reads reports until `is_last` finds one, which it returns.
    #[track_caller]
    fn until<T>(&mut self, mut is_last: impl FnMut(&Report) -> Option<T>) -> T {
        let until = Instant::now() + LIMIT;
        loop {
            while let Some(report) = self.reports.try_next() {
                let found = is_last(&report);
                self.seen.push(report);
                if let Some(found) = found {
                    return found;
                }
            }
            assert!(Instant::now() < until, "not among {:?}", self.seen);
            std::thread::yield_now();
        }
    }

    fn until_reached(&mut self, given: ValueMark) {
        self.until(|report| {
            matches!(report, Report::ValuesTaken(mark) if *mark >= given).then_some(())
        });
    }

    fn read(&mut self) -> Vec<(ParamId, Normalized)> {
        let asked = self.controller.read_values().expect("asked");
        self.until(|report| match report {
            Report::ValuesRead { at, values } if *at == asked => {
                Some(values.clone().expect("read"))
            }
            _ => None,
        })
    }

    fn read_of(&mut self, id: ParamId) -> f64 {
        let values = self.read();
        let found = values.iter().find(|(of, _)| *of == id);
        found.expect("the parameter").1.get()
    }

    /// The value the plugin's processor has, from the state it saves.
    fn processors(&mut self, id: ParamId) -> f64 {
        let state = get(self.controller.save(StatePurpose::Project));
        let saved = transcript::parse(&state.component).expect("a transcript");
        saved.values[id.get() as usize]
    }
}

/// The mark is reached once a flush has taken the values to the plugin, and not before.
#[test]
fn values_given_at_once_reach_the_plugin_and_the_mark_says_so() {
    for format in FORMATS {
        let plugin_files = PluginFiles::new();
        let (_server, mut active) = active(format, &plugin_files);
        let writable: Vec<ParamId> = active
            .controller
            .check_writable()
            .into_iter()
            .filter_map(|(id, can)| can.ok().map(|()| id))
            .collect();
        assert!(writable.len() > 1);
        let values: Vec<_> = writable.iter().map(|&id| (id, value(1.0))).collect();
        let given = active.controller.set_all(&values).expect("values");
        // Answered after what the server had to say of the values.
        get(active.controller.save(StatePurpose::Project));
        let is_reached =
            |report: &Report| matches!(report, Report::ValuesTaken(mark) if *mark >= given);
        while let Some(report) = active.reports.try_next() {
            assert!(!is_reached(&report), "{format}: reached with no block");
        }
        assert!(active.processor.value_mark() < Some(given), "{format}");
        // Read before the plugin has them, they are there all the same.
        assert_eq!(active.read_of(GAIN), 1.0, "{format}");
        assert!(!active.seen.iter().any(is_reached), "{format}");

        active.flush();
        assert!(active.processor.value_mark() >= Some(given), "{format}");
        active.until_reached(given);
        assert_eq!(active.read_of(GAIN), 1.0, "{format}");
        assert_eq!(active.processors(GAIN), 1.0, "{format}");
    }
}

/// A mark with no value: reached once a block sent after it has run, with the value pushed to the
/// block before it in the plugin, and not by that block.
#[test]
fn a_mark_is_reached_by_the_next_block_after_what_was_pushed_before() {
    for format in FORMATS {
        let plugin_files = PluginFiles::new();
        let (_server, mut active) = active(format, &plugin_files);
        let is_reached = |report: &Report, given: ValueMark| matches!(report, Report::ValuesTaken(mark) if *mark >= given);
        active.push_and_run(Some((GAIN, value(0.25))));
        let given = active.controller.value_mark().expect("a mark");
        get(active.controller.save(StatePurpose::Project));
        while let Some(report) = active.reports.try_next() {
            assert!(!is_reached(&report, given), "{format}: no block since");
        }
        active.push_and_run(None);
        active.until_reached(given);
        assert_eq!(active.processors(GAIN), 0.25, "{format}");
        assert_eq!(active.controller.pending(), [], "{format}");

        // A flush carries a mark as a block does.
        let given = active.controller.value_mark().expect("a mark");
        active.wait_for_the_controller();
        while let Some(report) = active.reports.try_next() {
            assert!(!is_reached(&report, given), "{format}: no flush since");
        }
        assert!(active.processor.value_mark() < Some(given), "{format}");
        active.flush();
        active.until_reached(given);
        assert!(active.processor.value_mark() >= Some(given), "{format}");
    }
}

/// A value that waits for room, behind the changes pushed to a block, is not one the plugin has.
#[test]
fn a_mark_is_not_reached_while_a_value_waits_for_room() {
    for format in FORMATS {
        let plugin_files = PluginFiles::new();
        let capacity = Capacity {
            param_changes: NonZeroU32::new(1).expect("one"),
            ..Capacity::default()
        };
        let (_server, mut active) = activate_with_capacity(format, &plugin_files, capacity);
        let mut writable = active
            .controller
            .check_writable()
            .into_iter()
            .filter_map(|(id, can)| can.is_ok().then_some(id))
            .filter(|&id| id != GAIN);
        let other = writable.next().expect("a second parameter");
        let given = active.controller.set(GAIN, value(0.25)).expect("set");
        let is_reached =
            |report: &Report| matches!(report, Report::ValuesTaken(mark) if *mark >= given);
        // The pushed change has the block's one place. The second block is answered after the
        // server has noted the first.
        active.push_and_run(Some((other, value(0.25))));
        active.push_and_run(Some((other, value(0.75))));
        // Answered after what the server had to say of the values.
        active.read_of(GAIN);
        assert!(!active.seen.iter().any(is_reached), "{format}");
        while let Some(report) = active.reports.try_next() {
            assert!(!is_reached(&report), "{format}: the value still waits");
        }

        active.push_and_run(None);
        active.until_reached(given);
        assert_eq!(active.processors(GAIN), 0.25, "{format}");
    }
}

/// A block that the plugin refuses gives it nothing: the values wait, and no mark is reached.
#[test]
fn a_mark_is_not_reached_by_a_block_that_failed() {
    for format in FORMATS {
        let plugin_files = PluginFiles::new();
        let (_server, mut active) = active(format, &plugin_files);
        // The test plugin refuses `process` from now.
        get(active
            .controller
            .restore(&state(1 << 18, VALUES), StatePurpose::Project));
        let given = active.controller.set(GAIN, value(0.125)).expect("set");
        let is_reached =
            |report: &Report| matches!(report, Report::ValuesTaken(mark) if *mark >= given);
        assert!(!active.runs(false), "{format}: the block fails");
        // Answered after what the server had to say of the values.
        active.read_of(GAIN);
        while let Some(report) = active.reports.try_next() {
            assert!(
                !is_reached(&report),
                "{format}: the plugin refused the block"
            );
        }
        assert!(!active.seen.iter().any(is_reached), "{format}");

        // A CLAP flush is not a `process` call, and brings the value; a VST 3 flush is one.
        assert_eq!(active.runs(true), format == Format::Clap, "{format}");
        if format == Format::Clap {
            active.until_reached(given);
            assert_eq!(active.processors(GAIN), 0.125);
        } else {
            active.read_of(GAIN);
            while let Some(report) = active.reports.try_next() {
                assert!(
                    !is_reached(&report),
                    "{format}: the plugin refused the flush"
                );
            }
        }
    }
}

/// With more values than a flush carries, a mark is reached only after several.
#[test]
fn a_mark_is_reached_once_everything_before_it_has_been_carried() {
    for format in FORMATS {
        let plugin_files = PluginFiles::new();
        let capacity = Capacity {
            param_changes: NonZeroU32::new(1).expect("one"),
            ..Capacity::default()
        };
        let (_server, mut active) = activate_with_capacity(format, &plugin_files, capacity);
        let values: Vec<_> = active
            .controller
            .check_writable()
            .into_iter()
            .filter_map(|(id, writable)| writable.is_ok().then(|| (id, value(0.25))))
            .take(3)
            .collect();
        assert_eq!(values.len(), 3, "{format}");
        active.controller.set_all(&values).expect("values");
        let given = active.controller.value_mark().expect("a mark");
        let is_reached =
            |report: &Report| matches!(report, Report::ValuesTaken(mark) if *mark >= given);
        active.wait_for_the_controller();
        for _ in 1..values.len() {
            active.flush();
            get(active.controller.save(StatePurpose::Project));
            while let Some(report) = active.reports.try_next() {
                assert!(!is_reached(&report), "{format}: values still wait");
            }
            assert!(active.processor.value_mark() < Some(given), "{format}");
        }
        active.flush();
        active.until_reached(given);
        assert!(active.processor.value_mark() >= Some(given), "{format}");
    }
}

#[test]
fn a_server_that_has_ended_takes_no_value() {
    for format in FORMATS {
        let plugin_files = PluginFiles::new();
        let (server, mut active) = active(format, &plugin_files);
        let setter = active.controller.setter();
        server.killer().kill();
        active.until(|report| matches!(report, Report::Ended(_)).then_some(()));
        let values = [(GAIN, value(0.5))];
        let answers = [
            active.controller.set(GAIN, value(0.5)),
            active.controller.set_all(&values),
            active.controller.set_all(&[]),
            setter.set_all(&values),
            active.controller.value_mark(),
            active.controller.read_values(),
        ];
        for answer in answers {
            let kind = answer.expect_err("the server has ended").kind();
            assert_eq!(kind, ErrorKind::Gone, "{format}");
        }
    }
}

#[test]
fn one_value_that_cannot_be_set_sets_none() {
    let plugin_files = PluginFiles::new();
    let (_server, mut active) = active(Format::Clap, &plugin_files);
    let unknown = ParamId::new(4000);
    let error = active
        .controller
        .set_all(&[(GAIN, value(0.5)), (unknown, value(0.5))])
        .expect_err("no such parameter");
    assert_eq!(error.kind(), ErrorKind::NotFound);
    assert_eq!(active.controller.pending(), []);
}

/// The plugin changes its values by itself, as with a preset loaded in its window: it says so, and
/// reading them gives the new ones.
#[test]
fn values_the_plugin_changed_itself_are_read_after_its_notice() {
    for format in FORMATS {
        let plugin_files = PluginFiles::new();
        let (_server, mut active) = active(format, &plugin_files);
        get(active
            .controller
            .restore(&telling(VALUES_AT_TRACK), StatePurpose::Project));
        let changed = |report: &Report| {
            matches!(
                report,
                Report::Notice(Notice::ParamsChanged { values: true, .. })
            )
            .then_some(())
        };
        while active.reports.try_next().is_some() {}
        get(active.controller.set_track(&TrackInfo::default()));
        active.until(changed);
        assert_eq!(active.read_of(GAIN), 0.25, "{format}");
    }
    let plugin_files = PluginFiles::new();
    let (_server, mut active) = active(Format::Clap, &plugin_files);
    get(active.controller.load_preset(PresetLocation::Plugin, None));
    active.until(|report| {
        matches!(report, Report::Notice(Notice::PresetLoaded { .. })).then_some(())
    });
    assert_eq!(active.read_of(GAIN), 0.625);
}

/// Read before the notice of the change is taken, the values are the plugin's: not one of the app's
/// that the change replaced, and that was never given to it.
#[test]
fn a_value_the_plugin_replaced_is_not_read_back() {
    for format in [Format::Clap] {
        let plugin_files = PluginFiles::new();
        let (_server, mut active) = active(format, &plugin_files);
        get(active
            .controller
            .restore(&telling(VALUES_AT_TRACK), StatePurpose::Project));
        while active.reports.try_next().is_some() {}
        active
            .controller
            .set_all(&[(GAIN, value(0.9))])
            .expect("a value");
        drop(active.controller.set_track(&TrackInfo::default()));
        assert_eq!(active.read_of(GAIN), 0.25, "{format}");
        assert_eq!(active.controller.pending(), [], "{format}");
    }
}

/// The server hears of writes from two threads in the order of their marks: the last one stands,
/// and its mark is reached.
#[test]
fn writes_from_two_threads_reach_the_plugin_in_their_order() {
    for format in FORMATS {
        let plugin_files = PluginFiles::new();
        let (_server, mut active) = active(format, &plugin_files);
        for round in 0..200 {
            let together = Arc::new(Barrier::new(2));
            let writers = [0.25, 0.75].map(|at| {
                let setter = active.controller.setter();
                let together = Arc::clone(&together);
                let value = value(at + f64::from(round) / 1024.0);
                thread::spawn(move || {
                    together.wait();
                    (setter.set_all(&[(GAIN, value)]).expect("set"), value)
                })
            });
            let written = writers.map(|writer| writer.join().expect("no panic"));
            let (given, last) = written.into_iter().max_by_key(|w| w.0).expect("two");
            active.wait_for_the_controller();
            active.flush();
            active.until_reached(given);
            assert_eq!(active.read_of(GAIN), last.get(), "{format}, round {round}");
        }
    }
}

#[test]
fn a_single_write_has_a_mark_too() {
    for format in FORMATS {
        let plugin_files = PluginFiles::new();
        let (_server, mut active) = active(format, &plugin_files);
        let first = active.controller.set(GAIN, value(0.25)).expect("set");
        let second = active.controller.set(GAIN, value(0.75)).expect("set");
        assert!(second > first, "{format}");
        active.wait_for_the_controller();
        active.flush();
        active.until_reached(second);
        assert_eq!(active.read_of(GAIN), 0.75, "{format}");
    }
}

/// An app that saves by itself may do so before a restore is answered: the saved state has the
/// values that came with the restored one.
#[test]
fn a_save_during_a_restore_has_its_pending_values() {
    for format in FORMATS {
        let plugin_files = PluginFiles::new();
        let (_server, mut active) = active(format, &plugin_files);
        let mut state = get(active.controller.save(StatePurpose::Project));
        state.pending = vec![(GAIN, value(0.875))];
        let restored = active.controller.restore(&state, StatePurpose::Project);
        let saved = active.controller.save(StatePurpose::Project);
        assert_eq!(get(active.controller.value(GAIN)), value(0.875), "{format}");
        assert_eq!(get(saved).pending, state.pending, "{format}");
        assert!(get(restored).is_empty(), "{format}");
    }
}

#[test]
fn a_value_written_from_another_thread_during_a_restore_stays() {
    for format in FORMATS {
        let plugin_files = PluginFiles::new();
        let (_server, mut active) = active(format, &plugin_files);
        let state = get(active.controller.save(StatePurpose::Project));
        let setter = active.controller.setter();
        let (stop, stopped) = std::sync::mpsc::channel::<()>();
        let (wrote, written) = std::sync::mpsc::channel();
        let writer = std::thread::spawn(move || {
            let mut last = None;
            let mut step = 0_u32;
            while stopped.try_recv().is_err() {
                step += 1;
                let next = value(f64::from(step % 64) / 64.0);
                last = Some((setter.set_all(&[(GAIN, next)]).expect("set"), next));
                let _ = wrote.send(());
                std::thread::yield_now();
            }
            last.expect("a value")
        });
        written.recv().expect("a write");
        let mut restored = active.controller.restore(&state, StatePurpose::Project);
        // The second write told from here on began after the restore was asked for, so it must stay.
        while written.try_recv().is_ok() {}
        written.recv().expect("a write");
        written.recv().expect("a write");
        // The writer ends before the answer is looked at, so that no later write hides what the
        // restore did to the ones made while it was unanswered.
        stop.send(()).expect("the writer");
        let (given, last) = writer.join().expect("no panic");
        while restored.try_wait().is_err() {
            active.flush();
        }
        active.wait_for_the_controller();
        active.flush();
        active.until_reached(given);
        assert_eq!(active.read_of(GAIN), last.get(), "{format}");
        assert_eq!(active.processors(GAIN), last.get(), "{format}");
    }
}

/// The app writes 0.875 while the plugin's user has turned the knob, which the server hears of
/// after the app's write was made: before it has the value. The app is not told the older edit, and
/// both sides end with the app's.
///
/// The server is held inside the call that makes the edit until the write is made. An edit it said
/// sooner would be in the app's stream before the write, ahead of the write's mark.
#[test]
fn an_edit_that_crossed_a_value_is_not_told() {
    let plugin_files = PluginFiles::new();
    let gate = Gate::install(Format::Vst3, &plugin_files, "load");
    let (_server, mut active) = active(Format::Vst3, &plugin_files);
    while active.reports.try_next().is_some() {}

    // The plugin's user turns the knob to 0.125 in a call the server is still making.
    gate.shut();
    let turned = active
        .controller
        .restore(&telling(EDIT_LONE), StatePurpose::Project);
    gate.wait_for_the_plugin();
    let given = active
        .controller
        .set_all(&[(GAIN, value(0.875))])
        .expect("set");
    gate.open();
    get(turned);
    active.wait_for_the_controller();
    active.flush();
    active.until_reached(given);

    assert_eq!(active.read_of(GAIN), 0.875);
    assert_eq!(active.processors(GAIN), 0.875);
    let told = active.seen.iter().any(|report| {
        matches!(
            report,
            Report::Notice(Notice::Edit {
                id: GAIN,
                kind: EditKind::Value(_),
            })
        )
    });
    assert!(!told, "{:?}", active.seen);
}

/// A value pushed while a restore is unanswered reaches the plugin after the state, whether its
/// block ran before the state was loaded or after.
#[test]
fn a_value_pushed_during_a_restore_reaches_the_plugin_after_the_state() {
    for format in FORMATS {
        let plugin_files = PluginFiles::new();
        let (_server, mut active) = active(format, &plugin_files);
        let state = get(active.controller.save(StatePurpose::Project));
        let restored = active.controller.restore(&state, StatePurpose::Project);
        active.push_and_run(Some((GAIN, value(0.875))));
        answer(restored).expect("restored");
        active.flush();
        active.flush();
        assert_eq!(active.processors(GAIN), 0.875, "{format}");
        assert_eq!(active.read_of(GAIN), 0.875, "{format}");
    }
}

/// Restores, values and edits asked for without waiting leave what they would one after the other, in the processor,
/// in what is read and in a save. `P x`: a restore with the pending value `x`; `p`: one with none; `F x`: one that fails; `E x`: one
/// during which the plugin itself edits (0.125); `T`: the user turns the knob to 0.125 before the server gets to
/// what is asked next; `S x`: the app sets `x`; `B`: a flush.
#[test]
fn the_plugin_has_what_the_same_steps_in_order_leave() {
    let cases = [
        "P.875",
        "E.875",
        "T P.875",
        "T p",
        "T F.875",
        "P.5 T P.75",
        "F.5 T P.75",
        "P.5 T F.75",
        "P.5 T F.625 T P.75",
        "P.5 T F.625 P.75",
        "P.5 T P.625 F.75",
        "F.5 T F.625 T P.75",
        "T P.5 T P.625 T F.75",
        "S.625 T P.875",
        "S.625 T p",
        "S.625 T F.875",
        "T S.625 P.875",
        "P.875 S.625",
        "T P.875 S.625",
        "T P.875 B B",
        "P.5 B T P.625 B F.75",
        "P.875 T P.5",
        "E.875 P.5",
        "E.875 F.5",
    ];
    for case in cases {
        let plugin_files = PluginFiles::new();
        let (_server, mut active) = active(Format::Vst3, &plugin_files);
        get(active
            .controller
            .restore(&telling(EDIT_AT_TRACK), StatePurpose::Project));
        let _ = active.controller.set(GAIN, value(0.5)).expect("set");
        active.flush();
        let mut expected = 0.5;
        let (mut restores, mut tracks) = (Vec::new(), Vec::new());
        for step in case.split(' ') {
            let (kind, number) = step.split_at(1);
            let number: Option<f64> =
                (!number.is_empty()).then(|| number.parse().expect("a number"));
            match kind {
                "P" | "p" | "F" | "E" => {
                    let mut state = if kind == "E" {
                        telling(EDIT_LONE)
                    } else {
                        telling(EDIT_AT_TRACK)
                    };
                    if kind == "F" {
                        state.component = b"not a state".to_vec();
                    }
                    state.pending = number.iter().map(|&n| (GAIN, value(n))).collect();
                    restores.push(active.controller.restore(&state, StatePurpose::Project));
                    if kind != "F" {
                        expected = number.unwrap_or(if kind == "E" { 0.125 } else { 0.25 });
                    }
                }
                "T" => {
                    tracks.push(active.controller.set_track(&TrackInfo::default()));
                    expected = 0.125;
                }
                "S" => {
                    let _ = active
                        .controller
                        .set(GAIN, value(number.expect("x")))
                        .expect("set");
                    expected = number.expect("x");
                }
                "B" => active.flush(),
                _ => panic!("{step}"),
            }
        }
        let at_save = active.controller.save(StatePurpose::Project);
        for restored in restores {
            let _ = answer(restored);
        }
        for track in tracks {
            let _ = answer(track);
        }
        let saved = get(at_save);
        active.flush();
        active.flush();
        active.flush();
        let in_save = saved
            .pending
            .iter()
            .find(|(id, _)| *id == GAIN)
            .map(|p| p.1.get());
        let in_save = in_save.unwrap_or_else(|| {
            transcript::parse(&saved.component)
                .expect("a transcript")
                .values[0]
        });
        let shown = get(active.controller.value(GAIN)).get();
        let read = active.read_of(GAIN);
        let plugin = active.processors(GAIN);
        assert_eq!(
            [plugin, shown, read, in_save],
            [expected; 4],
            "{case}: the processor, shown, read, saved"
        );
    }
}

/// An edit that no one took from the reports goes to the processor at the next activation, unless a restore came
/// after it.
#[test]
fn an_edit_from_before_a_restore_does_not_return_at_activation() {
    let cases = [
        "inactive edit, restore, activate",
        "inactive edit, restore unanswered, activate",
        "inactive edit, restore with pending .875, activate",
        "inactive edit, reports read, restore, activate",
        "inactive edit, failed restore, activate",
        "active edit, deactivate, restore, activate",
        "active edit, restore, deactivate, activate",
        "active restore unanswered with edit, deactivate, activate",
    ];
    for case in cases {
        let plugin_files = PluginFiles::new();
        let server = server();
        let (mut plugin, mut reports) =
            reported(&server, &plugin_files.shared(Format::Vst3), &host());
        let ports = get(plugin.ports());
        let setup = Setup::new(
            SampleRate::HZ_44100,
            MaxBlock::new(Samples::new(64)).expect("a block size"),
            Layout::default_for(&ports),
        );
        // The plugin's state from here on has the script of the probe's knob, and Gain at 0.25.
        get(plugin.restore(&telling(EDIT_AT_TRACK), StatePurpose::Project));
        let good = state(0, VALUES);
        let mut failing = good.clone();
        failing.component = b"not a state".to_vec();
        let mut pending = good.clone();
        pending.pending = vec![(GAIN, value(0.875))];
        while reports.try_next().is_some() {}

        let mut unanswered = Vec::new();
        let (controller, processor) = if case.starts_with("inactive") {
            // The plugin itself edits Gain to 0.125 while it loads this.
            get(plugin.restore(&telling(EDIT_LONE), StatePurpose::Project));
            if case.contains("reports read") {
                while reports.try_next().is_some() {}
            }
            let next = if case.contains("failed") {
                &failing
            } else if case.contains("pending") {
                &pending
            } else {
                &good
            };
            let restored = plugin.restore(next, StatePurpose::Project);
            if case.contains("unanswered") {
                unanswered.push(restored);
            } else {
                let _ = answer(restored);
            }
            get(plugin.activate::<f32>(setup))
        } else {
            let (mut controller, processor) = get(plugin.activate::<f32>(setup.clone()));
            if case.contains("restore unanswered with edit") {
                let restored = controller.restore(&telling(EDIT_LONE), StatePurpose::Project);
                let deactivated = get(controller.deactivate(processor));
                let _ = answer(restored);
                let mut plugin = deactivated.plugin;
                get(plugin.restore(&good, StatePurpose::Project));
                get(plugin.activate::<f32>(setup))
            } else {
                get(controller.set_track(&TrackInfo::default()));
                if case.contains("restore, deactivate") {
                    get(controller.restore(&good, StatePurpose::Project));
                }
                let mut plugin = get(controller.deactivate(processor)).plugin;
                if case.contains("deactivate, restore") {
                    get(plugin.restore(&good, StatePurpose::Project));
                }
                get(plugin.activate::<f32>(setup))
            }
        };
        let mut active = Active {
            controller,
            processor,
            reports,
            seen: Vec::new(),
        };
        for restored in unanswered {
            let _ = answer(restored);
        }
        let listed: Vec<f64> = active
            .controller
            .pending()
            .iter()
            .map(|p| p.1.get())
            .collect();
        let shown = get(active.controller.value(GAIN)).get();
        let saved = get(active.controller.save(StatePurpose::Project));
        let in_save: Vec<f64> = saved.pending.iter().map(|p| p.1.get()).collect();
        active.flush();
        let plugin_has = active.processors(GAIN);
        // An inactive plugin keeps the pending values of a state it restores.
        let expected = if case.contains("failed") {
            0.125
        } else if case.contains("restore with pending .875") {
            0.875
        } else {
            0.25
        };
        assert_eq!(
            (shown, plugin_has),
            (expected, expected),
            "{case}: pending {listed:?}, saved {in_save:?}"
        );
    }
}

/// A plugin edits a read-only parameter while it loads a state, and a restore asked for behind that one fails. The
/// edit is the plugin's own value: after the next block nothing is pending, and no save lists it.
#[test]
fn an_edit_of_a_read_only_parameter_does_not_stay_pending() {
    let plugin_files = PluginFiles::new();
    let (_server, mut active) = active(Format::Vst3, &plugin_files);
    let loaded = active
        .controller
        .restore(&telling(EDIT_HIDDEN), StatePurpose::Project);
    let mut broken = telling(0);
    broken.component = b"not a state".to_vec();
    let failed = active.controller.restore(&broken, StatePurpose::Project);
    get(loaded);
    assert!(answer(failed).is_err());
    active.push_and_run(None);
    let saved = get(active.controller.save(StatePurpose::Project));
    assert_eq!(saved.pending, []);
    active.push_and_run(None);
    assert_eq!(active.controller.pending(), []);
}

/// A CLAP plugin chooses 0.25 for Gain in place of the value set, and a save is asked for before it is known: the save
/// has the plugin's value, and does not list the one it replaced.
#[test]
fn a_save_does_not_list_a_value_the_plugin_replaced_before_it() {
    let plugin_files = PluginFiles::new();
    let (_server, mut active) = active(Format::Clap, &plugin_files);
    get(active
        .controller
        .restore(&telling(VALUES_AT_TRACK), StatePurpose::Project));
    active.flush();
    let _ = active.controller.set(GAIN, value(0.875)).expect("set");
    let told = active.controller.set_track(&TrackInfo::default());
    let saving = active.controller.save(StatePurpose::Project);
    get(told);
    let saved = get(saving);
    assert_eq!(saved.pending, []);
    let transcript = transcript::parse(&saved.component).expect("a transcript");
    assert_eq!(transcript.values[0], 0.25);
}

/// An edit of `Gain` to 0.125, then a values change of the plugin that makes it 0.25, with the edit's report not read:
/// the activation does not put the edit's value back.
#[test]
fn an_edit_from_before_a_values_change_does_not_return_at_activation() {
    for (format, is_edited_active) in [
        (Format::Clap, false),
        (Format::Vst3, false),
        (Format::Vst3, true),
    ] {
        let case = format!("{format}, edited while active: {is_edited_active}");
        let plugin_files = PluginFiles::new();
        let server = server();
        let (mut plugin, mut reports) = reported(&server, &plugin_files.shared(format), &host());
        let ports = get(plugin.ports());
        let setup = Setup::new(
            SampleRate::HZ_44100,
            MaxBlock::new(Samples::new(64)).expect("a block size"),
            Layout::default_for(&ports),
        );
        let (controller, processor) = if is_edited_active {
            let (mut controller, processor) = get(plugin.activate::<f32>(setup.clone()));
            get(controller.restore(&telling(EDIT_THEN_VALUES), StatePurpose::Project));
            get(controller.set_track(&TrackInfo::default()));
            let plugin = get(controller.deactivate(processor)).plugin;
            get(plugin.activate::<f32>(setup))
        } else {
            get(plugin.restore(&telling(EDIT_THEN_VALUES), StatePurpose::Project));
            // A CLAP plugin's edit comes from a flush, which the server runs when it next looks.
            get(plugin.save(StatePurpose::Project));
            get(plugin.set_track(&TrackInfo::default()));
            get(plugin.activate::<f32>(setup))
        };
        let mut active = Active {
            controller,
            processor,
            reports: {
                while reports.try_next().is_some() {}
                reports
            },
            seen: Vec::new(),
        };
        assert_eq!(active.controller.pending(), [], "{case}");
        assert_eq!(get(active.controller.value(GAIN)).get(), 0.25, "{case}");
        active.flush();
        assert_eq!(active.processors(GAIN), 0.25, "{case}");
    }
}

/// A restore that fails after the plugin has taken a part of the state, and reported that its values changed, does not
/// leave the edit from before it for the activation.
#[test]
fn an_edit_from_before_a_failed_restore_that_changed_values_does_not_return() {
    let plugin_files = PluginFiles::new();
    let server = server();
    let (mut plugin, mut reports) = reported(&server, &plugin_files.shared(Format::Vst3), &host());
    let ports = get(plugin.ports());
    let setup = Setup::new(
        SampleRate::HZ_44100,
        MaxBlock::new(Samples::new(64)).expect("a block size"),
        Layout::default_for(&ports),
    );
    get(plugin.restore(&telling(EDIT_LONE), StatePurpose::Project));
    // The component takes this and the controller tells the values change; the controller's own part is cut short.
    let mut failing = telling(VALUES_CHANGED);
    failing.controller = Some(failing.component[1..].to_vec());
    answer(plugin.restore(&failing, StatePurpose::Project)).expect_err("a refused part");
    let (controller, processor) = get(plugin.activate::<f32>(setup));
    while reports.try_next().is_some() {}
    let mut active = Active {
        controller,
        processor,
        reports,
        seen: Vec::new(),
    };
    assert_eq!(active.controller.pending(), []);
    active.flush();
    assert_eq!(active.processors(GAIN), 0.25);
}

/// A knob that the plugin's user turns after a restore stands over the values that came with the
/// state, whether the app has the restore's answer before its next call or not. The report, the
/// processor, the value, the reading and a save agree.
#[test]
fn a_knob_turned_after_a_restore_stands_over_its_values() {
    for answered_first in [false, true] {
        let plugin_files = PluginFiles::new();
        let (_server, mut active) = active(Format::Vst3, &plugin_files);
        let mut with_value = telling(EDIT_AT_TRACK);
        with_value.pending = vec![(GAIN, value(0.5))];
        let mut restored = Some(
            active
                .controller
                .restore(&with_value, StatePurpose::Project),
        );
        if answered_first {
            let _ = answer(restored.take().expect("asked"));
        }
        // The test plugin turns its knob to 0.125 when it is told the track.
        let turned = active.controller.set_track(&TrackInfo::default());
        if let Some(restored) = restored {
            let _ = answer(restored);
        }
        let _ = answer(turned);
        active.flush();
        active.flush();

        let read = active.read_of(GAIN);
        let told: Vec<f64> = active
            .seen
            .iter()
            .filter_map(|report| match report {
                Report::Notice(Notice::Edit {
                    id: GAIN,
                    kind: EditKind::Value(told),
                }) => Some(told.get()),
                _ => None,
            })
            .collect();
        let shown = get(active.controller.value(GAIN)).get();
        let processor = active.processors(GAIN);
        assert_eq!(
            (told, shown, read, processor),
            (vec![0.125], 0.125, 0.125, 0.125),
            "answered first {answered_first}: told, shown, read, the processor"
        );
        assert_eq!(active.controller.pending(), [], "{answered_first}");
    }
}

/// A value the app sets while a restore is on its way stands over the one the state came with.
#[test]
fn a_value_set_during_a_restore_stands_over_its_values() {
    for format in FORMATS {
        let plugin_files = PluginFiles::new();
        let (_server, mut active) = active(format, &plugin_files);
        let mut with_value = telling(0);
        with_value.pending = vec![(GAIN, value(0.5))];
        let restored = active
            .controller
            .restore(&with_value, StatePurpose::Project);
        let _ = active.controller.set(GAIN, value(0.75)).expect("set");
        let _ = answer(restored);
        active.wait_for_the_controller();
        active.flush();
        active.flush();
        assert_eq!(
            (
                get(active.controller.value(GAIN)).get(),
                active.read_of(GAIN),
                active.processors(GAIN)
            ),
            (0.75, 0.75, 0.75),
            "{format}: shown, read, the processor"
        );
    }
}

/// The values of a restored state wait like any other until a block has carried the plugin past
/// them: in `pending`, in a save and for the processor's side to see.
#[test]
fn the_values_of_a_restored_state_wait_for_the_plugin() {
    for format in FORMATS {
        let plugin_files = PluginFiles::new();
        let (_server, mut active) = active(format, &plugin_files);
        active.flush();
        let mut with_value = telling(0);
        with_value.pending = vec![(GAIN, value(0.25))];
        let refused = get(active
            .controller
            .restore(&with_value, StatePurpose::Project));
        assert_eq!(refused.len(), 0, "{format}");
        let waiting = [(GAIN, value(0.25))];
        assert_eq!(active.controller.pending(), waiting, "{format}");
        assert!(active.processor.has_pending_values(), "{format}");
        assert_eq!(get(active.controller.value(GAIN)).get(), 0.25, "{format}");
        let saved = get(active.controller.save(StatePurpose::Project));
        assert_eq!(saved.pending, waiting, "{format}");

        active.flush();
        assert_eq!(active.controller.pending(), [], "{format}");
        assert!(!active.processor.has_pending_values(), "{format}");
        assert_eq!(active.processors(GAIN), 0.25, "{format}");
    }
}

/// The plugin kept inside one of its calls while the gate file of the test plugin is there.
struct Gate(std::ffi::OsString, &'static str);

impl Gate {
    /// Has the copy of `format` that [`active`] loads look for gates, before it is activated.
    fn install(format: Format, plugin_files: &PluginFiles, at: &'static str) -> Gate {
        let file = plugin_files.shared(format);
        let library = if cfg!(target_os = "macos") && format == Format::Vst3 {
            file.path.join("Contents/MacOS/shared")
        } else {
            file.path
        };
        let gate = Gate(library.into_os_string(), at);
        std::fs::write(gate.beside(".gates"), []).expect("the plugin looks for gates");
        gate
    }

    fn beside(&self, suffix: &str) -> std::ffi::OsString {
        let mut path = self.0.clone();
        path.push(suffix);
        path
    }

    fn shut(&self) {
        std::fs::write(self.beside(&format!(".{}-gate", self.1)), []).expect("a gate");
    }

    /// Returns once the plugin waits at the gate.
    fn wait_for_the_plugin(&self) {
        let waiting = std::path::PathBuf::from(self.beside(&format!(".{}-waiting", self.1)));
        let start = Instant::now();
        while !waiting.exists() {
            assert!(start.elapsed() < LIMIT, "the plugin never came to the gate");
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
    }

    fn open(&self) {
        std::fs::remove_file(self.beside(&format!(".{}-gate", self.1))).expect("the gate opens");
    }
}

/// An offline block waits for the values set before it. While the controller does not take one,
/// the block neither waits for ever nor passes for one that had it.
#[test]
fn an_offline_block_fails_while_the_controller_does_not_take_a_value() {
    let plugin_files = PluginFiles::new();
    let gate = Gate::install(Format::Vst3, &plugin_files, "set");
    let (_server, mut active) = activate_in_mode(
        Format::Vst3,
        &plugin_files,
        Capacity::default(),
        ProcessMode::Offline,
    );
    assert!(active.runs(false), "a block with nothing set");
    gate.shut();
    let given = active.controller.set(TONE, value(0.75)).expect("set");
    gate.wait_for_the_plugin();

    for is_flush in [false, true] {
        let start = Instant::now();
        let error = active.run(is_flush).expect_err("the value is not there");
        assert_eq!(error.kind(), ErrorKind::TimedOut, "{error}");
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "{:?}",
            start.elapsed()
        );
    }
    assert_eq!(active.processor.counts().blocks_lost, Losses::late(1));
    while let Some(report) = active.reports.try_next() {
        let is_taken = matches!(report, Report::ValuesTaken(mark) if mark >= given);
        assert!(!is_taken, "{report:?}");
    }

    gate.open();
    assert!(active.runs(false), "once the controller has taken it");
    active.until_reached(given);
    assert_eq!(active.processors(TONE), 0.75);
}

/// What an offline block waits for the controller is not time the plugin takes: a server whose
/// limit on a block is shorter than the wait is not ended.
#[test]
fn an_offline_blocks_wait_for_the_controller_is_not_timed_as_the_plugins() {
    for is_flush in [false, true] {
        let plugin_files = PluginFiles::new();
        let gate = Gate::install(Format::Vst3, &plugin_files, "set");
        let timeouts = Timeouts::new()
            .with_spawn(LIMIT)
            .with_block(Duration::from_secs(1));
        let server = Server::spawn(SERVER, timeouts)
            .wait()
            .expect("the server starts");
        let (_server, mut active) = activate_on(
            server,
            Format::Vst3,
            &plugin_files,
            Capacity::default(),
            ProcessMode::Offline,
        );
        assert!(active.runs(is_flush), "a block with nothing set");
        gate.shut();
        let _ = active.controller.set(TONE, value(0.75)).expect("set");
        gate.wait_for_the_plugin();
        // Longer than the limit on a block, shorter than a block waits for a value.
        let opens = thread::spawn(move || {
            thread::sleep(Duration::from_millis(2500));
            gate.open();
        });
        active.run(is_flush).expect("the value came in time");
        opens.join().expect("opened");
        assert_eq!(active.processors(TONE), 0.75, "the server is there");
    }
}

/// A block or flush that the plugin ran without a value does not say that it carried it: one that
/// did not wait, and an offline one that gave up.
#[test]
fn a_block_does_not_carry_the_mark_of_a_value_the_controller_has_not_taken() {
    for mode in [ProcessMode::Realtime, ProcessMode::Offline] {
        let plugin_files = PluginFiles::new();
        let gate = Gate::install(Format::Vst3, &plugin_files, "set");
        let (_server, mut active) =
            activate_in_mode(Format::Vst3, &plugin_files, Capacity::default(), mode);
        assert!(active.runs(false), "a block with nothing set");
        gate.shut();
        let given = active.controller.set(TONE, value(0.75)).expect("set");
        gate.wait_for_the_plugin();
        for is_flush in [true, false] {
            assert_eq!(active.runs(is_flush), mode == ProcessMode::Realtime);
            let carried = active.processor.value_mark();
            assert!(carried < Some(given), "{mode:?}: {carried:?}, {given:?}");
        }
        gate.open();
        active.wait_for_the_controller();
        assert!(active.runs(true), "once the controller has taken it");
        assert!(active.processor.value_mark() >= Some(given), "{mode:?}");
        active.until_reached(given);
    }
}

/// A change pushed to a block after a value was set, and before the controller took that one, is
/// the newer: the value does not replace it when it arrives.
#[test]
fn a_push_made_before_the_controller_took_a_value_stands_over_it() {
    let plugin_files = PluginFiles::new();
    let gate = Gate::install(Format::Vst3, &plugin_files, "set");
    let (_server, mut active) = active(Format::Vst3, &plugin_files);
    active.push_and_run(None);
    gate.shut();
    // The controller is busy with this one, so the next waits behind it.
    let _ = active.controller.set(TONE, value(0.75)).expect("set");
    gate.wait_for_the_plugin();
    let given = active.controller.set(GAIN, value(0.25)).expect("set");
    active.push_and_run(Some((GAIN, value(0.75))));
    gate.open();
    active.wait_for_the_controller();
    active.flush();
    active.until_reached(given);
    assert_eq!(active.processors(GAIN), 0.75);
    assert_eq!(get(active.controller.value(GAIN)), value(0.75));
    assert_eq!(active.controller.pending(), []);
}

/// A pushed change is pending, and saved as such, from the send of its block until the plugin has
/// run it.
#[test]
fn a_pushed_value_is_pending_until_the_plugin_has_run_its_block() {
    for format in FORMATS {
        let plugin_files = PluginFiles::new();
        let gate = Gate::install(format, &plugin_files, "block");
        let (_server, mut active) = active(format, &plugin_files);
        active.push_and_run(None);
        gate.shut();
        let change = ParamChange {
            id: GAIN,
            value: value(0.75),
        };
        active
            .processor
            .push_param(Timed::new(Samples::ZERO, change))
            .expect("pushed");
        active.send_silence();
        gate.wait_for_the_plugin();
        assert_eq!(
            active.controller.pending(),
            [(GAIN, value(0.75))],
            "{format}"
        );
        let saved = get(active.controller.save(StatePurpose::Project));
        assert_eq!(saved.pending, [(GAIN, value(0.75))], "{format}");
        gate.open();
        active.receive();
        assert_eq!(active.controller.pending(), [], "{format}");
    }
}

/// A pushed change whose block the plugin did not run is not pending: it is lost with the block.
#[test]
fn a_pushed_value_of_a_failed_block_is_not_pending() {
    for format in FORMATS {
        let plugin_files = PluginFiles::new();
        let (_server, mut active) = active(format, &plugin_files);
        get(active
            .controller
            .restore(&state(REFUSE_PROCESS, VALUES), StatePurpose::Project));
        let change = ParamChange {
            id: GAIN,
            value: value(0.75),
        };
        active
            .processor
            .push_param(Timed::new(Samples::ZERO, change))
            .expect("pushed");
        assert!(!active.runs(false), "{format}: the block fails");
        assert_eq!(active.controller.pending(), [], "{format}");
    }
}

/// A push sent while the plugin is in a call, and run, is newer than what the plugin's window gives
/// in that call, also when that is the value the app had set before (an echo of it).
#[test]
fn a_push_run_during_a_call_stands_over_what_the_plugin_says_in_it() {
    let plugin_files = PluginFiles::new();
    let gate = Gate::install(Format::Vst3, &plugin_files, "track");
    let (_server, mut active) = active(Format::Vst3, &plugin_files);
    get(active
        .controller
        .restore(&telling(EDIT_AT_TRACK), StatePurpose::Project));
    let _ = active.controller.set(GAIN, value(0.125)).expect("set");
    active.push_and_run(None);
    gate.shut();
    let told = active.controller.set_track(&TrackInfo::default());
    gate.wait_for_the_plugin();
    active.push_and_run(Some((GAIN, value(0.75))));
    gate.open();
    get(told);
    active.push_and_run(None);
    assert_eq!(active.read_of(GAIN), 0.75);
    assert_eq!(get(active.controller.value(GAIN)), value(0.75));
    assert_eq!(active.processors(GAIN), 0.75);
    assert_eq!(active.controller.pending(), []);
}

/// Two edits of one parameter in one call: the later one stands.
#[test]
fn the_later_of_two_edits_in_one_call_stands() {
    let plugin_files = PluginFiles::new();
    let (_server, mut active) = active(Format::Vst3, &plugin_files);
    get(active
        .controller
        .restore(&telling(EDIT_TWICE), StatePurpose::Project));
    let _ = active.controller.set(GAIN, value(0.75)).expect("set");
    active.wait_for_the_controller();
    active.push_and_run(None);
    while active.reports.try_next().is_some() {}
    // In this call the window gives `Gain` 0.25, then 0.5.
    let _ = active.controller.set(MODE, value(1.0)).expect("set");
    assert_eq!(get(active.controller.value(GAIN)), value(0.5));
    let saved = get(active.controller.save(StatePurpose::Project));
    assert!(saved.pending.contains(&(GAIN, value(0.5))), "{saved:?}");
    let told = std::iter::from_fn(|| active.reports.try_next()).filter_map(|report| match report {
        Report::Notice(Notice::Edit {
            id: GAIN,
            kind: EditKind::Value(value),
        }) => Some(value.get()),
        _ => None,
    });
    assert_eq!(told.collect::<Vec<_>>(), [0.25, 0.5]);
    active.push_and_run(None);
    assert_eq!(active.processors(GAIN), 0.5);
    assert_eq!(active.read_of(GAIN), 0.5);
    // The controller is told of the block's `Mode`, at which the window edits again.
    active.push_and_run(None);
    assert_eq!(active.controller.pending(), []);
}

/// A value the plugin's window gave after one the app set, with no block between, is the one a
/// save has.
#[test]
fn a_save_right_after_an_edit_has_the_edited_value() {
    let plugin_files = PluginFiles::new();
    let (_server, mut active) = active(Format::Vst3, &plugin_files);
    get(active
        .controller
        .restore(&telling(EDIT_AT_TRACK), StatePurpose::Project));
    active.push_and_run(None);
    let _ = active.controller.set(GAIN, value(0.75)).expect("set");
    get(active.controller.set_track(&TrackInfo::default()));
    let saved = get(active.controller.save(StatePurpose::Project));
    assert_eq!(saved.pending, [(GAIN, value(0.125))]);
}

/// A server whose plugin has more parameters than the first table says so before it activates it,
/// and the plugin sees one activation.
#[test]
fn a_table_too_small_is_asked_for_again_before_the_plugin_is_activated() {
    for format in FORMATS {
        let plugin_files = PluginFiles::new();
        let server = server();
        let (mut plugin, _reports) = reported(&server, &plugin_files.shared(format), &host());
        let ports = get(plugin.ports());
        let setup = Setup::new(
            SampleRate::HZ_44100,
            MaxBlock::new(Samples::new(64)).expect("a block size"),
            Layout::default_for(&ports),
        );
        let (mut controller, _processor) = get(plugin.activate_with_table_room::<f32>(setup, 1));
        assert!(get(controller.params()).len() > 1, "{format}");
        let saved = get(controller.save(StatePurpose::Project));
        let saved = transcript::parse(&saved.component).expect("a transcript");
        assert_eq!(saved.of(transcript::Kind::Activate).count(), 1, "{format}");
        let _ = controller.set(GAIN, value(0.75)).expect("set");
        assert_eq!(get(controller.value(GAIN)), value(0.75), "{format}");
    }
}

/// A CLAP value set goes to the server only ahead of a request: a save is one.
#[test]
fn a_value_set_with_no_request_after_it_is_what_a_save_has() {
    for format in FORMATS {
        let plugin_files = PluginFiles::new();
        let (_server, mut active) = active(format, &plugin_files);
        let _ = active.controller.set(GAIN, value(0.75)).expect("set");
        let saved = get(active.controller.save(StatePurpose::Project));
        assert_eq!(saved.pending, [(GAIN, value(0.75))], "{format}");
        active.flush();
        assert_eq!(active.processors(GAIN), 0.75, "{format}");
    }
}

/// A value set just before a call the app gives up on, or during which the server ends, leaves
/// no two sides apart: the plugin has it when the call ends, and a server that ended has no side
/// left but the app's, which still lists it.
#[test]
fn a_value_set_before_a_call_that_is_given_up_reaches_both_sides() {
    for format in FORMATS {
        let plugin_files = PluginFiles::new();
        let gate = Gate::install(format, &plugin_files, "track");
        let (server, mut active) = active(format, &plugin_files);
        gate.shut();
        let _ = active.controller.set(GAIN, value(0.75)).expect("set");
        let mut told = active.controller.set_track(&TrackInfo::default());
        gate.wait_for_the_plugin();
        let given_up = told.wait_timeout(Duration::from_millis(20));
        assert!(
            matches!(given_up, Err(WaitTimeoutError::Timeout)),
            "{format}"
        );
        gate.open();
        get(told);
        active.push_and_run(None);
        assert_eq!(get(active.controller.value(GAIN)), value(0.75), "{format}");
        assert_eq!(active.processors(GAIN), 0.75, "{format}");
        assert_eq!(active.controller.pending(), [], "{format}");

        gate.shut();
        let _ = active.controller.set(GAIN, value(0.25)).expect("set");
        let told = active.controller.set_track(&TrackInfo::default());
        gate.wait_for_the_plugin();
        server.killer().kill();
        assert!(answer(told).is_err(), "{format}");
        assert_eq!(
            active.controller.pending(),
            [(GAIN, value(0.25))],
            "{format}"
        );
    }
}

/// A restore that goes on without a block that takes more than 2 s: the plugin's audio side can
/// end with that block's value, and `value` then says so.
#[test]
fn a_value_of_a_block_a_restore_did_not_wait_for_is_the_one_read() {
    let plugin_files = PluginFiles::new();
    let gate = Gate::install(Format::Vst3, &plugin_files, "block");
    let (_server, mut active) = active(Format::Vst3, &plugin_files);
    let _ = active.controller.set(GAIN, value(0.25)).expect("set");
    active.push_and_run(None);
    let state = get(active.controller.save(StatePurpose::Project));
    let _ = active.controller.set(GAIN, value(0.75)).expect("set");
    gate.shut();
    active.send_silence();
    gate.wait_for_the_plugin();
    get(active.controller.restore(&state, StatePurpose::Project));
    gate.open();
    active.receive();
    active.push_and_run(None);
    active.until(|report| {
        matches!(report, Report::Notice(Notice::ParamsChanged { .. })).then_some(())
    });
    let plays = active.processors(GAIN);
    assert_eq!(get(active.controller.value(GAIN)).get(), plays);
    assert_eq!(active.read_of(GAIN), plays);
}

/// A change in the plugin's window whose notice the app never takes, given again at an
/// activation: a value set after that one is what the next activation has.
#[test]
fn an_edit_given_at_one_activation_does_not_replace_a_value_set_after_it() {
    let plugin_files = PluginFiles::new();
    let (_server, mut active) = active(Format::Vst3, &plugin_files);
    get(active
        .controller
        .restore(&telling(EDIT_AT_TRACK), StatePurpose::Project));
    get(active.controller.set_track(&TrackInfo::default()));
    let setup = |layout| {
        let block = MaxBlock::new(Samples::new(64)).expect("a block size");
        Setup::new(SampleRate::HZ_44100, block, layout)
    };
    let Active {
        controller,
        processor,
        reports,
        ..
    } = active;
    let layout = controller.activation().layout().clone();
    let plugin = get(controller.deactivate(processor)).plugin;
    let (controller, processor) = get(plugin.activate::<f32>(setup(layout.clone())));
    let mut active = Active {
        controller,
        processor,
        reports,
        seen: Vec::new(),
    };
    let _ = active.controller.set(GAIN, value(0.625)).expect("set");
    active.push_and_run(None);
    let Active {
        controller,
        processor,
        ..
    } = active;
    let plugin = get(controller.deactivate(processor)).plugin;
    let (mut controller, _processor) = get(plugin.activate::<f32>(setup(layout)));
    assert_eq!(get(controller.value(GAIN)), value(0.625));
    assert_eq!(controller.pending(), []);
}

/// A change in the plugin's window whose notice the app has not taken, then a push that a block
/// ran: a new activation has the pushed value, not the window's.
#[test]
fn an_edit_replaced_by_a_push_does_not_return_at_activation() {
    let plugin_files = PluginFiles::new();
    let (_server, mut active) = active(Format::Vst3, &plugin_files);
    get(active
        .controller
        .restore(&telling(EDIT_AT_TRACK), StatePurpose::Project));
    get(active.controller.set_track(&TrackInfo::default()));
    active.push_and_run(Some((GAIN, value(0.75))));
    let Active {
        controller,
        processor,
        mut reports,
        ..
    } = active;
    let layout = controller.activation().layout().clone();
    let plugin = get(controller.deactivate(processor)).plugin;
    let setup = Setup::new(
        SampleRate::HZ_44100,
        MaxBlock::new(Samples::new(64)).expect("a block size"),
        layout,
    );
    let (mut controller, _processor) = get(plugin.activate::<f32>(setup));
    assert_eq!(get(controller.value(GAIN)), value(0.75));
    assert_eq!(controller.pending(), []);
    while reports.try_next().is_some() {}
}
