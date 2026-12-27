use std::iter::FusedIterator;
use std::slice;

use tutti_plugin_types::Event;

/// The events of one packet, from [`Converter::convert`](crate::Converter::convert).
///
/// The events of a note or a control come first, in the order to send them, and then the System
/// Exclusive message that the packet completed, if the converter assembles them. That one borrows
/// its bytes from the converter.
///
/// # Examples
///
/// ```
/// use tutti_plugin_ump::Converter;
/// use tutti_plugin_ump::tutti_midi1::MidiChannel;
/// use tutti_plugin_ump::tutti_midi1::channel_voice::NoteNumber;
/// use tutti_plugin_ump::tutti_ump::function_block::GroupsSpanned;
/// use tutti_plugin_ump::tutti_ump::midi2::{ChannelVoice, Velocity};
/// use tutti_plugin_ump::tutti_ump::{Address, Group, Message, Ump};
/// use tutti_plugin_ump::tutti_units::Semitones;
///
/// let mut converter = Converter::new(GroupsSpanned::MIN, Semitones::new(48.0));
/// let address = Address {
///     group: Group::MIN,
///     channel: MidiChannel::new(0).unwrap(),
/// };
/// let note = ChannelVoice::note_on(NoteNumber::new(60).unwrap(), Velocity::MAX);
///
/// let events = converter.convert(0, Ump::from(Message::midi2(address, note)));
/// assert_eq!(events.len(), 1);
/// for event in events {
///     println!("{event:?}");
/// }
/// ```
#[derive(Debug, Clone)]
pub struct Events<'a> {
    voice: slice::Iter<'a, Event<'static>>,
    system_exclusive: Option<Event<'a>>,
}

impl<'a> Events<'a> {
    pub(crate) fn new(
        voice: &'a [Event<'static>],
        system_exclusive: Option<Event<'a>>,
    ) -> Events<'a> {
        Events {
            voice: voice.iter(),
            system_exclusive,
        }
    }
}

impl<'a> Iterator for Events<'a> {
    type Item = Event<'a>;

    fn next(&mut self) -> Option<Event<'a>> {
        self.voice
            .next()
            .copied()
            .or_else(|| self.system_exclusive.take())
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        let len = self.voice.len() + usize::from(self.system_exclusive.is_some());
        (len, Some(len))
    }
}

impl ExactSizeIterator for Events<'_> {}

impl FusedIterator for Events<'_> {}
