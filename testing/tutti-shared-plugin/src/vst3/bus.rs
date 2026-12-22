//! The buses the spec declares: main stereo in and out, an aux mono input that is not default-active, and one event
//! bus each way of 16 channels, with a second event input when the script says so.

use tutti_vst3_sys::Steinberg::Vst::BusDirections_::{kInput, kOutput};
use tutti_vst3_sys::Steinberg::Vst::BusInfo_::BusFlags_::kDefaultActive;
use tutti_vst3_sys::Steinberg::Vst::BusTypes_::{kAux, kMain};
use tutti_vst3_sys::Steinberg::Vst::MediaTypes_::{kAudio, kEvent};
use tutti_vst3_sys::Steinberg::Vst::SpeakerArr::{kMono, kStereo};
use tutti_vst3_sys::Steinberg::Vst::{BusInfo, SpeakerArrangement};

use super::fill_wide;

/// One bus.
pub(super) struct Bus {
    pub(super) name: &'static str,
    pub(super) media: i32,
    pub(super) input: bool,
    pub(super) channels: i32,
    pub(super) main: bool,
    pub(super) default_active: bool,
    /// The speaker arrangement of an audio bus.
    pub(super) arrangement: SpeakerArrangement,
}

const fn audio(
    name: &'static str,
    input: bool,
    main: bool,
    arrangement: SpeakerArrangement,
) -> Bus {
    Bus {
        name,
        media: kAudio as i32,
        input,
        channels: if arrangement == kMono { 1 } else { 2 },
        main,
        default_active: main,
        arrangement,
    }
}

const fn events(name: &'static str, input: bool) -> Bus {
    Bus {
        name,
        media: kEvent as i32,
        input,
        channels: 16,
        main: true,
        default_active: true,
        arrangement: 0,
    }
}

/// What the aux input declares when the script makes its layout odd: Lcs, Rcs and Bfl (bits 26, 27 and 28), three
/// speakers no named map holds.
pub(super) const ODD_ARRANGEMENT: SpeakerArrangement = 1 << 26 | 1 << 27 | 1 << 28;
/// The channels of [`ODD_ARRANGEMENT`].
pub(super) const ODD_CHANNELS: i32 = 3;

/// Whether `bus` is the aux audio input, the one bus the script changes.
pub(super) fn is_aux_audio(bus: &Bus) -> bool {
    bus.media == kAudio as i32 && !bus.main
}

const BUSES: [Bus; 5] = [
    audio("Main in", true, true, kStereo),
    audio("Aux in", true, false, kMono),
    audio("Main out", false, true, kStereo),
    events("Notes in", true),
    events("Notes out", false),
];

/// The event input the script adds after `Notes in`.
const SECOND_NOTES: Bus = events("More notes in", true);

fn of(media: i32, direction: i32, second: bool) -> impl Iterator<Item = &'static Bus> {
    BUSES
        .iter()
        .chain(second.then_some(&SECOND_NOTES))
        .filter(move |b| b.media == media && b.input == (direction == kInput as i32))
}

/// Whether `direction` is one of the two bus directions.
fn is_direction(direction: i32) -> bool {
    direction == kInput as i32 || direction == kOutput as i32
}

/// How many buses of this media type run this way.
pub(super) fn count(media: i32, direction: i32, second: bool) -> i32 {
    if !is_direction(direction) {
        return 0;
    }
    of(media, direction, second).count() as i32
}

/// The bus at `index` among those of this media type and direction.
pub(super) fn nth(media: i32, direction: i32, index: i32, second: bool) -> Option<&'static Bus> {
    if !is_direction(direction) {
        return None;
    }
    of(media, direction, second).nth(usize::try_from(index).ok()?)
}

impl Bus {
    /// Fills a host's `BusInfo`.
    pub(super) fn describe(&self, info: &mut BusInfo) {
        info.mediaType = self.media;
        info.direction = if self.input { kInput } else { kOutput } as i32;
        info.channelCount = self.channels;
        fill_wide(&mut info.name, self.name);
        info.busType = if self.main { kMain } else { kAux } as i32;
        info.flags = if self.default_active {
            kDefaultActive as u32
        } else {
            0
        };
    }
}
