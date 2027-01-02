//! The component and its audio processor: lifecycle, buses, state and a block that applies parameter changes and
//! renders nothing yet.

use tutti_vst3_sys::Class;
use tutti_vst3_sys::ComRef;
use tutti_vst3_sys::Steinberg::Vst::BusDirections_::kInput;
use tutti_vst3_sys::Steinberg::Vst::DataEvent_::DataTypes_::kMidiSysEx;
use tutti_vst3_sys::Steinberg::Vst::Event;
use tutti_vst3_sys::Steinberg::Vst::Event_::EventTypes_::{
    kDataEvent, kLegacyMIDICCOutEvent, kNoteExpressionValueEvent, kNoteOffEvent, kNoteOnEvent,
    kPolyPressureEvent,
};
use tutti_vst3_sys::Steinberg::Vst::MediaTypes_::kAudio;
use tutti_vst3_sys::Steinberg::Vst::ProcessContext_::StatesAndFlags_::{
    kBarPositionValid, kContTimeValid, kCycleValid, kProjectTimeMusicValid, kTempoValid,
    kTimeSigValid,
};
use tutti_vst3_sys::Steinberg::Vst::ProcessModes_::kOffline;
use tutti_vst3_sys::Steinberg::Vst::SpeakerArr::{k51, kAmbi1stOrderACN, kMono, kStereo};
use tutti_vst3_sys::Steinberg::Vst::SymbolicSampleSizes_::{kSample32, kSample64};
use tutti_vst3_sys::Steinberg::Vst::{
    AudioBusBuffers, BusInfo, IAudioProcessor, IAudioProcessorTrait, IComponent, IComponentTrait,
    IConnectionPoint, IConnectionPointTrait, IEventList, IEventListTrait, IMessage,
    IParamValueQueueTrait, IParameterChanges, IParameterChangesTrait, ProcessContext, ProcessData,
    ProcessSetup, RoutingInfo, SpeakerArrangement, kInfiniteTail,
};
use tutti_vst3_sys::Steinberg::Vst::{
    DataEvent, Event__type0, LegacyMIDICCOutEvent, NoteExpressionValueEvent, NoteOffEvent,
    NoteOnEvent, PolyPressureEvent,
};
use tutti_vst3_sys::Steinberg::Vst::{IHostApplication, IHostApplicationTrait, String128};
use tutti_vst3_sys::Steinberg::{
    FUnknown, IBStream, IPluginBaseTrait, TUID, kInvalidArgument, kNotImplemented, kResultFalse,
    kResultOk, tresult,
};

use std::sync::atomic::{AtomicPtr, Ordering};

use super::CONTROLLER_CID;
use super::bus;
use super::state::{purpose, read_all, write_all};
use crate::core::gate;
use crate::core::script::{Mode, Tail};
use crate::core::spec::{GAIN, PARAMS, TONE};
use crate::core::trigger;
use crate::core::{Core, NoteIn};
use crate::transcript::{Kind, field, note_address};

/// The effect object.
pub(super) struct Component {
    core: Core,
    /// The other side of the connection, which the host keeps alive until it disconnects.
    peer: AtomicPtr<IConnectionPoint>,
}

impl Component {
    /// The arrangement `getBusArrangement` answers for an aux bus now.
    fn aux_arrangement(&self, found: &bus::Bus) -> SpeakerArrangement {
        let script = self.core.script();
        let triggered = self.core.trigger();
        if triggered == trigger::SURROUND_AUX {
            k51
        } else if triggered == trigger::AMBISONIC_AUX {
            kAmbi1stOrderACN
        } else if script.empty_aux {
            0
        } else if script.odd_aux {
            bus::ODD_ARRANGEMENT
        } else {
            found.arrangement
        }
    }

    pub(super) fn new() -> Component {
        Component {
            core: Core::new(),
            peer: AtomicPtr::new(std::ptr::null_mut()),
        }
    }
}

impl Class for Component {
    type Interfaces = (IComponent, IAudioProcessor, IConnectionPoint);
}

fn tresult_of(ok: bool) -> tresult {
    if ok { kResultOk } else { kResultFalse }
}

