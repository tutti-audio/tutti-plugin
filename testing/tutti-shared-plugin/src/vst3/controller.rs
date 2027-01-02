//! The edit controller: the parameters the spec lists, their plain and string conversions, the unit tree of their
//! group paths, its MIDI controller mapping, and a state restored from the component's.

use tutti_vst3_sys::Class;
use tutti_vst3_sys::ComRef;
use tutti_vst3_sys::Steinberg::Vst::ChannelContext::{IInfoListener, IInfoListenerTrait};
use tutti_vst3_sys::Steinberg::Vst::ParameterInfo_::ParameterFlags_::{
    kCanAutomate, kIsBypass, kIsHidden, kIsList, kIsProgramChange, kIsReadOnly, kIsWrapAround,
};
use tutti_vst3_sys::Steinberg::Vst::{
    BusDirections_, IAttributeList, IAttributeListTrait, IAutomationState, IAutomationStateTrait,
    IComponentHandler, IComponentHandlerTrait, IConnectionPoint, IConnectionPointTrait,
    IEditController, IEditControllerHostEditing, IEditControllerHostEditingTrait,
    IEditControllerTrait, IMessage, IMidiMapping, IMidiMappingTrait, INoteExpressionController,
    INoteExpressionControllerTrait, IRemapParamID, IRemapParamIDTrait, IUnitInfo, IUnitInfoTrait,
    IXmlRepresentationController, IXmlRepresentationControllerTrait, MediaTypes_,
    NoteExpressionTypeInfo, ParameterInfo, ProgramListInfo, RepresentationInfo, String128, TChar,
    UnitInfo, kNoParentUnitId, kNoProgramListId, kRootUnitId,
};
use tutti_vst3_sys::Steinberg::{
    FIDString, FUnknown, IBStream, IPlugView, IPluginBaseTrait, TUID, kInvalidArgument,
    kNotImplemented, kResultFalse, kResultOk, tresult,
};

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicPtr, Ordering};

use super::run_loop::RunLoop;
use super::state::{purpose, read_all, write_all};
use super::view::{self, Window};
use super::{fill_wide, menu, notices, representation};
use crate::core::gate;
use crate::core::spec::{self, PARAMS, Param};
use crate::core::trigger::{self, Edit};
use crate::core::{Core, modal, names};
use crate::transcript::Kind;

/// The edit controller object.
pub(super) struct Controller {
    core: Arc<Core>,
    /// The view the controller made last, shared with the view so that it can ask through its frame.
    window: Arc<Window>,
    /// What the plugin registered with the host's run loop.
    run_loop: RunLoop,
    /// The host's component handler, which the host keeps alive until it sets another or null.
    handler: AtomicPtr<IComponentHandler>,
    /// Whether the MIDI mapping has changed to `spec::remapped`.
    remapped: AtomicBool,
}

impl Controller {
    pub(super) fn new() -> Controller {
        Controller {
            core: Arc::new(Core::new()),
            window: Arc::default(),
            run_loop: RunLoop::default(),
            handler: AtomicPtr::new(std::ptr::null_mut()),
            remapped: AtomicBool::new(false),
        }
    }

    /// Makes the handler's calls `told` names, on the main thread.
    fn tell(&self, told: u8) {
        if matches!(told, trigger::REMAP | trigger::REMAP_AT_ACTIVATION) {
            self.remapped.store(true, Ordering::Release);
        }
        // A window sets the controller's value and then performs the edit.
        for &edit in trigger::edits(told) {
            if let Edit::Value(id, value) = edit {
                self.core.set_normalized(id, value);
            }
        }
        let handler = self.handler.load(Ordering::Acquire);
        // SAFETY: the handler is null or the live one the host set.
        unsafe {
            notices::tell(handler, told);
            notices::edit(handler, told);
        }
        view::ask(&self.core, &self.window, told);
        // SAFETY: as above; a state is restored on the host's main thread.
        unsafe { menu::ask(&self.core, handler, told) };
        if told == trigger::EDITOR_MODAL {
            // SAFETY: the handler stays the host's for as long as the controller, whose end while the loop runs ends
            // the process.
            modal::start(move || unsafe { notices::tell(handler, trigger::DIRTY) });
        }
        self.run_loop.ask(&self.core, &self.window, handler, told);
    }

