//! The unit: the `AUAudioUnit` subclass, its registration and what it tells its host.

use std::cell::{Cell, OnceCell, RefCell};
use std::ptr::{self, NonNull};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, Once};

use block2::{DynBlock, RcBlock};
use objc2::rc::{Allocated, Retained, Weak};
use objc2::runtime::{AnyObject, Bool};
use objc2::{AllocAnyThread, ClassType, DefinedClass, MainThreadMarker, define_class, msg_send};
use objc2_audio_toolbox::{
    AUAudioUnit, AUAudioUnitBusArray, AUAudioUnitPreset, AUParameterAutomationEventType as Event,
    AUParameterTree, AudioComponentDescription, AudioComponentInstantiationOptions,
    kAudioComponentInstanceInvalidationNotification, kAudioUnitErr_FailedInitialization,
    kAudioUnitErr_FormatNotSupported, kAudioUnitErr_InvalidElement,
};
use objc2_core_midi::{MIDIEventList, MIDIProtocolID};
use objc2_foundation::{
    NSArray, NSCopying, NSError, NSInteger, NSNotificationCenter, NSNumber, NSSize, NSString,
    NSTimeInterval, ns_string,
};

use super::bus::{self, Aux};
use super::delivery;
use super::midi;
use super::params::{self, Declared};
use super::render::{self, HostBlocks, InternalRender, Shared};
use super::state::{self, Dictionary};
use super::view::{self, Completion};
use crate::core::spec::{self, PARAMS};
use crate::core::trigger::{self, Edit};
use crate::core::{Core, editor};
use crate::transcript::{Kind, Saved};

/// The type, subtype and manufacturer codes of the unit.
const KIND: [u8; 4] = *b"aumf";
const SUBTYPE: [u8; 4] = *b"shrd";
const MANUFACTURER: [u8; 4] = *b"Ttti";
/// The `Gain` of the factory preset, normalized.
const PRESET_GAIN: f64 = 0.625;

/// Registers the unit in this process, once.
pub fn register_au() {
    static REGISTERED: Once = Once::new();
    REGISTERED.call_once(|| {
        let description = AudioComponentDescription {
            componentType: u32::from_be_bytes(KIND),
            componentSubType: u32::from_be_bytes(SUBTYPE),
            componentManufacturer: u32::from_be_bytes(MANUFACTURER),
            componentFlags: 0,
            componentFlagsMask: 0,
        };
        // SAFETY: the class is a subclass of `AUAudioUnit`.
        unsafe {
            AUAudioUnit::registerSubclass_asComponentDescription_name_version(
                SharedUnit::class(),
                description,
                ns_string!("Tutti: Tutti Shared"),
                1,
            );
        }
    });
}

/// Answers a call with an error of `code`.
fn refuse_with(error: *mut *mut NSError, code: i32) {
    if !error.is_null() {
        // SAFETY: a new error with the code of the failure.
        let refused = unsafe {
            NSError::errorWithDomain_code_userInfo(
                ns_string!("NSOSStatusErrorDomain"),
                code as isize,
                None,
            )
        };
        // SAFETY: the caller's place for an autoreleased error.
        unsafe { *error = Retained::autorelease_ptr(refused) };
    }
}

/// Answers that a format is not taken.
pub(super) fn refuse(error: *mut *mut NSError) {
    refuse_with(error, kAudioUnitErr_FormatNotSupported);
}

pub(super) struct Ivars {
    shared: Arc<Shared>,
    inputs: OnceCell<Retained<AUAudioUnitBusArray>>,
    outputs: OnceCell<Retained<AUAudioUnitBusArray>>,
    render: OnceCell<RcBlock<InternalRender>>,
    schedule_midi: OnceCell<RcBlock<midi::Output>>,
    declared: Cell<Declared>,
    allocated: Cell<bool>,
    preset: RefCell<Option<Retained<AUAudioUnitPreset>>>,
    context_name: RefCell<Option<Retained<NSString>>>,
    /// The controller of the view made last, which the host keeps: a view the unit kept would outlive the editor.
    controller: RefCell<Option<Weak<objc2_app_kit::NSViewController>>>,
}

