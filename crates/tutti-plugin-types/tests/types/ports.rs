use tutti_buffers::{ChannelCount, ChannelMap};
use tutti_plugin_types::{AudioPort, Direction, EventPort, Layout, LayoutError, Ports, Role};

pub(crate) fn port(role: Role, channels: ChannelMap, default_active: bool) -> AudioPort {
    AudioPort {
        name: "p".to_owned(),
        role,
        channels,
        default_active,
    }
}

pub(crate) fn stereo_in_out() -> Ports {
    Ports {
        audio_inputs: vec![port(Role::Main, ChannelMap::STEREO, true)],
        audio_outputs: vec![port(Role::Main, ChannelMap::STEREO, true)],
        ..Ports::default()
    }
}

#[test]
fn a_channel_layout_without_a_map_keeps_its_count() {
    // LFE2, FuMa and ambisonics past third order have no `ChannelMap` variant: the formats' count survives.
    let seven = ChannelMap::Discrete(ChannelCount::from(7));
    let p = port(Role::Aux, seven, false);
    assert_eq!(p.channels.channels().count(), 7);
    assert_eq!(p.role, Role::Aux);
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
fn an_active_port_with_no_channels_is_refused_naming_its_direction_and_index() {
    let ports = Ports {
        audio_inputs: vec![port(Role::Main, ChannelMap::STEREO, true)],
        audio_outputs: vec![
            port(Role::Main, ChannelMap::STEREO, true),
            port(Role::Aux, ChannelMap::STEREO, false),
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
fn the_default_layout_activates_the_default_active_ports_of_each_direction() {
    let ports = Ports {
        audio_inputs: vec![
            port(Role::Main, ChannelMap::STEREO, true),
            port(Role::Aux, ChannelMap::MONO, false),
        ],
        audio_outputs: vec![
            port(Role::Main, ChannelMap::EMPTY, true),
            port(Role::Aux, ChannelMap::MONO, true),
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