    /// A state was restored: tells what its `Script` value names.
    fn restored(&self) {
        let told = self.core.trigger();
        if !trigger::at_activation(told) {
            self.tell(told);
        }
    }
}

impl Controller {
    /// Whether the script makes `p`'s plain conversions the identity: a stepped parameter's, under bit 11.
    fn identity(&self, p: &Param) -> bool {
        p.stepped && self.core.script().identity_plain
    }
}

impl Class for Controller {
    type Interfaces = (
        IEditController,
        IEditControllerHostEditing,
        IUnitInfo,
        INoteExpressionController,
        IConnectionPoint,
        IMidiMapping,
        IInfoListener,
        IRemapParamID,
        IXmlRepresentationController,
        IAutomationState,
    );
}

fn tresult_of(ok: bool) -> tresult {
    if ok { kResultOk } else { kResultFalse }
}

/// The class the plugin says it replaces, printed as the bytes of `tutti-older-plug`: a `TUID` holds the first three
/// fields little-endian on Windows (`COM_COMPATIBLE`).
const REPLACED_CID: [u8; 16] = if cfg!(windows) {
    *b"ttut-iloder-plug"
} else {
    *b"tutti-older-plug"
};
/// The parameter of that class that `spec::GAIN` takes over from.
const REPLACED_PARAM: u32 = 900;

/// The unit of the drums, and the id of its program list.
pub(super) const DRUMS: i32 = 100;
/// The unit whose program list has two programs, or with [`trigger::PROGRAM_PARAM`] one for each step of `Mode`, and
/// the list's id.
const BANK: i32 = 101;

/// Whether `told` makes `Mode` the program change parameter of unit `Bank`.
fn has_program_param(told: u8) -> bool {
    matches!(
        told,
        trigger::PROGRAM_PARAM | trigger::HUGE_PROGRAM_LIST | trigger::PROGRAM_UNREADABLE
    )
}

/// The root, `Voices` and `Voices/Filter`, which group paths name, and two units with pitch names, as
/// `(id, parent, name)`. The last is one no host can place, its id and parent both the root's: what JUCE gives a
/// parameter group with an empty id.
const UNITS: [(i32, i32, &str); 6] = [
    (kRootUnitId, kNoParentUnitId, "Root"),
    (1, kRootUnitId, "Voices"),
    (2, 1, "Filter"),
    (DRUMS, kRootUnitId, "Drums"),
    (BANK, kRootUnitId, "Bank"),
    (kRootUnitId, kRootUnitId, "Nameless"),
];

/// The list `Voices` names, which is none of [`LISTS`].
const NO_SUCH_LIST: i32 = 999;

/// The program lists, as `(id, unit, programs)`.
const LISTS: [(i32, i32, i32); 3] = [(1, kRootUnitId, 1), (DRUMS, DRUMS, 1), (BANK, BANK, 2)];

/// The unit a parameter belongs to: the one its group path ends in.
fn unit_of(p: &Param) -> i32 {
    UNITS
        .iter()
        .find(|&&(_, _, name)| p.group.rsplit('/').next() == Some(name) && !p.group.is_empty())
        .map_or(kRootUnitId, |&(id, _, _)| id)
}

/// The step count of a stepped parameter: the number of steps between its ends.
fn step_count(p: &Param) -> i32 {
    if p.stepped { (p.max - p.min) as i32 } else { 0 }
}

impl IPluginBaseTrait for Controller {
    unsafe fn initialize(&self, context: *mut FUnknown) -> tresult {
        self.core.note(Kind::Init, 0, 0.0);
        self.run_loop.set_context(context);
        kResultOk
    }

