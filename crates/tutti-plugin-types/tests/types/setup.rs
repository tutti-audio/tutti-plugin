use tutti_buffers::{ChannelMap, MaxBlock};
use tutti_plugin_types::{Capacity, Layout, ProcessMode, Setup};
use tutti_units::{SampleRate, Samples};

use crate::ports::stereo_in_out;

#[test]
fn the_default_capacity_is_the_designed_figures() {
    let c = Capacity::default();
    assert_eq!(
        c.events.get(),
        2048,
        "the per-block event cap of the Steinberg Host Checker"
    );
    assert_eq!(c.notes.get(), 256);
    assert_eq!(c.points.get(), 2048);
    assert_eq!(c.out_events.get(), 2048);
    assert_eq!(c.out_points.get(), 2048);
    assert_eq!(c.notices.get(), 256);
}

#[test]
fn a_setup_starts_real_time_with_the_zero_length_flush() {
    let layout = Layout::new(&stereo_in_out(), vec![Some(ChannelMap::STEREO)], vec![None]).unwrap();
    let setup = Setup::new(
        SampleRate::HZ_48000,
        MaxBlock::new(Samples::new(512)).unwrap(),
        layout.clone(),
    );
    assert_eq!(setup.mode, ProcessMode::Realtime);
    assert!(!setup.flush_with_silent_block);
    assert_eq!(setup.capacity.events.get(), 2048);
    assert_eq!(setup.layout, layout);
    assert_eq!(setup.max_block.get(), 512);
}

#[test]
fn the_values_cross_threads() {
    fn is<T: Send + Sync>() {}
    is::<Setup>();
    is::<Capacity>();
    is::<ProcessMode>();
}