impl IPluginBaseTrait for Component {
    unsafe fn initialize(&self, context: *mut FUnknown) -> tresult {
        self.core.note(Kind::Init, 0, 0.0);
        // SAFETY: the host passes a live context or null.
        let host = unsafe { ComRef::from_raw(context) }.and_then(|c| c.cast::<IHostApplication>());
        if let Some(host) = host {
            let mut name: String128 = [0; 128];
            // SAFETY: `name` is writable for the call.
            if unsafe { host.getName(&mut name) } == kResultOk {
                let length = name.iter().position(|&c| c == 0).unwrap_or(name.len());
                let wide: Vec<u16> = name[..length].iter().map(|&c| c as u16).collect();
                self.core
                    .set_host(String::from_utf16_lossy(&wide), String::new());
            }
        }
        kResultOk
    }

    unsafe fn terminate(&self) -> tresult {
        self.core.terminate();
        kResultOk
    }
}

impl IComponentTrait for Component {
    unsafe fn getControllerClassId(&self, class_id: *mut TUID) -> tresult {
        // SAFETY: the host passes a writable `TUID` or null.
        let Some(class_id) = (unsafe { class_id.as_mut() }) else {
            return kInvalidArgument;
        };
        *class_id = CONTROLLER_CID.map(|byte| byte as std::ffi::c_char);
        kResultOk
    }

    unsafe fn setIoMode(&self, _mode: i32) -> tresult {
        kResultOk
    }

    unsafe fn getBusCount(&self, media: i32, dir: i32) -> i32 {
        bus::count(media, dir, self.core.script().second_note_input)
    }

    unsafe fn getBusInfo(&self, media: i32, dir: i32, index: i32, info: *mut BusInfo) -> tresult {
        let script = self.core.script();
        let found = bus::nth(media, dir, index, script.second_note_input);
        // SAFETY: the host passes a writable `BusInfo` or null.
        let (Some(found), Some(info)) = (found, unsafe { info.as_mut() }) else {
            return kInvalidArgument;
        };
        if bus::is_aux_audio(found) && script.bad_aux {
            return kResultFalse;
        }
        found.describe(info);
        if found.media == kAudio as i32 && !bus::is_aux_audio(found) {
            info.channelCount = self.core.main_channels(found.input) as i32;
        }
        if bus::is_aux_audio(found) && script.empty_aux {
            info.channelCount = 0;
        }
        if bus::is_aux_audio(found) && script.odd_aux {
            info.channelCount = bus::ODD_CHANNELS;
        }
        if bus::is_aux_audio(found) {
            match self.core.trigger() {
                trigger::SURROUND_AUX => info.channelCount = 6,
                trigger::AMBISONIC_AUX => info.channelCount = 4,
                _ => {}
            }
        }
        kResultOk
    }

    unsafe fn getRoutingInfo(
        &self,
        _in_info: *mut RoutingInfo,
        _out_info: *mut RoutingInfo,
    ) -> tresult {
        kNotImplemented
    }

    unsafe fn activateBus(&self, media: i32, dir: i32, index: i32, state: u8) -> tresult {
        let second = self.core.script().second_note_input;
        let Some(found) = bus::nth(media, dir, index, second) else {
            return kInvalidArgument;
        };
        let port = u32::try_from(index).unwrap_or(u32::MAX);
        if media == kAudio as i32 {
            self.core.set_port_active(found.input, port, state != 0);
        } else {
            self.core
                .set_event_bus_active(found.input, port, state != 0);
        }
        kResultOk
    }

    unsafe fn setActive(&self, state: u8) -> tresult {
        if state == 0 {
            self.core.note(Kind::Deactivate, 0, 0.0);
            return tresult_of(!self.core.script().refuse_deactivate);
        }
        self.core.note(Kind::Activate, 0, 0.0);
        if trigger::at_activation(self.core.trigger()) {
            // The controller has the component handler: it is told with a null message, on this thread.
            // SAFETY: the peer is null or the live connection point the host gave.
            if let Some(peer) = unsafe { ComRef::from_raw(self.peer.load(Ordering::Acquire)) } {
                // SAFETY: a null message is what the test plugin's controller reads as the trigger.
                unsafe { peer.notify(std::ptr::null_mut()) };
            }
        }
        tresult_of(!self.core.script().refuse_activate && gate::pass())
    }

