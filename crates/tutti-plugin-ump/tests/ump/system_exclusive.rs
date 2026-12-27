//! System Exclusive put together from SysEx7 packets (M2-104 section 7.7), each of which carries six bytes at most.

use tutti_plugin_ump::Converter;
use tutti_plugin_ump::Counts;
use tutti_plugin_ump::tutti_plugin_types::{Event, MAX_SYSEX_BYTES};
use tutti_plugin_ump::tutti_ump::sysex7::Message as SysEx;
use tutti_plugin_ump::tutti_ump::{Group, Ump};
use tutti_plugin_ump::tutti_units::Losses;

use crate::support::*;

/// Eight bytes of data between `0xF0` and `0xF7`: a Start and an End packet.
const WIRE: [u8; 10] = [0xF0, 1, 2, 3, 4, 5, 6, 7, 8, 0xF7];

fn assembling(max_bytes: usize) -> Converter {
    converter().with_system_exclusive(max_bytes)
}

fn packets(wire: &[u8], group: u8) -> Vec<Ump> {
    let message = SysEx::try_from(wire).expect("a whole message");
    message
        .packets(Group::new(group).expect("a Group"))
        .collect()
}

/// Counts with `losses` in one field and none in the others.
fn only(field: fn(&mut Counts) -> &mut Losses, losses: Losses) -> Counts {
    let mut counts = Counts::default();
    *field(&mut counts) = losses;
    counts
}

/// The bytes of the messages `packets` complete on port 2, with no other event.
fn given(converter: &mut Converter, packets: &[Ump]) -> Vec<Vec<u8>> {
    let mut given = Vec::new();
    for &packet in packets {
        for event in converter.convert(2, packet) {
            match event {
                Event::SysEx { port: 2, data } => given.push(data.to_vec()),
                other => panic!("not a SysEx message of port 2: {other:?}"),
            }
        }
    }
    given
}

#[test]
fn a_message_is_given_whole_after_its_last_packet() {
    let mut converter = assembling(MAX_SYSEX_BYTES);
    let [start, end] = packets(&WIRE, 0)[..] else {
        panic!("two packets");
    };
    assert_eq!(converter.convert(2, start).len(), 0);
    assert_eq!(converter.convert(2, end).len(), 1);
    assert_eq!(given(&mut converter, &[start, end]), [WIRE]);
    assert_eq!(converter.counts(), Counts::default());
}

/// `max_bytes` counts `0xF0` and `0xF7`: ten bytes fit in ten and not in nine, and the two of an empty message not
/// in one. A message that does not fit is one loss, and no other count.
#[test]
fn a_message_longer_than_the_room_is_counted() {
    for (wire, max_bytes) in [(&WIRE[..], 10), (&[0xF0, 0xF7][..], 2)] {
        let mut fits = assembling(max_bytes);
        assert_eq!(given(&mut fits, &packets(wire, 0)), [wire]);
        assert_eq!(fits.counts(), Counts::default());

        let mut short = assembling(max_bytes - 1);
        assert!(given(&mut short, &packets(wire, 0)).is_empty());
        assert_eq!(
            short.counts(),
            only(|c| &mut c.system_exclusive, Losses::lost(1)),
            "{max_bytes}"
        );
    }
}

/// Any other message of the Group, a note included, breaks off the message in progress; a Timing Clock does not.
#[test]
fn a_note_of_the_group_breaks_a_message_off_and_a_clock_does_not() {
    let [start, end] = packets(&WIRE, 0)[..] else {
        panic!("two packets");
    };
    let mut converter = assembling(MAX_SYSEX_BYTES);
    converter.convert(2, start);
    assert_eq!(converter.convert(2, note_on(60)).len(), 1);
    assert!(given(&mut converter, &[end]).is_empty());
    assert_eq!(converter.counts().system_exclusive, Losses::lost(1));

    let mut converter = assembling(MAX_SYSEX_BYTES);
    converter.convert(2, start);
    converter.convert(2, Ump::masked([0x10F8_0000, 0, 0, 0]));
    assert_eq!(given(&mut converter, &[end]), [WIRE]);
}

/// A packet of a Group past the converter's is not assembled, and counts once as one of another Group.
#[test]
fn a_group_past_the_converters_is_not_assembled() {
    let mut converter = assembling(MAX_SYSEX_BYTES);
    assert!(given(&mut converter, &packets(&WIRE, 1)).is_empty());
    assert_eq!(
        converter.counts(),
        only(|c| &mut c.group, Losses::refused(2))
    );
}

#[test]
fn without_assembly_each_packet_is_counted() {
    let mut converter = converter();
    assert!(given(&mut converter, &packets(&WIRE, 0)).is_empty());
    let counts = only(|c| &mut c.not_channel_voice, Losses::refused(2));
    assert_eq!(converter.counts(), counts);
}

/// A `clear` forgets notes and values, not the bytes on their way.
#[test]
fn a_message_in_progress_goes_on_through_a_clear() {
    let [start, end] = packets(&WIRE, 0)[..] else {
        panic!("two packets");
    };
    let mut converter = assembling(MAX_SYSEX_BYTES);
    converter.convert(2, start);
    converter.clear();
    assert_eq!(given(&mut converter, &[end]), [WIRE]);
    assert_eq!(converter.counts(), Counts::default());
}
