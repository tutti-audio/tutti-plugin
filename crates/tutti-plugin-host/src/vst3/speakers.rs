//! A VST 3 speaker arrangement as a `ChannelMap`.
//!
//! The bits of an arrangement, in ascending order, are its channels in order (`vstspeaker.h`). Every named speaker
//! below has a `tutti_buffers::Speaker`; an arrangement with a bit that has none (Lcs, Rcs, the bottom and proximity
//! speakers, a lone ambisonic channel) is `Discrete` with its channel count, so the count is never lost.

use tutti_buffers::{AmbisonicFormat, AmbisonicOrder, ChannelMap, Speaker, SpeakerArrangement};
use tutti_vst3::SpeakerMask;

/// The speaker of each bit `vstspeaker.h` names and `Speaker` has, as `(bit, speaker)` in ascending bit order.
///
/// `Ls`/`Rs` (the surround pair) are the back pair and `Sl`/`Sr` the side pair: both pairs are rows of a 7.1 system,
/// and `Speaker::counterpart` lets a consumer read either pair as the other where a system has one.
const SPEAKERS: [(u32, Speaker); 24] = [
    (0, Speaker::FrontLeft),
    (1, Speaker::FrontRight),
    (2, Speaker::FrontCenter),
    (3, Speaker::LowFrequency),
    (4, Speaker::BackLeft),
    (5, Speaker::BackRight),
    (6, Speaker::FrontLeftOfCenter),
    (7, Speaker::FrontRightOfCenter),
    (8, Speaker::BackCenter),
    (9, Speaker::SideLeft),
    (10, Speaker::SideRight),
    (11, Speaker::TopCenter),
    (12, Speaker::TopFrontLeft),
    (13, Speaker::TopFrontCenter),
    (14, Speaker::TopFrontRight),
    (15, Speaker::TopBackLeft),
    (16, Speaker::TopBackCenter),
    (17, Speaker::TopBackRight),
    (18, Speaker::LowFrequency2),
    // `kSpeakerM`: the mono speaker is the front centre.
    (19, Speaker::FrontCenter),
    (24, Speaker::TopSideLeft),
    (25, Speaker::TopSideRight),
    (59, Speaker::FrontLeftWide),
    (60, Speaker::FrontRightWide),
];

/// The arrangements `vstspeaker.h` names as ambisonic, by order 1 to 7: ACN ordering and SN3D scaling
/// (`kAmbi1stOrderACN` to `kAmbi7thOrderACN`). The first four are the bits of `kSpeakerACN0` to `kSpeakerACN24`, which
/// are not contiguous (ACN 0 to 3 are bits 20 to 23, ACN 4 to 24 are bits 38 to 58); the last three are the header's
/// own constants.
const FIRST: u64 = 0xF << 20;
const SECOND: u64 = FIRST | 0x1F << 38;
const THIRD: u64 = SECOND | 0x7F << 43;
const AMBISONIC: [u64; 7] = [
    FIRST,
    SECOND,
    THIRD,
    THIRD | 0x1FF << 50,
    0x000F_FFFF_FFFF,
    0x0001_FFFF_FFFF_FFFF,
    u64::MAX,
];

/// The channel map of `mask`.
pub(crate) fn channel_map(mask: SpeakerMask) -> ChannelMap {
    let bits = mask.bits();
    if let Some(order) = ambisonic_order(bits) {
        return ChannelMap::Ambisonic(AmbisonicFormat::ambix(order));
    }
    let named: Vec<Speaker> = SPEAKERS
        .iter()
        .filter(|(bit, _)| bits >> bit & 1 == 1)
        .map(|&(_, speaker)| speaker)
        .collect();
    let named_bits = SPEAKERS.iter().fold(0u64, |all, (bit, _)| all | 1 << bit);
    if bits & !named_bits == 0
        && let Ok(speakers) = SpeakerArrangement::new(named)
    {
        return ChannelMap::Speakers(speakers);
    }
    ChannelMap::Discrete(mask.channels())
}

/// The arrangement whose channel map is `map`, or `None` when no arrangement is: a discrete layout, an ambisonic format
/// other than ambiX, a speaker `vstspeaker.h` names no bit for, or speakers in another order than their bits'.
pub(crate) fn mask(map: ChannelMap) -> Option<SpeakerMask> {
    let bits = match map {
        ChannelMap::MONO => SpeakerMask::MONO.bits(),
        ChannelMap::Ambisonic(format) => {
            *AMBISONIC.get(usize::from(format.order().get()).checked_sub(1)?)?
        }
        ChannelMap::Speakers(speakers) => {
            speakers.as_slice().iter().try_fold(0, |all, speaker| {
                let (bit, _) = SPEAKERS
                    .iter()
                    .find(|(bit, s)| *bit != 19 && s == speaker)?;
                Some(all | 1u64 << bit)
            })?
        }
        ChannelMap::Discrete(_) => return None,
    };
    let found = SpeakerMask::from_bits(bits);
    (channel_map(found) == map).then_some(found)
}