    unsafe fn setState(&self, state: *mut IBStream) -> tresult {
        match self.core.trigger() {
            trigger::NO_COMPONENT_STATE => return kNotImplemented,
            trigger::REFUSE_LOAD => return kResultFalse,
            _ => {}
        }
        // SAFETY: the host passes a live stream or null.
        let restored =
            unsafe { read_all(state) }.is_some_and(|bytes| self.core.restore(&bytes).is_ok());
        if restored {
            // SAFETY: as above.
            self.core.loaded(unsafe { purpose(state) });
        }
        tresult_of(restored)
    }

    unsafe fn getState(&self, state: *mut IBStream) -> tresult {
        match self.core.trigger() {
            trigger::NO_COMPONENT_STATE => return kNotImplemented,
            trigger::REFUSE_SAVE => return kResultFalse,
            _ => {}
        }
        // SAFETY: the host passes a live stream or null.
        tresult_of(unsafe { write_all(state, &self.core.save(purpose(state))) })
    }
}

impl IAudioProcessorTrait for Component {
    unsafe fn setBusArrangements(
        &self,
        inputs: *mut SpeakerArrangement,
        num_ins: i32,
        outputs: *mut SpeakerArrangement,
        num_outs: i32,
    ) -> tresult {
        let count = |media_dir: i32| bus::count(kAudio as i32, media_dir, false) as usize;
        let (ins, outs) = (count(kInput as i32), count(1 - kInput as i32));
        let given = |ptr: *mut SpeakerArrangement, n: i32| {
            let n = usize::try_from(n).ok()?;
            // SAFETY: the host passes `n` arrangements at `ptr`; a null or empty list is not read.
            (!ptr.is_null() || n == 0).then(|| unsafe { std::slice::from_raw_parts(ptr, n) })
        };
        let (Some(inputs), Some(outputs)) = (given(inputs, num_ins), given(outputs, num_outs))
        else {
            return kInvalidArgument;
        };
        if inputs.len() != ins || outputs.len() != outs {
            return kResultFalse;
        }
        // Each bus of the lists: (is_input, index, channels asked, channels it has). A main bus takes the mono or the
        // stereo arrangement; any other only the one `getBusArrangement` answers for it now.
        let mut asked = Vec::new();
        let mut has = Vec::new();
        let mut offered = true;
        for (given, input) in [(inputs, true), (outputs, false)] {
            for (index, &arrangement) in (0..).zip(given) {
                let Some(found) = bus::nth(kAudio as i32, i32::from(!input), index, false) else {
                    return kResultFalse;
                };
                let main = !bus::is_aux_audio(found);
                offered &= if main {
                    arrangement == kMono || arrangement == kStereo
                } else {
                    arrangement == self.aux_arrangement(found)
                };
                asked.push((input, index as u32, arrangement.count_ones()));
                has.push(if main {
                    self.core.main_channels(input)
                } else {
                    self.aux_arrangement(found).count_ones()
                });
            }
        }
        tresult_of(self.core.request_layout(&asked, &has, offered))
    }

    unsafe fn getBusArrangement(
        &self,
        dir: i32,
        index: i32,
        arr: *mut SpeakerArrangement,
    ) -> tresult {
        // SAFETY: the host passes a writable arrangement or null.
        let (Some(found), Some(arr)) = (bus::nth(kAudio as i32, dir, index, false), unsafe {
            arr.as_mut()
        }) else {
            return kInvalidArgument;
        };
        *arr = if !bus::is_aux_audio(found) {
            if self.core.main_channels(found.input) == 1 {
                kMono
            } else {
                kStereo
            }
        } else {
            self.aux_arrangement(found)
        };
        kResultOk
    }