impl Drop for Ivars {
    fn drop(&mut self) {
        self.shared.core.terminate();
    }
}

thread_local! {
    /// The unit made last on this thread, for a loop of the editor's own.
    static LAST: RefCell<Option<Weak<SharedUnit>>> = const { RefCell::new(None) };
}

define_class!(
    // SAFETY: `AUAudioUnit` is made to be subclassed, and `SharedUnit` has no `Drop` of its own.
    #[unsafe(super(AUAudioUnit))]
    #[name = "TuttiSharedUnit"]
    #[ivars = Ivars]
    pub(super) struct SharedUnit;

    impl SharedUnit {
        #[unsafe(method_id(initWithComponentDescription:options:error:))]
        fn init(
            this: Allocated<Self>,
            description: AudioComponentDescription,
            options: AudioComponentInstantiationOptions,
            error: *mut *mut NSError,
        ) -> Option<Retained<Self>> {
            Self::new(this, description, options, error)
        }

        #[unsafe(method_id(inputBusses))]
        fn input_buses(&self) -> Option<Retained<AUAudioUnitBusArray>> {
            self.ivars().inputs.get().cloned()
        }

        #[unsafe(method_id(outputBusses))]
        fn output_buses(&self) -> Option<Retained<AUAudioUnitBusArray>> {
            self.ivars().outputs.get().cloned()
        }

        #[unsafe(method(internalRenderBlock))]
        fn internal_render_block(&self) -> *mut DynBlock<InternalRender> {
            self.ivars().render.get().map_or(ptr::null_mut(), RcBlock::as_ptr)
        }

        #[unsafe(method(latency))]
        fn latency(&self) -> NSTimeInterval {
            f64::from(self.core().script().latency()) / self.rate()
        }

        #[unsafe(method(tailTime))]
        fn tail_time(&self) -> NSTimeInterval {
            let frames = self.core().script().tail_frames();
            if frames == i32::MAX as u32 {
                f64::INFINITY
            } else {
                f64::from(frames) / self.rate()
            }
        }

        #[unsafe(method(virtualMIDICableCount))]
        fn cable_count(&self) -> NSInteger {
            if self.core().trigger() == trigger::REFUSE_CABLE { 2 } else { 1 }
        }

        /// Takes the messages on the first cable alone.
        #[unsafe(method(scheduleMIDIEventListBlock))]
        fn schedule_midi(&self) -> *mut DynBlock<midi::Output> {
            let block = self.ivars().schedule_midi.get_or_init(|| {
                // SAFETY: the superclass's property, a block of this type.
                let schedule = unsafe {
                    let block: *mut DynBlock<midi::Output> =
                        msg_send![super(self), scheduleMIDIEventListBlock];
                    RcBlock::copy(block).expect("a unit that takes MIDI")
                };
                RcBlock::new(move |time: i64, cable: u8, events: NonNull<MIDIEventList>| {
                    if cable > 0 {
                        return kAudioUnitErr_InvalidElement;
                    }
                    schedule.call((time, cable, events))
                })
            });
            RcBlock::as_ptr(block)
        }

        #[unsafe(method(setShouldBypassEffect:))]
        fn set_should_bypass_effect(&self, bypass: Bool) {
            if self.core().trigger() != trigger::NO_BYPASS {
                // SAFETY: the superclass's own method.
                unsafe { msg_send![super(self), setShouldBypassEffect: bypass] }
            }
        }

        #[unsafe(method_id(MIDIOutputNames))]
        fn midi_output_names(&self) -> Retained<NSArray<NSString>> {
            NSArray::from_slice(&[ns_string!("Notes out")])
        }

        #[unsafe(method(AudioUnitMIDIProtocol))]
        fn midi_protocol(&self) -> MIDIProtocolID {
            MIDIProtocolID::Protocol_2_0
        }

        #[unsafe(method(shouldChangeToFormat:forBus:))]
        fn should_change(&self, _format: &AnyObject, _bus: &AnyObject) -> Bool {
            Bool::YES
        }

        #[unsafe(method(setRenderingOffline:))]
        fn set_rendering_offline(&self, offline: Bool) {
            self.core()
                .note(Kind::RenderMode, 0, f64::from(u8::from(offline.as_bool())));
            // SAFETY: the superclass's own method.
            unsafe { msg_send![super(self), setRenderingOffline: offline] }
        }

        #[unsafe(method(allocateRenderResourcesAndReturnError:))]
        fn allocate(&self, error: *mut *mut NSError) -> Bool {
            let core = self.core();
            // SAFETY: a property read.
            let max = unsafe { self.maximumFramesToRender() };
            core.note(Kind::Activate, max, self.rate());
            let told = core.trigger();
            if told == trigger::AT_ACTIVATION || told == trigger::EDIT_AT_ACTIVATION {
                self.tell(told);
            }
            if core.script().refuse_activate {
                refuse_with(error, kAudioUnitErr_FailedInitialization);
                return Bool::NO;
            }
            // SAFETY: the superclass's own method, with the caller's error.
            let done: Bool = unsafe { msg_send![super(self), allocateRenderResourcesAndReturnError: error] };
            if done.as_bool() {
                self.take_host_blocks();
                self.ivars().allocated.set(true);
            }
            done
        }

        #[unsafe(method(deallocateRenderResources))]
        fn deallocate(&self) {
            if self.ivars().allocated.replace(false) {
                self.core().note(Kind::Deactivate, 0, 0.0);
                *self.ivars().shared.host() = HostBlocks::default();
            }
            // SAFETY: the superclass's own method.
            unsafe { msg_send![super(self), deallocateRenderResources] }
        }

        #[unsafe(method(reset))]
        fn reset(&self) {
            self.core().note(Kind::Reset, 0, 0.0);
            self.core().clear_audio();
            // SAFETY: the superclass's own method.
            unsafe { msg_send![super(self), reset] }
        }

        #[unsafe(method_id(fullState))]
        fn full_state(&self) -> Option<Retained<Dictionary>> {
            self.save(Saved::PRESET)
        }

        #[unsafe(method_id(fullStateForDocument))]
        fn full_state_for_document(&self) -> Option<Retained<Dictionary>> {
            self.save(Saved::PROJECT)
        }

        #[unsafe(method(setFullState:))]
        fn set_full_state(&self, state: Option<&Dictionary>) {
            self.load(state, Saved::PRESET);
        }

        #[unsafe(method(setFullStateForDocument:))]
        fn set_full_state_for_document(&self, state: Option<&Dictionary>) {
            self.load(state, Saved::PROJECT);
        }

        #[unsafe(method_id(factoryPresets))]
        fn factory_presets(&self) -> Option<Retained<NSArray<AUAudioUnitPreset>>> {
            Some(NSArray::from_retained_slice(&[preset(0, "Quarter")]))
        }

        #[unsafe(method_id(currentPreset))]
        fn current_preset(&self) -> Option<Retained<AUAudioUnitPreset>> {
            self.ivars().preset.borrow().clone()
        }

        #[unsafe(method(setCurrentPreset:))]
        fn set_current_preset(&self, preset: Option<&AUAudioUnitPreset>) {
            // SAFETY: a property read.
            if preset.is_some_and(|preset| unsafe { preset.number() } == 0) {
                self.core().set_normalized(spec::GAIN, PRESET_GAIN);
                self.publish();
                *self.ivars().preset.borrow_mut() = Some(crate::au::unit::preset(0, "Quarter"));
            }
        }

        /// `Tone` and `Gain`, after an address that is no parameter's.
        #[unsafe(method_id(parametersForOverviewWithCount:))]
        fn overview(&self, count: NSInteger) -> Retained<NSArray<NSNumber>> {
            let has = self.core().trigger() != trigger::NO_CONTROL_PAGES;
            let count = if has { usize::try_from(count).unwrap_or(0) } else { 0 };
            let addresses: Vec<_> = [999, u64::from(spec::TONE), u64::from(spec::GAIN)]
                .into_iter()
                .take(count)
                .map(NSNumber::new_u64)
                .collect();
            NSArray::from_retained_slice(&addresses)
        }

        #[unsafe(method_id(contextName))]
        fn context_name(&self) -> Option<Retained<NSString>> {
            self.ivars().context_name.borrow().clone()
        }

        #[unsafe(method(setContextName:))]
        fn set_context_name(&self, name: Option<&NSString>) {
            *self.ivars().context_name.borrow_mut() = name.map(NSString::copy);
            let text = name.map(ToString::to_string);
            let bytes = text.as_deref().map_or(&[][..], str::as_bytes);
            // The one flag is that of a name, as CLAP's `HAS_TRACK_NAME`.
            self.core().track(u32::from(text.is_some()), bytes, 0, 0.0);
            if self.core().trigger() == trigger::VALUES_AT_TRACK {
                self.core().set_normalized(spec::GAIN, 0.25);
                self.announce("allParameterValues");
            }
        }

        #[unsafe(method(providesUserInterface))]
        fn provides_user_interface(&self) -> bool {
            self.core().trigger() != trigger::NO_EDITOR
        }

        #[unsafe(method(requestViewControllerWithCompletionHandler:))]
        fn request_view_controller(&self, completion: &Completion) {
            let main = MainThreadMarker::new().expect("a view is asked for on the main thread");
            let controller = view::controller(&self.ivars().shared, main);
            completion.call((Retained::as_ptr(&controller).cast_mut(),));
            *self.ivars().controller.borrow_mut() = Some(Weak::from_retained(&controller));
        }
    }
);

