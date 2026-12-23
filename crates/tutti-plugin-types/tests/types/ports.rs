use tutti_buffers::{ChannelCount, ChannelMap};
use tutti_plugin_types::{AudioPort, Direction, EventPort, Layout, LayoutError, PortRole, Ports};

pub(crate) fn port(role: PortRole, channels: ChannelMap, default_active: bool) -> AudioPort {
    AudioPort {
        name: "p".to_owned(),
        role,
        channels,
        default_active,
    }
}

pub(crate) fn stereo_in_out() -> Ports {
    Ports {
        audio_inputs: vec![port(PortRole::Main, ChannelMap::STEREO, true)],
        audio_outputs: vec![port(PortRole::Main, ChannelMap::STEREO, true)],
        ..Ports::default()
    }
}

#[test]
fn a_channel_layout_without_a_map_keeps_its_count() {
    // LFE2, FuMa and ambisonics past third order have no `ChannelMap` variant: the formats' count survives.
    let seven = ChannelMap::Discrete(ChannelCount::from(7));
    let p = port(PortRole::Aux, seven, false);
    assert_eq!(p.channels.channels().count(), 7);
    assert_eq!(p.role, PortRole::Aux);
}

#[test]
fn the_values_cross_threads() {
    fn is<T: Send + Sync>() {}
    is::<AudioPort>();
    is::<EventPort>();
    is::<Ports>();
    is::<Layout>();
}

#[test]
fn a_layout_has_one_entry_per_audio_port_of_each_direction() {
    let ports = stereo_in_out();
    assert_eq!(
        Layout::new(&ports, vec![], vec![None]),
        Err(LayoutError::PortCount {
            direction: Direction::Input,
            layout: 0,
            ports: 1
        })
    );
    assert_eq!(
        Layout::new(&ports, vec![None], vec![None, None, None]),
        Err(LayoutError::PortCount {
            direction: Direction::Output,
            layout: 3,
            ports: 1
        })
    );
    // The right total in the wrong split is wrong.
    assert_eq!(
        Layout::new(&ports, vec![None, None], vec![]),
        Err(LayoutError::PortCount {
            direction: Direction::Input,
            layout: 2,
            ports: 1
        })
    );
    let layout = Layout::new(&ports, vec![Some(ChannelMap::MONO)], vec![None]).unwrap();
    assert_eq!(layout.get(Direction::Input, 0), Some(&ChannelMap::MONO));
    assert_eq!(layout.get(Direction::Output, 0), None, "an inactive port");
    assert_eq!(layout.get(Direction::Input, 1), None, "no such port");
}

#[test]
fn an_active_port_with_no_channels_is_refused() {
    let ports = Ports {
        audio_inputs: vec![port(PortRole::Main, ChannelMap::STEREO, true)],
        audio_outputs: vec![
            port(PortRole::Main, ChannelMap::STEREO, true),
            port(PortRole::Aux, ChannelMap::STEREO, false),
        ],
        ..Ports::default()
    };
    assert_eq!(
        Layout::new(
            &ports,
            vec![None],
            vec![Some(ChannelMap::STEREO), Some(ChannelMap::EMPTY)]
        ),
        Err(LayoutError::EmptyPort {
            direction: Direction::Output,
            index: 1
        })
    );
}

#[test]
fn check_tests_a_layout_against_other_ports() {
    let layout = Layout::new(&stereo_in_out(), vec![None], vec![None]).unwrap();
    assert!(layout.check(&stereo_in_out()).is_ok());
    assert_eq!(
        layout.check(&Ports::default()),
        Err(LayoutError::PortCount {
            direction: Direction::Input,
            layout: 1,
            ports: 0
        })
    );
}

#[test]
fn the_default_layout_follows_default_active() {
    let ports = Ports {
        audio_inputs: vec![
            port(PortRole::Main, ChannelMap::STEREO, true),
            port(PortRole::Aux, ChannelMap::MONO, false),
        ],
        audio_outputs: vec![
            port(PortRole::Main, ChannelMap::EMPTY, true),
            port(PortRole::Aux, ChannelMap::MONO, true),
        ],
        ..Ports::default()
    };
    // The side input is not default-active; an output offering no channels is never asked for an empty arrangement.
    let layout = Layout::default_for(&ports);
    assert_eq!(layout.inputs(), [Some(ChannelMap::STEREO), None]);
    assert_eq!(layout.outputs(), [None, Some(ChannelMap::MONO)]);
}

#[test]
fn the_error_names_the_direction() {
    let e = LayoutError::PortCount {
        direction: Direction::Output,
        layout: 3,
        ports: 1,
    };
    assert_eq!(
        e.to_string(),
        "the layout has 3 output entries but the plugin declares 1 audio output ports"
    );
}

#[test]
fn one_port_of_a_layout_is_changed_and_the_others_are_kept() {
    let layout = Layout::default_for(&stereo_in_out());
    let changed = layout
        .clone()
        .with(Direction::Input, 0, None)
        .expect("there is an input");
    assert_eq!(changed.inputs()[0], None);
    assert_eq!(changed.inputs()[1..], layout.inputs()[1..]);
    assert_eq!(changed.outputs(), layout.outputs());

    let changed = layout
        .clone()
        .with(Direction::Output, 0, Some(ChannelMap::MONO))
        .expect("there is an output");
    assert_eq!(changed.outputs()[0], Some(ChannelMap::MONO));
    assert_eq!(changed.inputs(), layout.inputs());
}

#[test]
fn a_layout_refuses_a_port_it_has_not_and_a_port_with_no_channels() {
    let layout = Layout::default_for(&stereo_in_out());
    let direction = Direction::Input;
    let index = layout.inputs().len();
    assert_eq!(
        layout.clone().with(direction, index, None),
        Err(LayoutError::NoSuchPort { direction, index })
    );
    let empty = ChannelMap::Discrete(ChannelCount::EMPTY);
    assert_eq!(
        layout.with(direction, 0, Some(empty)),
        Err(LayoutError::EmptyPort {
            direction,
            index: 0
        })
    );
}