    unsafe fn canProcessSampleSize(&self, size: i32) -> tresult {
        let script = self.core.script();
        tresult_of(
            (size == kSample32 as i32 && !script.flat_hidden)
                || (size == kSample64 as i32 && !script.no_f64),
        )
    }

    unsafe fn getLatencySamples(&self) -> u32 {
        self.core.script().latency()
    }

    unsafe fn setupProcessing(&self, setup: *mut ProcessSetup) -> tresult {
        // SAFETY: the host passes a `ProcessSetup` or null.
        let Some(setup) = (unsafe { setup.as_ref() }) else {
            return kInvalidArgument;
        };
        let max = u32::try_from(setup.maxSamplesPerBlock).unwrap_or(0);
        self.core.note(Kind::Setup, max, setup.sampleRate);
        let offline = setup.processMode == kOffline as i32;
        self.core
            .note(Kind::RenderMode, 0, f64::from(u8::from(offline)));
        kResultOk
    }

    unsafe fn setProcessing(&self, state: u8) -> tresult {
        let kind = if state == 0 {
            Kind::StopProcessing
        } else {
            Kind::StartProcessing
        };
        self.core.note(kind, 0, 0.0);
        if state == 0 {
            if self.core.script().refuse_process || self.core.trigger() == trigger::REFUSE_STOP {
                return kResultFalse;
            }
            self.core.clear_audio();
        }
        kResultOk
    }

    unsafe fn process(&self, data: *mut ProcessData) -> tresult {
        // SAFETY: the host passes a `ProcessData` or null.
        let Some(data) = (unsafe { data.as_ref() }) else {
            return kInvalidArgument;
        };
        gate::at("block");
        // SAFETY: a non-null context is the host's, valid for this call.
        let steady = unsafe { data.processContext.as_ref() }
            .filter(|context| context.state & kContTimeValid as u32 != 0)
            .map_or(-1.0, |context| context.continousTimeSamples as f64);
        let frames = u32::try_from(data.numSamples).unwrap_or(0);
        self.core.note(Kind::Block, frames, steady);
        // SAFETY: a non-null context is the host's, valid for this call.
        note_context(&self.core, unsafe { data.processContext.as_ref() });
        // SAFETY: the bus lists are the host's, as many as the counts say, valid for this call.
        unsafe { self.note_buses(data) };
        let lists = !data.outputEvents.is_null() && !data.outputParameterChanges.is_null();
        self.core
            .note(Kind::OutputLists, 0, f64::from(u8::from(lists)));
        self.core.begin_block();
        // SAFETY: the change list is the host's, valid for this call, or null.
        unsafe { self.apply_changes(data.inputParameterChanges) };
        // SAFETY: the event list is the host's, valid for this call, or null.
        unsafe { self.apply_events(data.inputEvents) };
        if self.core.script().mode == Mode::Emit {
            // SAFETY: the host's lists, valid for this call.
            unsafe { emit_events(data.outputEvents, data.outputParameterChanges) };
        }
        if self.core.script().mode == Mode::Echo {
            // SAFETY: both lists are the host's, valid for this call, or null.
            unsafe { echo_notes(data.inputEvents, data.outputEvents) };
        }
        if self.core.script().emit_output {
            // SAFETY: the change list is the host's, valid for this call, or null.
            unsafe { emit(data.outputParameterChanges) };
        }
        if self.core.script().refuse_process
            || (frames == 0 && self.core.trigger() == trigger::REFUSE_FLUSH)
        {
            return kResultFalse;
        }
        // SAFETY: as above; each channel holds `numSamples` samples of the width the block names.
        unsafe { self.render(data) };
        kResultOk
    }

    unsafe fn getTailSamples(&self) -> u32 {
        let script = self.core.script();
        if script.tail == Tail::Infinite {
            kInfiniteTail
        } else {
            script.tail_frames()
        }
    }
}

