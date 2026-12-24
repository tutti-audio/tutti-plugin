//! The render block: what a render call brings is recorded, then rendered through the core. It allocates nothing.

use std::cell::Cell;
use std::ffi::{c_double, c_void};
use std::ptr::{self, NonNull};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use block2::{DynBlock, RcBlock};
use objc2::runtime::Bool;
use objc2_audio_toolbox::{
    AUAudioUnitStatus, AUHostTransportStateFlags, AudioUnitRenderActionFlags,
    kAudioComponentErr_InstanceInvalidated, kAudioUnitErr_CannotDoInCurrentContext,
    kAudioUnitErr_TooManyFramesToProcess,
};
use objc2_core_audio_types::{AudioBuffer, AudioBufferList, AudioTimeStamp};
use objc2_core_midi::MIDIEventList;

use super::midi;
use crate::core::Core;
use crate::transcript::{Kind, field};

/// The most frames a render takes.
pub(super) const MAX_FRAMES: usize = 8192;

/// `AURenderPullInputBlock`.
pub(super) type Pull = dyn Fn(
    NonNull<AudioUnitRenderActionFlags>,
    NonNull<AudioTimeStamp>,
    u32,
    isize,
    NonNull<AudioBufferList>,
) -> AUAudioUnitStatus;

/// `AUInternalRenderBlock`.
pub(super) type InternalRender = dyn Fn(
    NonNull<AudioUnitRenderActionFlags>,
    NonNull<AudioTimeStamp>,
    u32,
    isize,
    NonNull<AudioBufferList>,
    *const c_void,
    *mut DynBlock<Pull>,
) -> AUAudioUnitStatus;

/// `AUHostMusicalContextBlock`.
pub(super) type Context = dyn Fn(
    *mut c_double,
    *mut c_double,
    *mut isize,
    *mut c_double,
    *mut isize,
    *mut c_double,
) -> Bool;

/// `AUHostTransportStateBlock`.
pub(super) type Transport =
    dyn Fn(*mut AUHostTransportStateFlags, *mut c_double, *mut c_double, *mut c_double) -> Bool;

/// The host's blocks, as they were when the resources were allocated.
#[derive(Default)]
pub(super) struct HostBlocks {
    pub(super) midi: Option<RcBlock<midi::Output>>,
    pub(super) context: Option<RcBlock<Context>>,
    pub(super) transport: Option<RcBlock<Transport>>,
}

// SAFETY: the blocks are a host's to be called on the render thread, and Apple has a unit keep them from where it
// allocates; `Shared` reads and replaces them only under its lock.
unsafe impl Send for HostBlocks {}

/// What the unit and its render block share.
pub(super) struct Shared {
    pub(super) core: Core,
    pub(super) host: Mutex<HostBlocks>,
    /// The channels of each input bus, as at the last allocation.
    pub(super) input_channels: [AtomicU32; 2],
    /// Whether each render answers that the unit is invalidated, as a unit whose extension has died does.
    pub(super) invalidated: AtomicBool,
    /// Whether the unit is setting its own values on its parameters.
    pub(super) publishing: AtomicBool,
}