    unsafe fn terminate(&self) -> tresult {
        self.run_loop.forget();
        self.core.terminate();
        kResultOk
    }
}

impl IEditControllerTrait for Controller {
    unsafe fn setComponentState(&self, state: *mut IBStream) -> tresult {
        // SAFETY: the host passes a live stream or null.
        let bytes = unsafe { read_all(state) };
        let restored =
            bytes.is_some_and(|b| self.core.restore_as(Kind::ComponentState, &b).is_ok());
        if restored {
            // SAFETY: as above.
            self.core.loaded(unsafe { purpose(state) });
            self.restored();
        }
        gate::at("load");
        tresult_of(restored)
    }

    unsafe fn setState(&self, state: *mut IBStream) -> tresult {
        match self.core.trigger() {
            trigger::NO_CONTROLLER_STATE => return kNotImplemented,
            trigger::REFUSE_CONTROLLER_LOAD => return kResultFalse,
            _ => {}
        }
        // SAFETY: the host passes a live stream or null.
        let bytes = unsafe { read_all(state) };
        let restored = bytes.is_some_and(|b| self.core.restore(&b).is_ok());
        if restored {
            // SAFETY: as above.
            self.core.loaded(unsafe { purpose(state) });
            self.restored();
        }
        tresult_of(restored)
    }

    unsafe fn getState(&self, state: *mut IBStream) -> tresult {
        match self.core.trigger() {
            trigger::NO_CONTROLLER_STATE => return kNotImplemented,
            trigger::REFUSE_CONTROLLER_SAVE => return kResultFalse,
            _ => {}
        }
        // SAFETY: the host passes a live stream or null.
        tresult_of(unsafe { write_all(state, &self.core.save(purpose(state))) })
    }

    unsafe fn getParameterCount(&self) -> i32 {
        PARAMS.len() as i32
    }

    unsafe fn getParameterInfo(&self, index: i32, info: *mut ParameterInfo) -> tresult {
        let found = usize::try_from(index).ok().and_then(|i| PARAMS.get(i));
        // SAFETY: the host passes a writable `ParameterInfo` or null.
        let (Some(p), Some(info)) = (found, unsafe { info.as_mut() }) else {
            return kInvalidArgument;
        };
        info.id = p.id;
        fill_wide(&mut info.title, p.name);
        fill_wide(&mut info.shortTitle, p.name);
        fill_wide(&mut info.units, "");
        info.stepCount = if p.id == spec::MODE && self.core.script().malformed_param {
            -1
        } else {
            step_count(p)
        };
        info.defaultNormalizedValue = p.default_normalized();
        info.unitId = unit_of(p);
        let manual = p.id == spec::GAIN && self.core.script().manual_gain;
        info.flags = [
            (p.automatable && !manual, kCanAutomate),
            (p.read_only, kIsReadOnly),
            (p.hidden, kIsHidden),
        ]
        .into_iter()
        .filter(|&(on, _)| on)
        .fold(0, |flags, (_, flag)| flags | flag as i32);
        if p.id == spec::MODE && self.core.trigger() == trigger::EXTRA_FLAGS {
            info.flags |= (kIsBypass | kIsList | kIsWrapAround) as i32;
        }
        if p.id == spec::MODE && has_program_param(self.core.trigger()) {
            info.flags |= kIsProgramChange as i32;
            info.unitId = BANK;
        }
        kResultOk
    }

    unsafe fn getParamStringByValue(
        &self,
        id: u32,
        normalized: f64,
        string: *mut String128,
    ) -> tresult {
        // SAFETY: the host passes a writable `String128` or null.
        let (Some(p), Some(string)) = (spec::find(id), unsafe { string.as_mut() }) else {
            return kInvalidArgument;
        };
        fill_wide(string, &format!("{:.3}", p.plain(normalized)));
        kResultOk
    }