/// Records the block's transport: the context's state and each field that is always valid or that the state makes
/// valid.
fn note_context(core: &Core, context: Option<&ProcessContext>) {
    let Some(c) = context else {
        core.note(Kind::Transport, 0, 0.0);
        return;
    };
    core.note(Kind::Transport, c.state, 1.0);
    let value = |field: u32, value: f64| core.note(Kind::TransportValue, field, value);
    value(field::SAMPLE_RATE, c.sampleRate);
    value(field::PROJECT_SAMPLES, c.projectTimeSamples as f64);
    let valid = |flag: u32| c.state & flag != 0;
    if valid(kContTimeValid as u32) {
        value(field::CONTINUOUS_SAMPLES, c.continousTimeSamples as f64);
    }
    if valid(kTempoValid as u32) {
        value(field::TEMPO, c.tempo);
    }
    if valid(kTimeSigValid as u32) {
        value(field::SIGNATURE_NUMERATOR, f64::from(c.timeSigNumerator));
        value(
            field::SIGNATURE_DENOMINATOR,
            f64::from(c.timeSigDenominator),
        );
    }
    if valid(kProjectTimeMusicValid as u32) {
        value(field::BEATS, c.projectTimeMusic);
    }
    if valid(kBarPositionValid as u32) {
        value(field::BAR_START, c.barPositionMusic);
    }
    if valid(kCycleValid as u32) {
        value(field::LOOP_START_BEATS, c.cycleStartMusic);
        value(field::LOOP_END_BEATS, c.cycleEndMusic);
    }
}

/// Adds each note on and off of the input an octave up: the notes of [`Mode::Echo`].
///
/// # Safety
///
/// `input` and `output` are each null or a live `IEventList`.
unsafe fn echo_notes(input: *mut IEventList, output: *mut IEventList) {
    // SAFETY: null or live per the caller.
    let lists = unsafe { (ComRef::from_raw(input), ComRef::from_raw(output)) };
    let (Some(input), Some(output)) = lists else {
        return;
    };
    // SAFETY: `input` is live.
    for index in 0..unsafe { input.getEventCount() } {
        // SAFETY: an all-zero `Event` is a value of the C struct.
        let mut event: Event = unsafe { std::mem::zeroed() };
        // SAFETY: `input` is live and `event` is writable.
        if unsafe { input.getEvent(index, &mut event) } != kResultOk {
            continue;
        }
        if event.r#type == kNoteOnEvent as u16 {
            // SAFETY: the type says which field is set.
            unsafe { event.__field0.noteOn.pitch += 12 };
        } else if event.r#type == kNoteOffEvent as u16 {
            // SAFETY: as above.
            unsafe { event.__field0.noteOff.pitch += 12 };
        } else {
            continue;
        }
        // SAFETY: `output` is live and copies the event.
        unsafe { output.addEvent(&mut event) };
    }
}

/// Writes three points of the first parameter, at offsets 0, 1 and 2.
///
/// # Safety
///
/// `changes` is null or a live `IParameterChanges`.
unsafe fn emit(changes: *mut IParameterChanges) {
    // SAFETY: null or live per the caller.
    let Some(changes) = (unsafe { ComRef::from_raw(changes) }) else {
        return;
    };
    let mut index = 0;
    // SAFETY: `changes` is live, the id and the index are valid for the call.
    let queue = unsafe { ComRef::from_raw(changes.addParameterData(&PARAMS[0].id, &mut index)) };
    let Some(queue) = queue else {
        return;
    };
    for offset in 0..3 {
        // SAFETY: `queue` is live and the index slot is writable.
        unsafe { queue.addPoint(offset, 0.5, &mut index) };
    }
}

