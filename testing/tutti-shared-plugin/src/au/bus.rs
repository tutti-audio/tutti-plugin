//! The buses, which record what the host asks of them.

use std::sync::Arc;

use objc2::rc::Retained;
use objc2::runtime::Bool;
use objc2::{AllocAnyThread, ClassType, DefinedClass, define_class, msg_send};
use objc2_audio_toolbox::{AUAudioUnit, AUAudioUnitBus, AUAudioUnitBusArray, AUAudioUnitBusType};
use objc2_avf_audio::{AVAudioChannelLayout, AVAudioFormat};
use objc2_foundation::{NSArray, NSError, NSString};

use super::render::Shared;

/// The rate a bus has until the host gives it another.
const RATE: f64 = 44_100.0;
/// `kAudioChannelLayoutTag_MPEG_5_1_A`: L R C LFE Ls Rs.
const SURROUND_5_1: u32 = (121 << 16) | 6;
/// `kAudioChannelLayoutTag_HOA_ACN_SN3D`, of 4 channels: first-order ambiX.
const AMBIX_FIRST_ORDER: u32 = (190 << 16) | 4;
/// `kAudioChannelLayoutTag_DiscreteInOrder`, of 3 channels.
const DISCRETE_3: u32 = (147 << 16) | 3;

pub(super) struct Ivars {
    shared: Arc<Shared>,
    is_input: bool,
    port: u32,
}

define_class!(
    // SAFETY: `AUAudioUnitBus` is made to be subclassed, and `SharedBus` has no `Drop`.
    #[unsafe(super(AUAudioUnitBus))]
    #[name = "TuttiSharedBus"]
    #[ivars = Ivars]
    pub(super) struct SharedBus;

    impl SharedBus {
        #[unsafe(method(setEnabled:))]
        fn set_enabled(&self, enabled: bool) {
            let ivars = self.ivars();
            ivars
                .shared
                .core
                .set_port_active(ivars.is_input, ivars.port, enabled);
            // SAFETY: the superclass's own method.
            unsafe { msg_send![super(self), setEnabled: enabled] }
        }

        /// A change of channels is asked of the plugin; a change of rate alone is not.
        #[unsafe(method(setFormat:error:))]
        fn set_format(&self, format: &AVAudioFormat, error: *mut *mut NSError) -> Bool {
            let ivars = self.ivars();
            // SAFETY: a property read. The initialiser of the superclass sets the format through this method, before
            // there is one.
            let current: Option<Retained<AVAudioFormat>> = unsafe { msg_send![self, format] };
            if let Some(current) = current {
                // SAFETY: property reads.
                let (asked, has) = unsafe { (format.channelCount(), current.channelCount()) };
                if asked != has {
                    let core = &ivars.shared.core;
                    let before = core.main_channels(ivars.is_input);
                    if !core.request_layout(&[(ivars.is_input, ivars.port, asked)], &[has], true) {
                        super::unit::refuse(error);
                        return Bool::NO;
                    }
                    // The script can say yes and change nothing.
                    if ivars.port == 0 && core.main_channels(ivars.is_input) == before {
                        return Bool::YES;
                    }
                }
            }
            // SAFETY: the superclass's own method, with the caller's error.
            unsafe { msg_send![super(self), setFormat: format, error: error] }
        }
    }
);

/// The format a bus has.
pub(super) fn format_of(bus: &AUAudioUnitBus) -> Retained<AVAudioFormat> {
    // SAFETY: `-[AUAudioUnitBus format]` takes nothing and gives an `AVAudioFormat`, never null.
    unsafe { msg_send![bus, format] }
}

fn format(channels: u32, layout: Option<u32>) -> Retained<AVAudioFormat> {
    // SAFETY: a standard format of up to two channels exists, and a layout of a known tag makes one of its channels.
    unsafe {
        match layout {
            Some(tag) => {
                let layout =
                    AVAudioChannelLayout::initWithLayoutTag(AVAudioChannelLayout::alloc(), tag)
                        .expect("a layout of a known tag");
                AVAudioFormat::initStandardFormatWithSampleRate_channelLayout(
                    AVAudioFormat::alloc(),
                    RATE,
                    &layout,
                )
            }
            None => AVAudioFormat::initStandardFormatWithSampleRate_channels(
                AVAudioFormat::alloc(),
                RATE,
                channels,
            )
            .expect("a format of one or two channels"),
        }
    }
}

fn bus(
    shared: &Arc<Shared>,
    is_input: bool,
    port: u32,
    name: &str,
    channels: u32,
) -> Retained<AUAudioUnitBus> {
    let this = SharedBus::alloc().set_ivars(Ivars {
        shared: Arc::clone(shared),
        is_input,
        port,
    });
    let format = format(channels, None);
    // SAFETY: the designated initialiser of the superclass.
    let bus: Result<Retained<SharedBus>, Retained<NSError>> =
        unsafe { msg_send![super(this), initWithFormat: &*format, error: _] };
    let bus = Retained::into_super(bus.expect("a bus"));
    // SAFETY: a property write on a bus not yet in use.
    unsafe { bus.setName(Some(&NSString::from_str(name))) };
    bus
}

/// The input buses, or the output bus.
pub(super) fn buses(
    unit: &AUAudioUnit,
    shared: &Arc<Shared>,
    is_input: bool,
) -> Retained<AUAudioUnitBusArray> {
    let (kind, list) = if is_input {
        let list = vec![
            bus(shared, true, 0, "Main in", 2),
            bus(shared, true, 1, "Aux in", 1),
        ];
        (AUAudioUnitBusType::Input, list)
    } else {
        (
            AUAudioUnitBusType::Output,
            vec![bus(shared, false, 0, "Main out", 2)],
        )
    };
    // SAFETY: the unit owns the array, which refers back to it without retaining it.
    unsafe {
        AUAudioUnitBusArray::initWithAudioUnit_busType_busses(
            AUAudioUnitBusArray::alloc(),
            unit,
            kind,
            &NSArray::from_retained_slice(&list),
        )
    }
}

/// What the aux input is once the plugin says it is surround or ambisonic, or declares channels no map holds.
#[derive(Clone, Copy, Debug)]
pub(super) enum Aux {
    Surround,
    Ambisonic,
    Discrete,
}

/// Gives the aux bus another format, with nothing asked of the plugin.
pub(super) fn set_aux(bus: &AUAudioUnitBus, aux: Aux) {
    let format = match aux {
        Aux::Surround => format(6, Some(SURROUND_5_1)),
        Aux::Ambisonic => format(4, Some(AMBIX_FIRST_ORDER)),
        Aux::Discrete => format(3, Some(DISCRETE_3)),
    };
    let mut error: *mut NSError = std::ptr::null_mut();
    // SAFETY: the superclass's setter, which `SharedBus`'s own does not come between, with a place for the error.
    let _: Bool = unsafe {
        msg_send![super(bus, AUAudioUnitBus::class()), setFormat: &*format, error: &mut error]
    };
}