    unsafe fn getParamValueByString(
        &self,
        id: u32,
        string: *mut TChar,
        normalized: *mut f64,
    ) -> tresult {
        // SAFETY: the host passes a writable value slot or null.
        let (Some(p), Some(out)) = (spec::find(id), unsafe { normalized.as_mut() }) else {
            return kInvalidArgument;
        };
        if string.is_null() {
            return kInvalidArgument;
        }
        // SAFETY: the host passes a NUL-terminated UTF-16 string, checked not null above.
        let text = unsafe {
            let len = (0..).take_while(|&i| *string.add(i) != 0).count();
            String::from_utf16(std::slice::from_raw_parts(string, len))
        };
        let wild = id == spec::TONE && self.core.script().wild_tone;
        match text.ok().and_then(|t| t.trim().parse::<f64>().ok()) {
            Some(plain) => {
                // Past the range, so past 1 when normalized.
                *out = if wild { 1.5 } else { p.normalize(plain) };
                kResultOk
            }
            None => kResultFalse,
        }
    }

    unsafe fn normalizedParamToPlain(&self, id: u32, normalized: f64) -> f64 {
        let wild = id == spec::TONE && normalized == 0.5 && self.core.script().wild_tone;
        spec::find(id).map_or(0.0, |p| {
            if wild {
                40_000.0
            } else if self.identity(p) {
                normalized
            } else {
                p.plain(normalized)
            }
        })
    }

    unsafe fn plainParamToNormalized(&self, id: u32, plain: f64) -> f64 {
        spec::find(id).map_or(0.0, |p| {
            if self.identity(p) {
                plain
            } else {
                p.normalize(plain)
            }
        })
    }

    unsafe fn getParamNormalized(&self, id: u32) -> f64 {
        self.core.reported_normalized(id).unwrap_or(0.0)
    }

    unsafe fn setParamNormalized(&self, id: u32, value: f64) -> tresult {
        self.core.note(Kind::ControllerSet, id, value);
        match spec::find(id) {
            None => kInvalidArgument,
            Some(p) if p.read_only => kResultFalse,
            Some(_) if self.core.trigger() == trigger::REFUSE_SET && id != spec::SCRIPT => {
                kResultFalse
            }
            Some(_)
                if self.core.trigger() == trigger::REFUSE_GAIN_SET
                    && id == spec::GAIN
                    && value > 0.5 =>
            {
                kResultFalse
            }
            Some(_) => {
                if id == spec::TONE {
                    gate::at("set");
                }
                let latency = self.core.latency();
                let before = self.core.normalized(id);
                self.core.set_normalized(id, value);
                self.core.given(id, before);
                let told = self.core.trigger();
                if self.core.latency() != latency {
                    self.tell(trigger::LATENCY);
                }
                if id == spec::MODE && matches!(told, trigger::EDIT_AT_SET | trigger::EDIT_TWICE) {
                    self.tell(told);
                }
                if self.core.trigger() == trigger::EDIT_ECHO && id != spec::SCRIPT {
                    // SAFETY: null or the live handler the host set.
                    let handler = unsafe { ComRef::from_raw(self.handler.load(Ordering::Acquire)) };
                    if let Some(handler) = handler {
                        // SAFETY: `handler` is live, and this is the main thread.
                        unsafe { handler.performEdit(id, value) };
                    }
                }
                kResultOk
            }
        }
    }

    unsafe fn setComponentHandler(&self, handler: *mut IComponentHandler) -> tresult {
        self.handler.store(handler, Ordering::Release);
        kResultOk
    }

    unsafe fn createView(&self, _name: FIDString) -> *mut IPlugView {
        if self.core.trigger() == trigger::NO_EDITOR {
            return std::ptr::null_mut();
        }
        view::create(&self.core, &self.window)
    }
}