/// The events and values of a block of [`Mode::Emit`]: notes, one named with an id of the plugin's range, a legacy
/// controller output, poly pressure, note expressions, one of a type of the plugin's own, and three SysEx messages, and the points of two parameters, one queue after the other,
/// and of one the plugin did not declare.
///
/// # Safety
///
/// `events` and `changes` are each null or the block's output list.
unsafe fn emit_events(events: *mut IEventList, changes: *mut IParameterChanges) {
    // SAFETY: null or live per the caller.
    if let Some(events) = unsafe { ComRef::from_raw(events) } {
        let push = |offset: i32, type_: u32, body: Event__type0| {
            // SAFETY: an all-zero `Event` is a value of the C struct.
            let mut event: Event = unsafe { std::mem::zeroed() };
            event.sampleOffset = offset;
            event.r#type = type_ as u16;
            event.__field0 = body;
            // SAFETY: `events` is live, and the event and what it points at are valid for the call, which copies
            // them.
            unsafe { events.addEvent(&mut event) };
        };
        let on = |pitch, velocity, id| Event__type0 {
            noteOn: NoteOnEvent {
                channel: 1,
                pitch,
                tuning: 0.0,
                velocity,
                length: 0,
                noteId: id,
            },
        };
        push(0, kNoteOnEvent as u32, on(60, 0.5, -1));
        push(0, kNoteOnEvent as u32, on(61, 0.75, -1000));
        let controller = LegacyMIDICCOutEvent {
            controlNumber: 74,
            channel: 2,
            value: 100,
            value2: 0,
        };
        push(
            1,
            kLegacyMIDICCOutEvent as u32,
            Event__type0 {
                midiCCOut: controller,
            },
        );
        let off = NoteOffEvent {
            channel: 1,
            pitch: 61,
            velocity: 0.25,
            noteId: -1000,
            tuning: 0.0,
        };
        push(2, kNoteOffEvent as u32, Event__type0 { noteOff: off });
        let pressure = PolyPressureEvent {
            channel: 1,
            pitch: 60,
            pressure: 0.5,
            noteId: -1,
        };
        push(
            2,
            kPolyPressureEvent as u32,
            Event__type0 {
                polyPressure: pressure,
            },
        );
        // Each of the header's shared types once (volume 0, pan 1, tuning 2, vibrato 3, expression 4, brightness 5),
        // and one of the plugin's own (100000).
        for (type_id, value) in [
            (0, 0.25),
            (1, 0.25),
            (2, 0.5625),
            (3, 0.25),
            (4, 0.75),
            (5, 0.5),
            (100_000, 0.5),
        ] {
            let expression = NoteExpressionValueEvent {
                typeId: type_id,
                noteId: -1000,
                value,
            };
            push(
                2,
                kNoteExpressionValueEvent as u32,
                Event__type0 {
                    noteExpressionValue: expression,
                },
            );
        }
        let sysex = |offset: i32, message: &[u8]| {
            let data = DataEvent {
                size: message.len() as u32,
                r#type: kMidiSysEx as u32,
                bytes: message.as_ptr(),
            };
            push(offset, kDataEvent as u32, Event__type0 { data });
        };
        sysex(3, &[0xF0, 0x7D, 0xF7]);
        sysex(3, &[0xF0, 0x7D, 1, 2, 3, 4, 5, 0xF7]);
        sysex(3, &[0xF0, 0x7E, 0xF7]);
    }
    // SAFETY: null or live per the caller.
    let Some(changes) = (unsafe { ComRef::from_raw(changes) }) else {
        return;
    };
    let points: [(u32, &[(i32, f64)]); 3] = [
        (GAIN, &[(0, 0.25), (1, 0.75)]),
        (TONE, &[(0, 0.5)]),
        (99, &[(3, 0.5)]),
    ];
    for (id, points) in points {
        let mut index = 0;
        // SAFETY: `changes` is live, the id and the index are valid for the call.
        let queue = unsafe { ComRef::from_raw(changes.addParameterData(&id, &mut index)) };
        let Some(queue) = queue else {
            continue;
        };
        for &(offset, value) in points {
            // SAFETY: `queue` is live and the index slot is writable.
            unsafe { queue.addPoint(offset, value, &mut index) };
        }
    }
}

/// The host's buses of one direction.
///
/// # Safety
///
/// `buses` is null or `count` buses, valid for the call.
unsafe fn buses<'a>(buses: *const AudioBusBuffers, count: i32) -> &'a [AudioBusBuffers] {
    match usize::try_from(count) {
        // SAFETY: `count` buses per the caller.
        Ok(count) if !buses.is_null() => unsafe { std::slice::from_raw_parts(buses, count) },
        _ => &[],
    }
}

