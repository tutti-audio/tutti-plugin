//! What an active plugin accepts of what is pushed to it, and the checks a push makes against it.

use tutti_midi1::channel_voice::Message;

use crate::{Event, Expression, ParamFlags, ParamId, PushErrorKind};

/// The largest volume a note expression may have.
const MAX_VOLUME: f64 = 4.0;
/// The largest tuning a note expression may have, in semitones either way.
const MAX_TUNING: f64 = 120.0;

/// What an active plugin accepts, fixed for the activation.
///
/// Use it to check an event or a change before you push it, for example on a thread that does not
/// hold the processor.
///
/// # Examples
///
/// A synth with one note input of 16 channels, a volume knob and a level meter:
///
/// ```
/// use tutti_midi1::channel_voice::NoteNumber;
/// use tutti_plugin_types::{
///     Accepts, Event, ParamAccepts, ParamFlags, ParamId, PortAccepts, PushErrorKind,
/// };
/// use tutti_units::Velocity;
///
/// let volume = ParamId::new(1);
/// let meter = ParamId::new(2);
/// let accepts = Accepts {
///     event_inputs: vec![PortAccepts {
///         channels: 16,
///         notes: true,
///         ..PortAccepts::default()
///     }],
///     // Sorted by id.
///     params: vec![
///         ParamAccepts::new(volume, ParamFlags::AUTOMATABLE),
///         ParamAccepts::new(meter, ParamFlags::READ_ONLY),
///     ],
///     most_params_changed: 2,
/// };
///
/// let note = |port| Event::NoteOn {
///     port,
///     channel: 0,
///     key: NoteNumber::new(60).unwrap(),
///     velocity: Velocity::CENTER,
///     id: None,
/// };
/// assert_eq!(accepts.check_event(&note(0)), Ok(()));
/// assert_eq!(accepts.check_event(&note(1)), Err(PushErrorKind::NoSuchPort));
///
/// // The answer is the parameter's place in `params`.
/// assert_eq!(accepts.check_change(volume), Ok(0));
/// assert_eq!(accepts.check_change(meter), Err(PushErrorKind::ReadOnly));
/// assert_eq!(accepts.check_change(ParamId::new(3)), Err(PushErrorKind::NoSuchParam));
///
/// assert_eq!(accepts.check_automation(volume), Ok(0));
/// assert_eq!(accepts.check_modulation(volume), Err(PushErrorKind::NotModulatable));
/// ```
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Accepts {
    /// The event inputs, in the plugin's order.
    pub event_inputs: Vec<PortAccepts>,
    /// The parameters, sorted by id.
    pub params: Vec<ParamAccepts>,
    /// The most different parameters one block can change.
    pub most_params_changed: usize,
}

/// What one event input accepts.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct PortAccepts {
    /// The channels the port has.
    pub channels: usize,
    /// Whether it takes notes.
    pub notes: bool,
    /// Whether it takes a note choke.
    pub chokes: bool,
    /// Whether it takes note expressions, pressure apart.
    pub expressions: bool,
    /// Whether it takes a note's pressure.
    pub pressure: bool,
    /// The MIDI messages it takes, notes apart.
    pub midi: MidiAccepts,
    /// Whether it takes system exclusive messages.
    pub sysex: bool,
}

/// The MIDI channel voice messages an event input accepts, notes apart.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum MidiAccepts {
    /// Every one.
    All,
    /// Polyphonic key pressure, and a control change, channel pressure or pitch bend that the
    /// plugin has given a parameter. Which those are the plugin says, and can change while it is
    /// active.
    Mapped,
    /// None.
    #[default]
    Nothing,
}

/// What a parameter accepts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct ParamAccepts {
    /// The parameter.
    pub id: ParamId,
    /// Why a change or a modulation of it is refused, when it is.
    pub refused: Option<PushErrorKind>,
    /// Whether it can be automated.
    pub automatable: bool,
    /// Whether it can be modulated.
    pub modulatable: bool,
}

impl ParamAccepts {
    /// What a parameter with `flags` accepts.
    ///
    /// See [`Accepts`] for an example.
    #[must_use]
    pub fn new(id: ParamId, flags: ParamFlags) -> ParamAccepts {
        ParamAccepts {
            id,
            refused: flags
                .contains(ParamFlags::READ_ONLY)
                .then_some(PushErrorKind::ReadOnly),
            automatable: flags.contains(ParamFlags::AUTOMATABLE),
            modulatable: flags.contains(ParamFlags::MODULATABLE),
        }
    }
}

