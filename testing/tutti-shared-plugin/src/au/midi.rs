//! MIDI as Universal MIDI Packets: what a block brings is recorded as it arrived, and what the modes `Emit` and
//! `MidiNotes` send is built here.

use std::ffi::c_void;
use std::ptr::NonNull;

use block2::DynBlock;
use objc2_core_midi::MIDIEventList;

use crate::core::script::Mode;
use crate::core::{Core, NoteIn};
use crate::transcript::Kind;

/// The most bytes of a System Exclusive message the unit puts together.
const SYSEX: usize = 1 << 16;

/// The System Exclusive message being put together.
#[derive(Debug)]
pub(super) struct SysEx(Vec<u8>);

impl SysEx {
    pub(super) fn new() -> SysEx {
        SysEx(Vec::with_capacity(SYSEX))
    }

    fn push(&mut self, byte: u8) {
        if self.0.len() < self.0.capacity() {
            self.0.push(byte);
        }
    }
}

/// The words of a message of the type in the top nibble of its first word.
fn words_of(first: u32) -> usize {
    match first >> 28 {
        0x0..=0x2 | 0x6 | 0x7 => 1,
        0x3 | 0x4 | 0x8..=0xA => 2,
        0xB | 0xC => 3,
        _ => 4,
    }
}

/// Records every message of `list`, which came at `offset` on `cable`.
///
/// # Safety
///
/// `list` is a whole event list, live for the call.
pub(super) unsafe fn receive(
    core: &Core,
    sysex: &mut SysEx,
    cable: u8,
    offset: u32,
    list: *const MIDIEventList,
) {
    // The list is packed: the protocol and the count, then packets of a time stamp, a word count and the words.
    let base = list.cast::<u8>();
    // SAFETY: the count is the second word of a list.
    let packets = unsafe { base.add(4).cast::<u32>().read_unaligned() };
    // SAFETY: the first packet follows the two words.
    let mut packet = unsafe { base.add(8) };
    for _ in 0..packets {
        // SAFETY: a packet's word count follows its 8 bytes of time stamp.
        let count = unsafe { packet.add(8).cast::<u32>().read_unaligned() } as usize;
        // SAFETY: the words follow the count.
        let words = unsafe { packet.add(12).cast::<u32>() };
        let mut at = 0;
        while at < count {
            // SAFETY: `at` is below the packet's word count.
            let first = unsafe { words.add(at).read_unaligned() };
            let len = words_of(first);
            if at + len > count {
                break;
            }
            let second = if len > 1 {
                // SAFETY: the message has a second word inside the packet.
                unsafe { words.add(at + 1).read_unaligned() }
            } else {
                0
            };
            message(core, sysex, cable, offset, first, second);
            at += len;
        }
        // SAFETY: the next packet follows the words of this one.
        packet = unsafe { packet.add(12 + 4 * count) };
    }
}

fn message(core: &Core, sysex: &mut SysEx, cable: u8, offset: u32, first: u32, second: u32) {
    let port = u16::from(cable);
    let [kind, b1, b2, b3] = first.to_be_bytes();
    match kind >> 4 {
        // A system message, or a MIDI 1.0 channel voice message.
        0x1 | 0x2 => core.midi(port, [b1, b2, b3], offset),
        0x3 => {
            let (status, len) = (b1 >> 4, usize::from(b1 & 0x0F));
            let [s0, s1, s2, s3] = second.to_be_bytes();
            // A complete message or a start begins one.
            if status <= 1 {
                sysex.0.clear();
                sysex.push(0xF0);
            }
            for &byte in [b2, b3, s0, s1, s2, s3].iter().take(len) {
                sysex.push(byte);
            }
            // A complete message or an end finishes it.
            if status == 0 || status == 3 {
                sysex.push(0xF7);
                core.sysex(port, &sysex.0, offset);
            }
        }
        0x4 => match b1 >> 4 {
            status @ (0x8 | 0x9) => core.play(NoteIn {
                on: status == 0x9,
                port,
                channel: u16::from(b1 & 0x0F),
                key: u16::from(b2),
                id: -1,
                velocity: velocity((second >> 16) as u16),
                offset,
            }),
            _ => core.record_note_event(
                Kind::Ump,
                (first, f64::from(second)),
                (u32::from(cable), -1),
                offset,
            ),
        },
        _ => {}
    }
}

/// A MIDI 2.0 velocity from 0 to 1, with the centre of its range at one half (M2-115, Min-Center-Max scaling).
fn velocity(raw: u16) -> f64 {
    let centre = 0x8000_u16;
    if raw <= centre {
        f64::from(raw) / f64::from(centre) / 2.0
    } else {
        0.5 + f64::from(raw - centre) / f64::from(u16::MAX - centre) / 2.0
    }
}

/// `AUMIDIEventListBlock`: the unit's output, and what the host schedules by.
pub(super) type Output = dyn Fn(i64, u8, NonNull<MIDIEventList>) -> i32;

/// An event list of one packet.
#[repr(C, packed(4))]
struct List {
    protocol: i32,
    packets: u32,
    time: u64,
    count: u32,
    words: [u32; 2],
}

/// Sends what a block of `mode` sends, from the sample time `start`.
pub(super) fn send(output: &DynBlock<Output>, mode: Mode, start: i64, frames: u32) {
    let send = |offset: u32, words: &[u32]| {
        if offset >= frames {
            return;
        }
        let mut list = List {
            // `kMIDIProtocol_2_0`
            protocol: 2,
            packets: 1,
            time: 0,
            count: words.len() as u32,
            words: [0; 2],
        };
        let mut packet = [0; 2];
        packet[..words.len()].copy_from_slice(words);
        list.words = packet;
        let pointer = NonNull::from(&mut list)
            .cast::<c_void>()
            .cast::<MIDIEventList>();
        output.call((start + i64::from(offset), 0, pointer));
    };
    match mode {
        Mode::MidiNotes => {
            for (offset, word) in (0..).zip([0x2091_3C64, 0x2091_3D01, 0x2091_3C00, 0x2081_3D20]) {
                send(offset, &[word]);
            }
        }
        Mode::Emit => {
            send(0, &[0x4091_3C00, 0x8000_0000]);
            send(0, &[0x4091_3D00, 0xC000_0000]);
            send(1, &[0x40B2_4A00, 0x8000_0000]);
            send(1, &[0x10F8_0000]);
            send(1, &[0x3001_7D00, 0]);
            send(2, &[0x4081_3D00, 0x4000_0000]);
            for (controller, value) in [
                (7, 0x8000_0000),
                (10, 0x4000_0000),
                (11, 0xC000_0000),
                (74, 0x8000_0000),
            ] {
                send(2, &[0x4001_3C00 | controller, value]);
            }
            send(2, &[0x40A1_3C00, 0x2000_0000]);
            send(2, &[0x4061_3C00, 0xC000_0000]);
            send(2, &[0x3006_7D01, 0x0203_0405]);
            send(3, &[0x3001_7E00, 0]);
        }
        _ => {}
    }
}