/// A factory preset.
pub(super) fn preset(number: isize, name: &str) -> Retained<AUAudioUnitPreset> {
    // SAFETY: a plain object and its two properties.
    unsafe {
        let preset: Retained<AUAudioUnitPreset> = msg_send![AUAudioUnitPreset::alloc(), init];
        preset.setNumber(number);
        preset.setName(&NSString::from_str(name));
        preset
    }
}

/// Says that every value changed, of the unit made last on this thread.
pub(super) fn all_values_changed() {
    if let Some(unit) = LAST.with_borrow(|last| last.as_ref().and_then(Weak::load)) {
        unit.announce("allParameterValues");
    }
}

impl SharedUnit {
    fn new(
        this: Allocated<Self>,
        description: AudioComponentDescription,
        options: AudioComponentInstantiationOptions,
        error: *mut *mut NSError,
    ) -> Option<Retained<Self>> {
        let shared = Arc::new(Shared {
            core: Core::new(),
            host: Mutex::new(HostBlocks::default()),
            input_channels: [AtomicU32::new(2), AtomicU32::new(1)],
            invalidated: AtomicBool::new(false),
            publishing: AtomicBool::new(false),
        });
        let this = this.set_ivars(Ivars {
            shared: Arc::clone(&shared),
            inputs: OnceCell::new(),
            outputs: OnceCell::new(),
            render: OnceCell::from(render::block(Arc::clone(&shared))),
            schedule_midi: OnceCell::new(),
            declared: Cell::default(),
            allocated: Cell::new(false),
            preset: RefCell::new(None),
            context_name: RefCell::new(None),
            controller: RefCell::new(None),
        });
        // SAFETY: the designated initialiser of the superclass.
        let this: Option<Retained<Self>> = unsafe {
            msg_send![super(this), initWithComponentDescription: description, options: options, error: error]
        };
        let this = this?;
        let ivars = this.ivars();
        let _ = ivars.inputs.set(bus::buses(&this, &shared, true));
        let _ = ivars.outputs.set(bus::buses(&this, &shared, false));
        let tree = this.tree(&shared, ivars.declared.get());
        // SAFETY: the unit's own tree, made on the thread that makes the unit.
        unsafe { this.setParameterTree(Some(&tree)) };
        LAST.set(Some(Weak::from_retained(&this)));
        shared.core.note(Kind::Init, 0, 0.0);
        Some(this)
    }