impl IEditControllerHostEditingTrait for Controller {
    unsafe fn beginEditFromHost(&self, id: u32) -> tresult {
        self.core.note(Kind::BeginEdit, id, 0.0);
        kResultOk
    }

    unsafe fn endEditFromHost(&self, id: u32) -> tresult {
        self.core.note(Kind::EndEdit, id, 0.0);
        kResultOk
    }
}

/// The plugin takes every predefined note expression, and its list is empty: a host sends by the interface alone.
impl INoteExpressionControllerTrait for Controller {
    unsafe fn getNoteExpressionCount(&self, _bus: i32, _channel: i16) -> i32 {
        0
    }

    unsafe fn getNoteExpressionInfo(
        &self,
        _bus: i32,
        _channel: i16,
        _index: i32,
        _info: *mut NoteExpressionTypeInfo,
    ) -> tresult {
        kInvalidArgument
    }

    unsafe fn getNoteExpressionStringByValue(
        &self,
        _bus: i32,
        _channel: i16,
        _id: u32,
        _value: f64,
        _string: *mut String128,
    ) -> tresult {
        kResultFalse
    }

    unsafe fn getNoteExpressionValueByString(
        &self,
        _bus: i32,
        _channel: i16,
        _id: u32,
        _string: *const TChar,
        _value: *mut f64,
    ) -> tresult {
        kResultFalse
    }
}

impl IUnitInfoTrait for Controller {
    unsafe fn getUnitCount(&self) -> i32 {
        UNITS.len() as i32
    }

    unsafe fn getUnitInfo(&self, index: i32, info: *mut UnitInfo) -> tresult {
        let found = usize::try_from(index).ok().and_then(|i| UNITS.get(i));
        // SAFETY: the host passes a writable `UnitInfo` or null.
        let (Some(&(id, parent, name)), Some(info)) = (found, unsafe { info.as_mut() }) else {
            return kInvalidArgument;
        };
        info.id = id;
        info.parentUnitId = parent;
        fill_wide(&mut info.name, name);
        info.programListId = LISTS
            .iter()
            .find(|&&(_, unit, _)| unit == id)
            .map_or(kNoProgramListId, |&(list, _, _)| list);
        // A unit that names a list the plugin does not have, as the SDK's mda effects do.
        if name == "Voices" {
            info.programListId = NO_SUCH_LIST;
        }
        kResultOk
    }

    unsafe fn getProgramListCount(&self) -> i32 {
        LISTS.len() as i32
    }

    unsafe fn getProgramListInfo(&self, index: i32, info: *mut ProgramListInfo) -> tresult {
        let found = usize::try_from(index).ok().and_then(|i| LISTS.get(i));
        // SAFETY: the host passes a writable `ProgramListInfo` or null.
        let (Some(&(id, _, programs)), Some(info)) = (found, unsafe { info.as_mut() }) else {
            return kInvalidArgument;
        };
        info.id = id;
        fill_wide(&mut info.name, "Programs");
        let told = self.core.trigger();
        info.programCount = match PARAMS.iter().find(|p| p.id == spec::MODE) {
            Some(_) if id == BANK && told == trigger::HUGE_PROGRAM_LIST => (1 << 20) + 1,
            Some(mode) if id == BANK && has_program_param(told) => step_count(mode) + 1,
            _ => programs,
        };
        kResultOk
    }

    unsafe fn getProgramName(&self, list: i32, index: i32, name: *mut String128) -> tresult {
        let index = usize::try_from(index).ok();
        let found = index.and_then(|index| names::PROGRAM_NAMES.get(index));
        // SAFETY: the host passes a writable string or null.
        let (BANK, Some(&found), Some(name)) = (list, found, unsafe { name.as_mut() }) else {
            return kResultFalse;
        };
        fill_wide(name, found);
        kResultOk
    }

    unsafe fn getProgramInfo(
        &self,
        _list: i32,
        _index: i32,
        _attribute: *const std::ffi::c_char,
        _value: *mut String128,
    ) -> tresult {
        kResultFalse
    }

