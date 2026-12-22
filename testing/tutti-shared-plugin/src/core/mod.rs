//! The plugin without a format: parameters, script, state and the transcript of what the host did. A format shell
//! decodes its host's calls into the calls below and encodes the answers back; nothing here names a format.

pub(crate) mod script;
pub(crate) mod spec;
mod transcript_rec;

use std::sync::{Mutex, MutexGuard, PoisonError};

use self::script::Script;
use self::transcript_rec::Recorder;
use crate::transcript::{self, Kind, Saved};

/// The state of one instance. Every call takes `&self`: the plugin's threads (main and audio) share it.
#[derive(Debug)]
pub(crate) struct Core {
    inner: Mutex<Inner>,
}

#[derive(Debug)]
struct Inner {
    script: Script,
    /// Normalized values in id order.
    values: [f64; spec::COUNT],
    recorder: Recorder,
}

impl Core {
    pub(crate) fn new() -> Core {
        Core {
            inner: Mutex::new(Inner {
                script: Script::default(),
                values: spec::PARAMS.map(|p| p.default_normalized()),
                recorder: Recorder::new(),
            }),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Notes one thing the host did.
    pub(crate) fn note(&self, kind: Kind, id: u32, value: f64) {
        self.lock().recorder.note(kind, id, value);
    }

    pub(crate) fn script(&self) -> Script {
        self.lock().script
    }

    /// The plain value of a parameter, or `None` for an id the plugin does not declare.
    pub(crate) fn plain(&self, id: u32) -> Option<f64> {
        let p = spec::find(id)?;
        Some(p.plain(self.lock().values[index(id)]))
    }

    /// The normalized value of a parameter, or `None` for an id the plugin does not declare.
    pub(crate) fn normalized(&self, id: u32) -> Option<f64> {
        spec::find(id)?;
        Some(self.lock().values[index(id)])
    }

    /// A host writes a normalized value; it lands as [`Core::set_plain`] lands the plain value it names.
    pub(crate) fn set_normalized(&self, id: u32, normalized: f64) {
        if let Some(p) = spec::find(id) {
            self.set_plain(id, p.plain(normalized));
        }
    }

    /// A host writes a plain value. A read-only or unknown parameter takes nothing; the others take the value
    /// clamped into range and, when stepped, snapped to a step.
    pub(crate) fn set_plain(&self, id: u32, plain: f64) {
        if let Some(p) = spec::find(id).filter(|p| !p.read_only) {
            self.lock().values[index(id)] = p.normalize(plain);
        }
    }

    /// A host switches an audio port, which the transcript records; false for a port the plugin does not have.
    pub(crate) fn set_port_active(&self, is_input: bool, port: u32, active: bool) -> bool {
        if port >= if is_input { 2 } else { 1 } {
            return false;
        }
        let id = port + if is_input { 0 } else { 1 << 16 };
        self.lock()
            .recorder
            .note(Kind::PortActive, id, f64::from(u8::from(active)));
        true
    }

    /// A host switches the event bus each way has, which the transcript records; false for a bus the plugin does not
    /// have.
    pub(crate) fn set_event_bus_active(&self, is_input: bool, bus: u32, active: bool) -> bool {
        if bus != 0 {
            return false;
        }
        let id = bus + if is_input { 0 } else { 1 << 16 };
        self.lock()
            .recorder
            .note(Kind::EventBusActive, id, f64::from(u8::from(active)));
        true
    }

    /// The state: the script word, the values and the transcript.
    pub(crate) fn save(&self) -> Vec<u8> {
        let inner = self.lock();
        transcript::encode(&Saved {
            word: inner.script.word(),
            values: inner.values,
            dropped: inner.recorder.dropped(),
            records: inner.recorder.records().to_vec(),
        })
    }

    /// Restores a state: the script and the values, never the transcript; the call itself is recorded first.
    ///
    /// # Errors
    ///
    /// The blob is not a state of this plugin, or its script word is one this version does not know; nothing changes.
    pub(crate) fn restore(&self, bytes: &[u8]) -> Result<(), Refused> {
        self.restore_as(Kind::Restore, bytes)
    }

    /// [`Core::restore`] for a host call the transcript names `kind`.
    ///
    /// # Errors
    ///
    /// As [`Core::restore`].
    pub(crate) fn restore_as(&self, kind: Kind, bytes: &[u8]) -> Result<(), Refused> {
        let saved = transcript::parse(bytes).map_err(|_| Refused::Malformed)?;
        let script = Script::from_word(saved.word).ok_or(Refused::UnknownScript)?;
        if saved.values.iter().any(|v| !v.is_finite()) {
            return Err(Refused::NotFinite);
        }
        let mut inner = self.lock();
        inner
            .recorder
            .note(kind, u32::try_from(bytes.len()).unwrap_or(u32::MAX), 0.0);
        inner.script = script;
        for (i, p) in spec::PARAMS.iter().enumerate() {
            if !p.read_only {
                inner.values[i] = saved.values[i].clamp(0.0, 1.0);
            }
        }
        Ok(())
    }
}

/// Why a restore changed nothing.
#[derive(Debug)]
pub(crate) enum Refused {
    /// Not a blob of this plugin's format.
    Malformed,
    /// A script word with an unknown mode, tail or reserved bit.
    UnknownScript,
    /// A parameter value that is NaN or infinite.
    NotFinite,
}

/// A parameter's index in the values: ids are positions.
fn index(id: u32) -> usize {
    id as usize
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transcript::{CAPACITY, Record};

    fn blob(word: u32, values: [f64; spec::COUNT]) -> Vec<u8> {
        transcript::encode(&Saved {
            word,
            values,
            dropped: 0,
            records: Vec::new(),
        })
    }

    #[test]
    fn a_write_snaps_a_step_clamps_a_range_and_skips_a_read_only_value() {
        let core = Core::new();
        assert_eq!(core.plain(spec::GAIN), Some(-6.0));
        core.set_plain(spec::MODE, 1.6);
        core.set_plain(spec::GAIN, 5.0);
        core.set_plain(spec::METER, 0.7);
        core.set_plain(99, 1.0);
        assert_eq!(core.plain(spec::MODE), Some(2.0));
        assert_eq!(core.plain(spec::GAIN), Some(0.0));
        assert_eq!(core.plain(spec::METER), Some(0.0));
        assert_eq!(core.plain(99), None);
    }

    #[test]
    fn gain_at_a_quarter_is_minus_nine_and_tone_runs_from_20000_down_to_20() {
        let gain = spec::find(spec::GAIN).unwrap();
        assert!((gain.plain(0.25) + 9.0).abs() < 1e-12);
        assert!((gain.normalize(-9.0) - 0.25).abs() < 1e-12);
        let tone = spec::find(spec::TONE).unwrap();
        assert!((tone.plain(0.0) - 20000.0).abs() < 1e-9);
        assert!((tone.plain(1.0) - 20.0).abs() < 1e-9);
        assert!((tone.plain(0.5) - 632.455_532_033_675_9).abs() < 1e-9);
        assert!((tone.normalize(20.0) - 1.0).abs() < 1e-12);
    }

    #[test]
    fn a_state_restores_into_a_second_core_with_the_same_script_and_values() {
        let first = Core::new();
        let values = [0.25, 2.0 / 3.0, 0.0, 0.5, 0.0, 0.75];
        first.restore(&blob(0x11, values)).unwrap();
        let second = Core::new();
        second.restore(&first.save()).unwrap();
        let saved = transcript::parse(&second.save()).unwrap();
        assert_eq!((saved.word, saved.values), (0x11, values));
        // Init was never noted here: the second core holds its own restore only, not the first's.
        let kinds: Vec<_> = saved.records.iter().map(|r| r.kind).collect();
        assert_eq!(kinds, [Kind::Restore]);
    }

    #[test]
    fn a_refused_state_changes_nothing() {
        let core = Core::new();
        core.restore(&blob(0x01, [0.25; 6])).unwrap();
        // Mode 5, tail 3 and reserved bit 13 are each unknown to the word.
        for word in [0x05, 0x30, 0x2000, u32::MAX] {
            assert!(
                core.restore(&blob(word, [0.75; 6])).is_err(),
                "word {word:#x}"
            );
        }
        let good = blob(0, [0.5; 6]);
        assert!(core.restore(&good[..good.len() - 1]).is_err());
        assert!(core.restore(&blob(0, [f64::NAN; 6])).is_err());
        let saved = transcript::parse(&core.save()).unwrap();
        assert_eq!((saved.word, saved.values[0]), (0x01, 0.25));
    }

    #[test]
    fn the_script_word_names_the_latency_and_the_tail() {
        let delay = Script::from_word(0x11).unwrap();
        assert_eq!(
            (delay.latency(), delay.tail_frames()),
            (137, i32::MAX as u32)
        );
        let past = Script::from_word(0x20).unwrap();
        assert_eq!((past.latency(), past.tail_frames()), (0, 61 * 48_000));
        assert_eq!(Script::default().tail_frames(), 8191);
        assert!(Script::from_word(0x40).unwrap().refuse_activate);
        for word in [
            0x00, 0x11, 0x24, 0x44, 0x80, 0x100, 0x200, 0x400, 0x800, 0x1000, 0x1fc0,
        ] {
            assert_eq!(Script::from_word(word).unwrap().word(), word);
        }
    }

    #[test]
    fn a_full_transcript_counts_what_it_could_not_hold() {
        let core = Core::new();
        for _ in 0..CAPACITY + 77 {
            core.note(Kind::Reset, 0, 0.0);
        }
        let saved = transcript::parse(&core.save()).unwrap();
        assert_eq!((saved.records.len(), saved.dropped), (CAPACITY, 77));
        assert_eq!(
            saved.records[0],
            Record {
                kind: Kind::Reset,
                id: 0,
                value: 0.0
            }
        );
    }

    #[test]
    fn the_script_word_names_what_the_plugin_takes() {
        assert!(Script::from_word(0x1000).unwrap().no_f64);
        assert!(!Script::from_word(0).unwrap().no_f64);
        assert!(Script::from_word(0x2000).is_none());
    }

    #[test]
    fn a_port_switch_is_recorded_and_a_missing_port_is_refused() {
        let core = Core::new();
        assert!(core.set_port_active(true, 1, true));
        assert!(core.set_port_active(false, 0, false));
        assert!(!core.set_port_active(true, 2, true));
        let saved = transcript::parse(&core.save()).unwrap();
        let seen: Vec<_> = saved
            .of(Kind::PortActive)
            .map(|r| (r.id, r.value))
            .collect();
        assert_eq!(seen, [(1, 1.0), (65536, 0.0)]);
    }
}