/// The order of the ambisonic arrangement `bits` is exactly, if it is one.
fn ambisonic_order(bits: u64) -> Option<AmbisonicOrder> {
    let order = AMBISONIC.iter().position(|&mask| mask == bits)? + 1;
    AmbisonicOrder::new(u8::try_from(order).ok()?)
}

#[cfg(test)]
mod tests {
    use tutti_buffers::ChannelCount;

    use super::*;

    fn bits(positions: impl IntoIterator<Item = u32>) -> SpeakerMask {
        SpeakerMask::from_bits(positions.into_iter().fold(0, |all, bit| all | 1u64 << bit))
    }

    fn speakers(map: ChannelMap) -> Vec<Speaker> {
        match map {
            ChannelMap::Speakers(arrangement) => arrangement.as_slice().to_vec(),
            other => panic!("not speakers: {other:?}"),
        }
    }

    #[test]
    fn mono_and_stereo_are_the_maps_of_those_names() {
        assert_eq!(channel_map(bits([19])), ChannelMap::MONO);
        assert_eq!(channel_map(bits([0, 1])), ChannelMap::STEREO);
    }

    #[test]
    fn five_one_is_l_r_c_lfe_ls_rs_in_bit_order() {
        // `k51`: kSpeakerL | R | C | Lfe | Ls | Rs, bits 0 to 5.
        use Speaker::*;
        assert_eq!(
            speakers(channel_map(bits(0..=5))),
            [
                FrontLeft,
                FrontRight,
                FrontCenter,
                LowFrequency,
                BackLeft,
                BackRight
            ]
        );
        // `k71Music` adds Sl and Sr: both pairs are there.
        assert_eq!(
            speakers(channel_map(bits([0, 1, 2, 3, 4, 5, 9, 10]))),
            [
                FrontLeft,
                FrontRight,
                FrontCenter,
                LowFrequency,
                BackLeft,
                BackRight,
                SideLeft,
                SideRight
            ]
        );
    }

    #[test]
    fn a_second_lfe_is_its_own_speaker() {
        assert_eq!(
            speakers(channel_map(bits([3, 18]))),
            [Speaker::LowFrequency, Speaker::LowFrequency2]
        );
    }

    #[test]
    fn the_ambisonic_arrangements_are_acn_sn3d_at_their_order() {
        let ambix = |order: u8| {
            ChannelMap::Ambisonic(AmbisonicFormat::ambix(AmbisonicOrder::new(order).unwrap()))
        };
        // `kAmbi1stOrderACN`: ACN 0 to 3 are bits 20 to 23.
        assert_eq!(channel_map(bits(20..=23)), ambix(1));
        // `kAmbi4thOrderACN`: ACN 0 to 3, then ACN 4 to 24 at bits 38 to 58.
        assert_eq!(channel_map(bits((20..=23).chain(38..=58))), ambix(4));
        // The fifth to seventh order are the header's own constants.
        assert_eq!(
            channel_map(SpeakerMask::from_bits(0x000F_FFFF_FFFF)),
            ambix(5)
        );
        assert_eq!(channel_map(SpeakerMask::from_bits(u64::MAX)), ambix(7));
    }

    #[test]
    fn a_map_has_the_arrangement_whose_map_it_is() {
        for arrangement in [
            bits([19]),
            bits([0, 1]),
            bits(0..=5),
            bits([0, 1, 2, 3, 4, 5, 9, 10]),
            bits(20..=23),
        ] {
            assert_eq!(mask(channel_map(arrangement)), Some(arrangement));
        }
    }

    #[test]
    fn a_map_with_no_arrangement_has_none() {
        assert_eq!(mask(ChannelMap::Discrete(ChannelCount::from(3))), None);
        // Right before left is not the order the bits give.
        let swapped =
            SpeakerArrangement::new(vec![Speaker::FrontRight, Speaker::FrontLeft]).unwrap();
        assert_eq!(mask(ChannelMap::Speakers(swapped)), None);
        let fuma = AmbisonicFormat::fuma(AmbisonicOrder::new(1).unwrap()).unwrap();
        assert_eq!(mask(ChannelMap::Ambisonic(fuma)), None);
    }

    #[test]
    fn a_layout_with_a_speaker_the_map_lacks_or_a_repeated_one_is_discrete_with_its_count() {
        // Lcs, Rcs and Bfl (bits 26, 27, 28) are speakers `Speaker` has no variant for.
        assert_eq!(
            channel_map(bits([26, 27, 28])),
            ChannelMap::Discrete(ChannelCount::from(3))
        );
        // A lone ambisonic channel is no ambisonic arrangement.
        assert_eq!(
            channel_map(bits([20])),
            ChannelMap::Discrete(ChannelCount::MONO)
        );
        // Mono and centre are both the front centre: one speaker cannot feed two channels.
        assert_eq!(
            channel_map(bits([2, 19])),
            ChannelMap::Discrete(ChannelCount::STEREO)
        );
    }
}