    unsafe fn hasProgramPitchNames(&self, list: i32, _index: i32) -> tresult {
        tresult_of(LISTS.iter().any(|&(id, _, _)| id == list))
    }

    unsafe fn getProgramPitchName(
        &self,
        list: i32,
        index: i32,
        pitch: i16,
        name: *mut String128,
    ) -> tresult {
        let found = match (list, pitch) {
            (1, names::MIDDLE) => "Middle",
            (DRUMS, names::KICK) => names::kick(self.core.trigger()),
            (DRUMS, names::SNARE) => "Snare",
            (BANK, names::TOM) => {
                let program = usize::try_from(index).ok();
                match program.and_then(|i| names::TOMS.get(i)) {
                    Some(&name) => name,
                    None => return kResultFalse,
                }
            }
            _ => return kResultFalse,
        };
        // SAFETY: the host passes a writable string or null.
        let Some(name) = (unsafe { name.as_mut() }) else {
            return kInvalidArgument;
        };
        fill_wide(name, found);
        kResultOk
    }

    unsafe fn getSelectedUnit(&self) -> i32 {
        kRootUnitId
    }

    unsafe fn selectUnit(&self, _unit: i32) -> tresult {
        kResultFalse
    }

    unsafe fn getUnitByBus(
        &self,
        media: i32,
        dir: i32,
        bus: i32,
        channel: i32,
        unit: *mut i32,
    ) -> tresult {
        let drums = if self.core.trigger() == trigger::BUS_UNITS {
            11
        } else {
            9
        };
        if media != MediaTypes_::kEvent as i32 || dir != BusDirections_::kInput as i32 || bus != 0 {
            return kResultFalse;
        }
        let found = match channel {
            channel if channel == drums => DRUMS,
            10 => BANK,
            _ => return kResultFalse,
        };
        // SAFETY: the host passes a writable id or null.
        let Some(unit) = (unsafe { unit.as_mut() }) else {
            return kInvalidArgument;
        };
        *unit = found;
        kResultOk
    }

    unsafe fn setUnitProgramData(&self, _list: i32, _index: i32, _data: *mut IBStream) -> tresult {
        kResultFalse
    }
}

impl IInfoListenerTrait for Controller {
    unsafe fn setChannelContextInfos(&self, list: *mut IAttributeList) -> tresult {
        // SAFETY: the host passes a live list for the length of the call, or null.
        let Some(list) = (unsafe { ComRef::from_raw(list) }) else {
            return kInvalidArgument;
        };
        let mut flags = 0;
        let mut name = [0; 128];
        // SAFETY: the keys of `ivstchannelcontextinfo.h`, and a buffer of the size given in bytes.
        let named = unsafe {
            list.getString(
                c"channel name".as_ptr(),
                name.as_mut_ptr(),
                size_of_val(&name) as u32,
            )
        };
        let name = if named == kResultOk {
            flags |= 0b01;
            let len = name.iter().take_while(|&&unit| unit != 0).count();
            String::from_utf16_lossy(&name[..len])
        } else {
            String::new()
        };
        let mut color = 0;
        // SAFETY: a writable value.
        if unsafe { list.getInt(c"channel color".as_ptr(), &mut color) } == kResultOk {
            flags |= 0b10;
        } else {
            color = 0;
        }
        self.core.track(flags, name.as_bytes(), color as u32, 0.0);
        if self.core.trigger() == trigger::EDIT_AT_TRACK {
            // Time for the host to ask for more before it hears of the edit.
            std::thread::sleep(std::time::Duration::from_millis(20));
            self.core.set_normalized(spec::GAIN, 0.125);
            // SAFETY: the handler is null or the live one the host set, and this is its main thread.
            unsafe { notices::edit(self.handler.load(Ordering::Acquire), trigger::EDIT_LONE) };
        }
        if matches!(
            self.core.trigger(),
            trigger::VALUES_AT_TRACK | trigger::EDIT_THEN_VALUES
        ) {
            self.core.set_normalized(spec::GAIN, 0.25);
            // SAFETY: the handler is null or the live one the host set, and this is its main thread.
            unsafe { notices::tell(self.handler.load(Ordering::Acquire), trigger::VALUES) };
        }
        if self.core.trigger() == trigger::OWN_GAIN {
            self.core.set_normalized(spec::GAIN, trigger::OWN_GAIN_AT);
        }
        if matches!(self.core.trigger(), trigger::STALE_GAIN | trigger::OWN_GAIN) {
            // SAFETY: the handler is null or the live one the host set, and this is its main thread.
            unsafe { notices::tell(self.handler.load(Ordering::Acquire), trigger::VALUES) };
        }
        gate::at("track");
        kResultOk
    }
}