impl Shared {
    pub(super) fn host(&self) -> std::sync::MutexGuard<'_, HostBlocks> {
        self.host.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The start of every `AURenderEvent`.
#[repr(C, packed(4))]
#[derive(Clone, Copy)]
struct EventHeader {
    next: *const EventHeader,
    time: i64,
    kind: u8,
}

/// `AURenderEventParameter` and `AURenderEventParameterRamp`.
const PARAMETER: u8 = 1;
const PARAMETER_RAMP: u8 = 2;
/// `AURenderEventMIDIEventList`.
const MIDI_EVENT_LIST: u8 = 10;

#[repr(C, packed(4))]
#[derive(Clone, Copy)]
struct ParameterEvent {
    next: *const EventHeader,
    time: i64,
    kind: u8,
    reserved: [u8; 3],
    ramp: u32,
    address: u64,
    value: f32,
}

#[repr(C, packed(4))]
struct MidiEventListEvent {
    next: *const EventHeader,
    time: i64,
    kind: u8,
    reserved: u8,
    cable: u8,
    list: MIDIEventList,
}

/// A buffer list of at most two channels.
#[repr(C)]
struct Stereo {
    count: u32,
    buffers: [AudioBuffer; 2],
}

/// The memory a render works in, made with the block.
struct Memory {
    /// Where each of the two inputs is pulled to, two planes each.
    pulled: Vec<Cell<f32>>,
    /// A copy of the inputs, which nothing else writes, and then the outputs a host gives no memory for.
    copied: Vec<f32>,
    sysex: midi::SysEx,
}

const PLANE: usize = MAX_FRAMES;

/// The render block of the unit `shared` is of.
pub(super) fn block(shared: Arc<Shared>) -> RcBlock<InternalRender> {
    let memory = Mutex::new(Memory {
        pulled: vec![Cell::new(0.0); 4 * PLANE],
        copied: vec![0.0; 6 * PLANE],
        sysex: midi::SysEx::new(),
    });
    // The standard library's mutex allocates at its first lock on macOS, which a render may not. The host counts the
    // allocations of a unit in its own process, so the lock is taken here first.
    drop(memory.lock());
    RcBlock::new(
        move |_flags: NonNull<AudioUnitRenderActionFlags>,
              time: NonNull<AudioTimeStamp>,
              frames: u32,
              _bus: isize,
              output: NonNull<AudioBufferList>,
              events: *const c_void,
              pull: *mut DynBlock<Pull>| {
            if shared.invalidated.load(Ordering::Acquire) {
                return kAudioComponentErr_InstanceInvalidated;
            }
            if frames as usize > MAX_FRAMES {
                return kAudioUnitErr_TooManyFramesToProcess;
            }
            let mut memory = memory.lock().unwrap_or_else(PoisonError::into_inner);
            // SAFETY: the system's pointers, which live for the call.
            unsafe { render(&shared, &mut memory, time, frames, output, events, pull) }
        },
    )
}

/// # Safety
///
/// The arguments are those of a render call, and `frames` is at most [`MAX_FRAMES`].
unsafe fn render(
    shared: &Shared,
    memory: &mut Memory,
    time: NonNull<AudioTimeStamp>,
    frames: u32,
    output: NonNull<AudioBufferList>,
    events: *const c_void,
    pull: *mut DynBlock<Pull>,
) -> AUAudioUnitStatus {
    let core = &shared.core;
    let host = shared.host();
    // SAFETY: the caller's.
    let start = unsafe { time.as_ref().mSampleTime };
    core.note(Kind::Block, frames, start);
    transport(core, &host);
    core.note(
        Kind::OutputLists,
        0,
        f64::from(u8::from(host.midi.is_some())),
    );
    core.begin_block();
    // SAFETY: the list is the call's.
    unsafe { take_events(core, &mut memory.sysex, events.cast(), start as i64) };

    // The count of an output list's buffers is its channels, as the formats are not interleaved.
    let out = output.as_ptr().cast::<Stereo>();
    // SAFETY: a buffer list starts with its count.
    let out_channels = unsafe { (*out).count }.min(2) as usize;
    let n = frames as usize;
    let mut channels = [0; 2];
    for (index, has) in channels.iter_mut().enumerate() {
        let wanted = shared.input_channels[index].load(Ordering::Relaxed).min(2);
        let mut list = Stereo {
            count: wanted,
            buffers: [0, 1].map(|channel| AudioBuffer {
                mNumberChannels: 1,
                mDataByteSize: frames * 4,
                // SAFETY: each input has two planes of the largest block.
                mData: unsafe { memory.pulled.as_ptr().add((index * 2 + channel) * PLANE) }
                    .cast_mut()
                    .cast(),
            }),
        };
        let mut flags = AudioUnitRenderActionFlags(0);
        let status = if pull.is_null() {
            kAudioUnitErr_CannotDoInCurrentContext
        } else {
            // SAFETY: the host's block, called inside the render call with a list of planes of `frames` samples.
            unsafe {
                (*pull).call((
                    NonNull::from(&mut flags),
                    time,
                    frames,
                    index as isize,
                    NonNull::from(&mut list).cast(),
                ))
            }
        };
        let silent = status != 0
            || flags.0 & AudioUnitRenderActionFlags::UnitRenderAction_OutputIsSilence.0 != 0;
        *has = if status == 0 {
            list.count.min(2) as usize
        } else {
            wanted as usize
        };
        core.note(Kind::BusChannels, index as u32, *has as f64);
        core.note(Kind::BusSilence, index as u32, f64::from(u8::from(silent)));
        for channel in 0..*has {
            let data = list.buffers[channel].mData.cast::<f32>();
            let to = &mut memory.copied[(index * 2 + channel) * PLANE..][..n];
            if status != 0 || data.is_null() {
                to.fill(0.0);
            } else {
                // SAFETY: the host filled `frames` samples, in the unit's memory or its own, apart from `to`.
                unsafe { ptr::copy(data, to.as_mut_ptr(), n) };
            }
        }
    }
    core.note(Kind::BusChannels, 1 << 16, out_channels as f64);

    let script = core.script();
    if let Some(send) = &host.midi {
        midi::send(send, script.mode, start as i64, frames);
    }
    if script.refuse_process {
        return kAudioUnitErr_CannotDoInCurrentContext;
    }
    let (inputs, spare) = memory.copied.split_at_mut(4 * PLANE);
    let main = |c: usize| &inputs[c * PLANE..][..n];
    let aux = (channels[1] > 0).then(|| &inputs[2 * PLANE..][..n]);
    for (c, spare) in spare.chunks_mut(PLANE).enumerate().take(out_channels) {
        // SAFETY: the list has `out_channels` buffers.
        let buffer = unsafe { &mut *(&raw mut (*out).buffers).cast::<AudioBuffer>().add(c) };
        if buffer.mData.is_null() {
            buffer.mData = spare.as_mut_ptr().cast();
        }
        if c < channels[0] {
            // SAFETY: a buffer of the call holds `frames` samples, apart from the unit's copies of the inputs.
            let out = unsafe { std::slice::from_raw_parts_mut(buffer.mData.cast::<f32>(), n) };
            core.render::<f32>(c, main(c), aux, out);
        }
    }
    0
}

/// Records the transport as the host's two blocks give it: the state's flags, and each value either block answers.
fn transport(core: &Core, host: &HostBlocks) {
    let (mut tempo, mut numerator, mut beat, mut downbeat) = (0.0, 0.0, 0.0, 0.0);
    let (mut denominator, mut to_next) = (0isize, 0isize);
    let context = host.context.as_ref().is_some_and(|context| {
        context
            .call((
                &mut tempo,
                &mut numerator,
                &mut denominator,
                &mut beat,
                &mut to_next,
                &mut downbeat,
            ))
            .as_bool()
    });
    let mut flags = AUHostTransportStateFlags(0);
    let (mut position, mut cycle_start, mut cycle_end) = (0.0, 0.0, 0.0);
    let state = host.transport.as_ref().is_some_and(|transport| {
        transport
            .call((&mut flags, &mut position, &mut cycle_start, &mut cycle_end))
            .as_bool()
    });
    core.note(
        Kind::Transport,
        if state { flags.0 as u32 } else { 0 },
        f64::from(u8::from(state)),
    );
    let value = |field: u32, value: f64| core.note(Kind::TransportValue, field, value);
    if context {
        value(field::TEMPO, tempo);
        value(field::SIGNATURE_NUMERATOR, numerator);
        value(field::SIGNATURE_DENOMINATOR, denominator as f64);
        value(field::BEATS, beat);
        value(field::SAMPLES_TO_NEXT_BEAT, to_next as f64);
        value(field::BAR_START, downbeat);
    }
    if state {
        value(field::PROJECT_SAMPLES, position);
        value(field::LOOP_START_BEATS, cycle_start);
        value(field::LOOP_END_BEATS, cycle_end);
    }
}

/// Records the parameter values and MIDI of a render's event list.
///
/// # Safety
///
/// `event` is the head of the list of a render call whose first sample time is `start`.
unsafe fn take_events(
    core: &Core,
    sysex: &mut midi::SysEx,
    mut event: *const EventHeader,
    start: i64,
) {
    while !event.is_null() {
        // SAFETY: every event of the list starts with a header.
        let header = unsafe { event.read_unaligned() };
        // A time before the block, such as `AUEventSampleTimeImmediate`, is its start.
        let offset = u32::try_from((header.time - start).max(0)).unwrap_or(u32::MAX);
        match header.kind {
            PARAMETER | PARAMETER_RAMP => {
                // SAFETY: the header says what the event is.
                let change = unsafe { event.cast::<ParameterEvent>().read_unaligned() };
                let (address, value) = (change.address as u32, f64::from(change.value));
                core.automate(address, offset, value, value);
            }
            MIDI_EVENT_LIST => {
                let event = event.cast::<MidiEventListEvent>();
                // SAFETY: the header says what the event is, and the list is whole.
                unsafe {
                    let cable = (*event).cable;
                    midi::receive(core, sysex, cable, offset, &raw const (*event).list);
                }
            }
            _ => {}
        }
        event = header.next;
    }
}