    fn core(&self) -> &Core {
        &self.ivars().shared.core
    }

    /// The rate of the output bus.
    fn rate(&self) -> f64 {
        self.ivars().outputs.get().map_or(44_100.0, |buses| {
            // SAFETY: the unit has one output bus.
            unsafe { bus::format_of(&buses.objectAtIndexedSubscript(0)).sampleRate() }
        })
    }

    fn take_host_blocks(&self) {
        let shared = &self.ivars().shared;
        if let Some(inputs) = self.ivars().inputs.get() {
            for (index, channels) in shared.input_channels.iter().enumerate() {
                // SAFETY: the unit has two input buses.
                let bus = unsafe { inputs.objectAtIndexedSubscript(index) };
                let format = bus::format_of(&bus);
                // SAFETY: a property read.
                channels.store(unsafe { format.channelCount() }, Ordering::Relaxed);
            }
        }
        // SAFETY: the host's blocks, which are null or of these types.
        unsafe {
            let midi: *mut DynBlock<super::midi::Output> =
                msg_send![self, MIDIOutputEventListBlock];
            let context: *mut DynBlock<render::Context> = msg_send![self, musicalContextBlock];
            let transport: *mut DynBlock<render::Transport> = msg_send![self, transportStateBlock];
            *shared.host() = HostBlocks {
                midi: RcBlock::copy(midi),
                context: RcBlock::copy(context),
                transport: RcBlock::copy(transport),
            };
        }
    }