/// The `c`th channel of a bus of `n` samples.
///
/// # Safety
///
/// `channels` holds more than `c` pointers, the `c`th to `n` samples, held by nothing else for the call.
unsafe fn channel<'a, S>(channels: *mut *mut S, c: usize, n: usize) -> &'a mut [S] {
    // SAFETY: per the caller.
    unsafe { std::slice::from_raw_parts_mut(*channels.add(c), n) }
}

impl Component {
    /// Records each bus's channels and each input's silence flags.
    ///
    /// # Safety
    ///
    /// `data`'s bus lists are the host's, valid for the call.
    unsafe fn note_buses(&self, data: &ProcessData) {
        // SAFETY: as many buses as the counts say.
        let (inputs, outputs) = unsafe {
            (
                buses(data.inputs, data.numInputs),
                buses(data.outputs, data.numOutputs),
            )
        };
        for (direction, list) in [(0, inputs), (1 << 16, outputs)] {
            for (index, bus) in (0..).zip(list) {
                self.core.note(
                    Kind::BusChannels,
                    direction + index,
                    f64::from(bus.numChannels),
                );
            }
        }
        for (index, bus) in (0..).zip(inputs) {
            self.core
                .note(Kind::BusSilence, index, bus.silenceFlags as f64);
        }
    }

    /// Renders the main output from the main and aux inputs, in the block's width.
    ///
    /// # Safety
    ///
    /// `data` is the host's, valid for the call, each channel `numSamples` samples of the width it names.
    unsafe fn render(&self, data: &ProcessData) {
        // SAFETY: as many buses as the counts say.
        let (inputs, outputs) = unsafe {
            (
                buses(data.inputs, data.numInputs),
                buses(data.outputs, data.numOutputs),
            )
        };
        let n = usize::try_from(data.numSamples).unwrap_or(0);
        let (Some(main), Some(out)) = (inputs.first(), outputs.first()) else {
            return;
        };
        if n == 0 {
            return;
        }
        let aux = inputs.get(1).filter(|aux| aux.numChannels > 0);
        for c in 0..usize::try_from(out.numChannels.min(main.numChannels)).unwrap_or(0) {
            // SAFETY: the host gives `channelBuffers32` or `channelBuffers64` by the block's sample size,
            // `numChannels` pointers to `numSamples` samples.
            unsafe {
                if data.symbolicSampleSize == kSample64 as i32 {
                    self.core.render::<f64>(
                        c,
                        channel(main.__field0.channelBuffers64, c, n),
                        aux.map(|aux| &*channel(aux.__field0.channelBuffers64, 0, n)),
                        channel(out.__field0.channelBuffers64, c, n),
                    );
                } else {
                    self.core.render::<f32>(
                        c,
                        channel(main.__field0.channelBuffers32, c, n),
                        aux.map(|aux| &*channel(aux.__field0.channelBuffers32, 0, n)),
                        channel(out.__field0.channelBuffers32, c, n),
                    );
                }
            }
        }
    }

    /// Applies every point of every queue in a host's change list, in the order the list gives them.
    ///
    /// # Safety
    ///
    /// `changes` is null or a live `IParameterChanges`.
    unsafe fn apply_changes(&self, changes: *mut IParameterChanges) {
        // SAFETY: null or live per the caller.
        let Some(changes) = (unsafe { ComRef::from_raw(changes) }) else {
            return;
        };
        // SAFETY: `changes` is live.
        for i in 0..unsafe { changes.getParameterCount() } {
            // SAFETY: an index below the count names a queue the list owns for this call.
            let queue = unsafe { ComRef::from_raw(changes.getParameterData(i)) };
            let Some(queue) = queue else {
                continue;
            };
            // SAFETY: `queue` is live.
            let (id, points) = unsafe { (queue.getParameterId(), queue.getPointCount()) };
            for point in 0..points {
                let (mut offset, mut value) = (0, 0.0);
                // SAFETY: `queue` is live and both slots are writable.
                if unsafe { queue.getPoint(point, &mut offset, &mut value) } == kResultOk {
                    self.core
                        .automate_normalized(id, u32::try_from(offset).unwrap_or(0), value);
                }
            }
        }
    }
}