impl Accepts {
    /// Checks that `event` is one the plugin accepts. Where it falls in the block and whether there
    /// is room are not checked.
    ///
    /// A message of a [`Mapped`](MidiAccepts::Mapped) input passes if it is of a kind a parameter
    /// can be given.
    ///
    /// # Errors
    ///
    /// [`NoSuchPort`](PushErrorKind::NoSuchPort), [`NoSuchChannel`](PushErrorKind::NoSuchChannel),
    /// [`UnsupportedEvent`](PushErrorKind::UnsupportedEvent),
    /// [`NoteAsMidi`](PushErrorKind::NoteAsMidi) or [`OutOfRange`](PushErrorKind::OutOfRange).
    ///
    /// See [`Accepts`] for an example.
    pub fn check_event(&self, event: &Event<'_>) -> Result<(), PushErrorKind> {
        let port = |port: u16, channel: Option<u16>| {
            let takes = self
                .event_inputs
                .get(usize::from(port))
                .ok_or(PushErrorKind::NoSuchPort)?;
            if channel.is_some_and(|channel| usize::from(channel) >= takes.channels) {
                return Err(PushErrorKind::NoSuchChannel);
            }
            Ok(takes)
        };
        let delivered = match *event {
            Event::NoteOn {
                port: at, channel, ..
            }
            | Event::NoteOff {
                port: at, channel, ..
            } => port(at, Some(channel))?.notes,
            Event::NoteChoke {
                port: at, channel, ..
            } => port(at, Some(channel))?.chokes,
            Event::NoteExpression {
                port: at,
                channel,
                expression,
                ..
            } => {
                let port = port(at, Some(channel))?;
                let takes = match expression {
                    Expression::Pressure(_) => port.pressure,
                    _ => port.expressions,
                };
                let fits = match expression {
                    Expression::Volume(volume) => (0.0..=MAX_VOLUME).contains(&volume.get()),
                    Expression::Tuning(tuning) => tuning.get().abs() <= MAX_TUNING,
                    _ => true,
                };
                if takes && !fits {
                    return Err(PushErrorKind::OutOfRange);
                }
                takes
            }
            Event::Midi {
                message: Message::NoteOn { .. } | Message::NoteOff { .. },
                ..
            } => return Err(PushErrorKind::NoteAsMidi),
            Event::Midi {
                port: at,
                channel,
                message,
            } => match port(at, Some(channel))?.midi {
                MidiAccepts::All => true,
                MidiAccepts::Mapped => matches!(
                    message,
                    Message::PolyphonicKeyPressure { .. }
                        | Message::ControlChange { .. }
                        | Message::ChannelPressure(_)
                        | Message::PitchBend(_)
                ),
                MidiAccepts::Nothing => false,
            },
            Event::SysEx { port: at, .. } => port(at, None)?.sysex,
            #[allow(unreachable_patterns, reason = "an event of a later version")]
            _ => false,
        };
        delivered
            .then_some(())
            .ok_or(PushErrorKind::UnsupportedEvent)
    }

    /// Checks that the parameter `id` can be changed, and returns its place in
    /// [`params`](Self::params).
    ///
    /// # Errors
    ///
    /// [`NoSuchParam`](PushErrorKind::NoSuchParam), or why the parameter is
    /// [refused](ParamAccepts::refused).
    ///
    /// See [`Accepts`] for an example.
    pub fn check_change(&self, id: ParamId) -> Result<usize, PushErrorKind> {
        let at = self.param(id)?;
        match self.params[at].refused {
            Some(kind) => Err(kind),
            None => Ok(at),
        }
    }

    /// Checks that the parameter `id` can be automated, and returns its place in
    /// [`params`](Self::params).
    ///
    /// A push does not check this. A parameter that cannot be automated can still be changed, as a
    /// user does with a knob.
    ///
    /// # Errors
    ///
    /// As [`check_change`](Self::check_change), and
    /// [`NotAutomatable`](PushErrorKind::NotAutomatable).
    ///
    /// See [`Accepts`] for an example.
    pub fn check_automation(&self, id: ParamId) -> Result<usize, PushErrorKind> {
        let at = self.check_change(id)?;
        if !self.params[at].automatable {
            return Err(PushErrorKind::NotAutomatable);
        }
        Ok(at)
    }

    /// Checks that the parameter `id` can be modulated, and returns its place in
    /// [`params`](Self::params).
    ///
    /// # Errors
    ///
    /// As [`check_change`](Self::check_change), and
    /// [`NotModulatable`](PushErrorKind::NotModulatable).
    ///
    /// See [`Accepts`] for an example.
    pub fn check_modulation(&self, id: ParamId) -> Result<usize, PushErrorKind> {
        let at = self.param(id)?;
        if !self.params[at].modulatable {
            return Err(PushErrorKind::NotModulatable);
        }
        self.check_change(id)
    }

    fn param(&self, id: ParamId) -> Result<usize, PushErrorKind> {
        self.params
            .binary_search_by_key(&id, |p| p.id)
            .map_err(|_| PushErrorKind::NoSuchParam)
    }
}