    fn save(&self, saved_for: u32) -> Option<Retained<Dictionary>> {
        if self.core().trigger() == trigger::REFUSE_SAVE {
            return None;
        }
        Some(state::dictionary(&self.core().save(saved_for)))
    }

    fn load(&self, state: Option<&Dictionary>, loaded_for: u32) {
        let core = self.core();
        let Some(blob) = state.and_then(state::blob) else {
            return;
        };
        if core.restore(&blob).is_err() {
            return;
        }
        core.loaded(loaded_for);
        self.publish();
        let declared = Declared::of(&self.ivars().shared);
        if self.ivars().declared.replace(declared) != declared {
            let tree = self.tree(&self.ivars().shared, declared);
            // SAFETY: the unit's own tree, on the main thread.
            unsafe { self.setParameterTree(Some(&tree)) };
        }
        if core.script().odd_aux {
            self.set_aux(Aux::Discrete);
        }
        let told = core.trigger();
        if !trigger::at_activation(told) {
            self.tell(told);
        }
    }

    fn set_aux(&self, aux: Aux) {
        if let Some(inputs) = self.ivars().inputs.get() {
            // SAFETY: the unit has two input buses.
            let bus = unsafe { inputs.objectAtIndexedSubscript(1) };
            bus::set_aux(&bus, aux);
        }
    }

    /// The unit's parameters, whose `Script` tells the host what it names as it is set.
    fn tree(&self, shared: &Arc<Shared>, declared: Declared) -> Retained<AUParameterTree> {
        let unit = Weak::new(self);
        params::tree(shared, declared, move || {
            if let Some(unit) = unit.load() {
                let told = unit.core().trigger();
                if !trigger::at_activation(told) || told == trigger::EDIT_AT_SET {
                    unit.tell(told);
                }
            }
        })
    }

    /// Sets the values the unit has on its parameters, as a unit does that changes them by itself.
    fn publish(&self) {
        // SAFETY: the unit's own tree, on the main thread.
        if let Some(tree) = unsafe { self.parameterTree() } {
            delivery::delivered(&tree, || {
                params::publish(&tree, &self.ivars().shared, delivery::stamp);
            });
        }
    }

    /// Says that `property` changed.
    fn announce(&self, property: &str) {
        if property == "allParameterValues" {
            self.publish();
        }
        let property = NSString::from_str(property);
        // SAFETY: the calls that say that a property changes.
        unsafe {
            let _: () = msg_send![self, willChangeValueForKey: &*property];
            let _: () = msg_send![self, didChangeValueForKey: &*property];
        }
    }