impl Component {
    /// Takes every note on and off of a host's event list, in the order the list gives them.
    ///
    /// # Safety
    ///
    /// `events` is null or a live `IEventList`.
    unsafe fn apply_events(&self, events: *mut IEventList) {
        // SAFETY: null or live per the caller.
        let Some(events) = (unsafe { ComRef::from_raw(events) }) else {
            return;
        };
        // SAFETY: `events` is live.
        for i in 0..unsafe { events.getEventCount() } {
            // SAFETY: an all-zero `Event` is a value of the C struct.
            let mut event: Event = unsafe { std::mem::zeroed() };
            // SAFETY: `events` is live and the slot is writable.
            if unsafe { events.getEvent(i, &mut event) } != kResultOk {
                continue;
            }
            let offset = u32::try_from(event.sampleOffset).unwrap_or(u32::MAX);
            let note = |on, channel: i16, pitch: i16, id, velocity| NoteIn {
                on,
                port: u16::try_from(event.busIndex).unwrap_or(u16::MAX),
                channel: u16::try_from(channel).unwrap_or(u16::MAX),
                key: u16::try_from(pitch).unwrap_or(u16::MAX),
                id,
                velocity,
                offset,
            };
            if u32::from(event.r#type) == kNoteOnEvent as u32 {
                // SAFETY: the type names the union's member.
                let on = unsafe { event.__field0.noteOn };
                self.core.play(note(
                    true,
                    on.channel,
                    on.pitch,
                    on.noteId,
                    f64::from(on.velocity),
                ));
            } else if u32::from(event.r#type) == kNoteExpressionValueEvent as u32 {
                // SAFETY: as above.
                let value = unsafe { event.__field0.noteExpressionValue };
                let bus = u16::try_from(event.busIndex).unwrap_or(u16::MAX);
                self.core.record_note_event(
                    Kind::Expression,
                    (value.typeId, value.value),
                    (note_address(bus, 0, 0), value.noteId),
                    offset,
                );
            } else if u32::from(event.r#type) == kPolyPressureEvent as u32 {
                // SAFETY: as above.
                let pressure = unsafe { event.__field0.polyPressure };
                let address = note_address(
                    u16::try_from(event.busIndex).unwrap_or(u16::MAX),
                    u16::try_from(pressure.channel).unwrap_or(u16::MAX),
                    u16::try_from(pressure.pitch).unwrap_or(u16::MAX),
                );
                self.core.record_note_event(
                    Kind::Pressure,
                    (address, f64::from(pressure.pressure)),
                    (address, pressure.noteId),
                    offset,
                );
            } else if u32::from(event.r#type) == kDataEvent as u32 {
                // SAFETY: as above.
                let data = unsafe { event.__field0.data };
                if data.r#type == kMidiSysEx as u32 && !data.bytes.is_null() {
                    // SAFETY: the bytes are `size` long, valid for the block.
                    let bytes =
                        unsafe { std::slice::from_raw_parts(data.bytes, data.size as usize) };
                    let bus = u16::try_from(event.busIndex).unwrap_or(u16::MAX);
                    self.core.sysex(bus, bytes, offset);
                }
            } else if u32::from(event.r#type) == kNoteOffEvent as u32 {
                // SAFETY: as above.
                let off = unsafe { event.__field0.noteOff };
                self.core.play(note(
                    false,
                    off.channel,
                    off.pitch,
                    off.noteId,
                    f64::from(off.velocity),
                ));
            }
        }
    }
}

impl IConnectionPointTrait for Component {
    unsafe fn connect(&self, other: *mut IConnectionPoint) -> tresult {
        if other.is_null() {
            return kInvalidArgument;
        }
        self.core.note(Kind::Connect, 0, 0.0);
        self.peer.store(other, Ordering::Release);
        kResultOk
    }

    unsafe fn disconnect(&self, _other: *mut IConnectionPoint) -> tresult {
        self.peer.store(std::ptr::null_mut(), Ordering::Release);
        kResultOk
    }

    unsafe fn notify(&self, _message: *mut IMessage) -> tresult {
        kResultFalse
    }
}
