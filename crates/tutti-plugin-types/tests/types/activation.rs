use tutti_buffers::ChannelMap;
use tutti_plugin_types::{Activation, Direction, Layout, LayoutError, Ports};
use tutti_units::{Latency, Samples, Tail};

use crate::ports::stereo_in_out;

fn latency(frames: usize) -> Latency {
    Latency::new(Samples::new(frames)).unwrap()
}

#[test]
fn a_proxy_adds_one_block_to_the_plugins_latency() {
    let ports = stereo_in_out();
    let layout = Layout::default_for(&ports);
    let a = Activation::new(latency(64), Tail::Unbounded, ports, layout).unwrap();
    assert_eq!(a.latency().checked_add(latency(512)), Some(latency(576)));
    assert_eq!(a.tail(), Tail::Unbounded);
}

#[test]
fn latency_that_overflows_does_not_wrap() {
    let ports = Ports::default();
    let layout = Layout::default_for(&ports);
    let a = Activation::new(Latency::MAX, Tail::None, ports, layout).unwrap();
    assert_eq!(a.latency().checked_add(latency(1)), None);
}

#[test]
fn the_granted_layout_must_fit_the_ports() {
    let ports = stereo_in_out();
    let layout = Layout::new(&ports, vec![Some(ChannelMap::STEREO)], vec![None]).unwrap();
    assert_eq!(
        Activation::new(latency(0), Tail::None, Ports::default(), layout.clone()),
        Err(LayoutError::PortCount {
            direction: Direction::Input,
            layout: 1,
            ports: 0,
        })
    );
    let a = Activation::new(latency(0), Tail::None, ports.clone(), layout.clone()).unwrap();
    assert_eq!(a.ports(), &ports);
    assert_eq!(a.layout(), &layout);
}

#[test]
fn the_value_crosses_threads() {
    fn is<T: Send + Sync>() {}
    is::<Activation>();
}