impl IXmlRepresentationControllerTrait for Controller {
    unsafe fn getXmlRepresentationStream(
        &self,
        info: *mut RepresentationInfo,
        stream: *mut IBStream,
    ) -> tresult {
        // SAFETY: the host passes a live struct or null.
        let Some(info) = (unsafe { info.as_ref() }) else {
            return kInvalidArgument;
        };
        let told = self.core.trigger();
        match representation::xml(info, told) {
            // SAFETY: the host passes a live stream or null.
            Some(xml) => tresult_of(unsafe { write_all(stream, xml.as_bytes()) }),
            None if told == trigger::NO_CONTROL_PAGES => kNotImplemented,
            None => kResultFalse,
        }
    }
}

impl IAutomationStateTrait for Controller {
    unsafe fn setAutomationState(&self, state: i32) -> tresult {
        self.core.note(Kind::Automation, u32::MAX, f64::from(state));
        tresult_of(self.core.trigger() != trigger::REFUSE_AUTOMATION)
    }
}

impl IRemapParamIDTrait for Controller {
    unsafe fn getCompatibleParamID(
        &self,
        replaced: *const TUID,
        old: u32,
        new: *mut u32,
    ) -> tresult {
        // SAFETY: the host passes an id of sixteen bytes and a writable slot, or null.
        let (Some(replaced), Some(new)) = (unsafe { replaced.as_ref() }, unsafe { new.as_mut() })
        else {
            return kInvalidArgument;
        };
        if replaced.map(|byte| byte as u8) == REPLACED_CID && old == REPLACED_PARAM {
            *new = spec::GAIN;
            kResultOk
        } else {
            kResultFalse
        }
    }
}

impl IMidiMappingTrait for Controller {
    unsafe fn getMidiControllerAssignment(
        &self,
        bus: i32,
        channel: i16,
        controller: i16,
        id: *mut u32,
    ) -> tresult {
        // SAFETY: the host passes a writable id slot or null.
        let Some(id) = (unsafe { id.as_mut() }) else {
            return kInvalidArgument;
        };
        let mapped = if self.remapped.load(Ordering::Acquire) {
            spec::remapped
        } else {
            spec::mapped
        };
        match mapped(bus, channel, controller) {
            Some(found) => {
                *id = found;
                kResultOk
            }
            None => kResultFalse,
        }
    }
}

impl IConnectionPointTrait for Controller {
    unsafe fn connect(&self, other: *mut IConnectionPoint) -> tresult {
        if other.is_null() {
            return kInvalidArgument;
        }
        self.core.note(Kind::Connect, 0, 0.0);
        kResultOk
    }

    unsafe fn disconnect(&self, _other: *mut IConnectionPoint) -> tresult {
        kResultOk
    }

    unsafe fn notify(&self, message: *mut IMessage) -> tresult {
        // A null message is the component saying it was activated.
        if message.is_null() {
            self.tell(self.core.trigger());
            return kResultOk;
        }
        kResultFalse
    }
}