    fn invalidate(&self) {
        let object: &AnyObject = self.as_ref();
        // SAFETY: the system's name is a Core Foundation string, which is a Foundation string as it is.
        unsafe {
            let name = ptr::from_ref(kAudioComponentInstanceInvalidationNotification).cast();
            NSNotificationCenter::defaultCenter().postNotificationName_object(&*name, Some(object));
        }
    }

    /// Tells the host what `told` names.
    fn tell(&self, told: u8) {
        match told {
            trigger::LATENCY => self.announce("latency"),
            trigger::TAIL => self.announce("tailTime"),
            trigger::AUDIO_PORTS => self.announce("outputBusses"),
            trigger::RELOAD => self.invalidate(),
            trigger::INVALIDATE => self
                .ivars()
                .shared
                .invalidated
                .store(true, Ordering::Release),
            trigger::VALUES | trigger::AT_ACTIVATION => self.announce("allParameterValues"),
            trigger::INFO | trigger::ALL_PARAMS => self.announce("parameterTree"),
            trigger::TWICE => {
                self.announce("allParameterValues");
                self.announce("allParameterValues");
            }
            trigger::EVERYTHING => {
                for told in trigger::EVERY {
                    self.tell(told);
                }
            }
            trigger::MISUSE => {
                let unit = ptr::from_ref(self) as usize;
                let _ = std::thread::spawn(move || {
                    // SAFETY: the unit outlives this thread, which is joined below, and the main thread waits for it
                    // and touches the unit no more meanwhile.
                    unsafe { &*(unit as *const Self) }.announce("latency");
                })
                .join();
            }
            trigger::SURROUND_AUX => self.set_aux(Aux::Surround),
            trigger::AMBISONIC_AUX => self.set_aux(Aux::Ambisonic),
            trigger::EDITOR_RESIZE => self.resize_view(editor::ASKED),
            trigger::EDITOR_OVERFLOW => self.resize_view((1 << 31, 300)),
            _ => {
                // SAFETY: the unit's own tree, on the main thread.
                if let Some(tree) = unsafe { self.parameterTree() } {
                    delivery::delivered(&tree, || {
                        for &edit in trigger::edits(told) {
                            self.edit(edit);
                        }
                    });
                }
            }
        }
    }

    fn resize_view(&self, (width, height): (u32, u32)) {
        self.core().set_editor_size((width, height));
        if let Some(controller) = self
            .ivars()
            .controller
            .borrow()
            .as_ref()
            .and_then(Weak::load)
        {
            let size = NSSize::new(f64::from(width), f64::from(height));
            controller.setPreferredContentSize(size);
        }
    }

    /// One edit, as a control of the unit's view makes it. A value is linear in the declared range.
    fn edit(&self, edit: Edit) {
        let (id, event, normalized) = match edit {
            Edit::Begin(id) => (id, Event::Touch, None),
            Edit::End(id) => (id, Event::Release, None),
            Edit::Value(id, value) => (id, Event::Value, Some(value)),
            Edit::StartGroup | Edit::FinishGroup | Edit::OpenEditor => return,
        };
        // A read-only parameter is a meter, which answers with what the unit measures.
        if let Some(n) = normalized {
            self.core().set_reading(id, n);
        }
        // SAFETY: property reads and writes on the unit's own tree, on the main thread.
        unsafe {
            let parameter = self
                .parameterTree()
                .and_then(|tree| tree.parameterWithAddress(u64::from(id)));
            let Some(parameter) = parameter else {
                return;
            };
            let value = match (normalized, PARAMS.get(id as usize)) {
                (Some(n), Some(p)) => (p.min + n * (p.max - p.min)) as f32,
                _ => parameter.value(),
            };
            parameter.setValue_originator_atHostTime_eventType(
                value,
                ptr::null_mut(),
                delivery::stamp(),
                event,
            );
        }
    }
}
