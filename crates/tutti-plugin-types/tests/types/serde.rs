use std::error::Error as _;
use tutti_events::Timed;
use tutti_plugin_types::{
    Capacity, Closed, ControllerCounts, LogSeverity, Output, ParamChange, ParamId, PluginLog,
    ProcessorCounts,
};
use tutti_plugin_types::{Error, ErrorKind, InstanceId};
use tutti_units::{Losses, Normalized, Samples};

#[derive(Debug)]
struct Outer(std::io::Error);
impl std::fmt::Display for Outer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("outer")
    }
}
impl std::error::Error for Outer {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.0)
    }
}

#[test]
fn error_crosses_with_its_cause_chain_as_text() {
    let e = Error::new(ErrorKind::Panicked, "process: the plugin panicked")
        .with_source(Outer(std::io::Error::other("inner")));
    let json = serde_json::to_string(&e).unwrap();
    assert_eq!(
        json,
        r#"{"kind":"Panicked","reason":"process: the plugin panicked","source":"outer: inner"}"#
    );
    let back: Error = serde_json::from_str(&json).unwrap();
    assert_eq!(back.kind(), ErrorKind::Panicked);
    assert_eq!(back.to_string(), "process: the plugin panicked");
    assert_eq!(back.source().unwrap().to_string(), "outer: inner");
}

#[test]
fn no_cause_stays_none() {
    let e = Error::new(ErrorKind::Busy, "x");
    let json = serde_json::to_string(&e).unwrap();
    assert_eq!(json, r#"{"kind":"Busy","reason":"x","source":null}"#);
    assert!(
        serde_json::from_str::<Error>(&json)
            .unwrap()
            .source()
            .is_none()
    );
}

#[test]
fn an_unknown_kind_is_refused() {
    assert!(
        serde_json::from_str::<Error>(r#"{"kind":"Nope","reason":"x","source":null}"#).is_err()
    );
}

#[test]
fn instance_id_is_its_number() {
    assert_eq!(serde_json::to_string(&InstanceId(9)).unwrap(), "9");
    assert_eq!(
        serde_json::from_str::<InstanceId>("9").unwrap(),
        InstanceId(9)
    );
}

mod param {
    use tutti_plugin_types::{ParamFlags, ParamId, ParamInfo, ParamRange};

    fn sample() -> ParamInfo {
        ParamInfo::new(
            ParamId::new(9),
            "Mode".to_owned(),
            vec!["Osc".to_owned()],
            ParamRange::new(0.0..=3.0)
                .unwrap()
                .with_steps(3.try_into().unwrap())
                .unwrap(),
            2.0,
            ParamFlags::AUTOMATABLE | ParamFlags::ENUM,
        )
        .unwrap()
    }

    #[test]
    fn a_param_info_round_trips() {
        let p = sample();
        let json = serde_json::to_string(&p).unwrap();
        assert_eq!(serde_json::from_str::<ParamInfo>(&json).unwrap(), p);
    }

    #[test]
    fn the_wire_form_is_pinned() {
        let json = serde_json::to_value(sample()).unwrap();
        assert_eq!(json["id"], 9);
        assert_eq!(json["default_value"], 2.0);
        assert_eq!(json["flags"], "AUTOMATABLE | ENUM");
        assert_eq!(json["range"]["steps"], 3);
    }

    #[test]
    fn a_default_outside_the_range_is_refused_on_read() {
        let mut json = serde_json::to_value(sample()).unwrap();
        json["default_value"] = serde_json::json!(3.5);
        let e = serde_json::from_value::<ParamInfo>(json).unwrap_err();
        assert!(e.to_string().contains("not in the range 0..=3"), "{e}");
    }

    #[test]
    fn an_inverted_range_is_refused_on_read() {
        let mut json = serde_json::to_value(sample()).unwrap();
        json["range"] = serde_json::json!({ "start": 3.0, "end": 0.0, "steps": null });
        assert!(serde_json::from_value::<ParamInfo>(json).is_err());
    }

    #[test]
    fn an_unknown_flag_name_is_refused_on_read() {
        assert!(serde_json::from_str::<ParamFlags>("\"AUTOMATABLE | LOUD\"").is_err());
        assert_eq!(
            serde_json::from_str::<ParamFlags>("\"HIDDEN | BYPASS\"").unwrap(),
            ParamFlags::HIDDEN | ParamFlags::BYPASS
        );
    }
}

mod ports {
    use tutti_buffers::{ChannelCount, ChannelMap};
    use tutti_plugin_types::{
        Activation, AudioPort, Capacity, EventPort, Layout, PortRole, Ports, ProcessMode, Setup,
    };
    use tutti_units::{Latency, SampleRate, Samples, Tail};

    fn ports() -> Ports {
        Ports {
            audio_inputs: vec![
                AudioPort {
                    name: "Main".to_owned(),
                    role: PortRole::Main,
                    channels: ChannelMap::STEREO,
                    default_active: true,
                },
                AudioPort {
                    name: "Side".to_owned(),
                    role: PortRole::Aux,
                    channels: ChannelMap::Discrete(ChannelCount::from(7)),
                    default_active: false,
                },
            ],
            event_inputs: vec![EventPort {
                name: "Notes".to_owned(),
                channels: ChannelCount::from(16),
            }],
            ..Ports::default()
        }
    }

    fn round_trip<
        T: serde::Serialize + serde::de::DeserializeOwned + PartialEq + std::fmt::Debug,
    >(
        v: &T,
    ) {
        let json = serde_json::to_string(v).unwrap();
        assert_eq!(&serde_json::from_str::<T>(&json).unwrap(), v, "{json}");
    }

    #[test]
    fn every_type_round_trips() {
        let ports = ports();
        let layout = Layout::new(&ports, vec![Some(ChannelMap::STEREO), None], vec![]).unwrap();
        round_trip(&ports);
        round_trip(&layout);
        round_trip(&Capacity::default());
        round_trip(&ProcessMode::Offline);
        let mut setup = Setup::new(
            SampleRate::HZ_48000,
            tutti_buffers::MaxBlock::new(Samples::new(256)).unwrap(),
            layout.clone(),
        );
        setup.mode = ProcessMode::Offline;
        round_trip(&setup);
        let latency = Latency::new(Samples::new(32)).unwrap();
        let tail = Tail::Finite(Samples::new(100));
        round_trip(&Activation::new(latency, tail, ports, layout).unwrap());
    }

    #[test]
    fn capacity_is_its_numbers() {
        assert_eq!(
            serde_json::to_string(&Capacity::default()).unwrap(),
            r#"{"events":2048,"param_changes":2048,"out_events":2048,"out_sysex_bytes":65536,"out_param_changes":2048,"notes":256}"#
        );
    }

    #[test]
    fn a_zero_capacity_is_refused() {
        let json = r#"{"events":0,"param_changes":1,"out_events":1,"out_sysex_bytes":1,"out_param_changes":1,"notes":1,"notices":1}"#;
        assert!(serde_json::from_str::<Capacity>(json).is_err());
    }

    #[test]
    fn an_empty_active_port_is_refused_on_read() {
        let json = r#"{"inputs":[],"outputs":[null,{"Discrete":0}]}"#;
        assert!(serde_json::from_str::<Layout>(json).is_err());
    }

    #[test]
    fn an_activation_with_a_bad_layout_is_refused_on_read() {
        let ports = ports();
        let layout = Layout::new(&ports, vec![None, None], vec![]).unwrap();
        let good = Activation::new(Latency::ZERO, Tail::None, ports, layout).unwrap();
        let mut value = serde_json::to_value(&good).unwrap();
        value["layout"] = serde_json::json!({"inputs":[null],"outputs":[]});
        assert!(serde_json::from_value::<Activation>(value).is_err());
    }
}

mod event {
    use tutti_events::Timed;
    use tutti_midi1::channel_voice::{Message, NoteNumber};
    use tutti_midi1::control_change::ControllerNumber;
    use tutti_midi1::{U7, U14};
    use tutti_music::TimeSignature;
    use tutti_plugin_types::{
        Event, Expression, NoteId, OutEvent, OutNoteId, ParamChange, ParamId, ParamModulation,
        Transport,
    };
    use tutti_units::{
        Amplitude, Beat, Bipolar, Bpm, FrameOffset, LoopRange, Normalized, Pan, Samples, Semitones,
        Velocity,
    };

    fn key() -> NoteNumber {
        NoteNumber::new(61).unwrap()
    }

    fn half() -> Normalized {
        Normalized::new(0.5).unwrap()
    }

    fn through_json<T>(value: T)
    where
        T: serde::Serialize + serde::de::DeserializeOwned + PartialEq + std::fmt::Debug,
    {
        let json = serde_json::to_string(&value).unwrap();
        assert_eq!(serde_json::from_str::<T>(&json).unwrap(), value, "{json}");
    }

    #[test]
    fn events_round_trip_through_a_format_that_lends_bytes() {
        let expressions = [
            Expression::Volume(Amplitude::new(2.0).unwrap()),
            Expression::Pan(Pan::LEFT),
            Expression::Tuning(Semitones::new(-1.5)),
            Expression::Vibrato(half()),
            Expression::Expression(half()),
            Expression::Brightness(half()),
            Expression::Pressure(half()),
        ];
        let mut events = vec![
            Event::NoteOn {
                port: 1,
                channel: 300,
                key: key(),
                velocity: Velocity::new(0.123).unwrap(),
                id: NoteId::new(4),
            },
            Event::NoteChoke {
                port: 1,
                channel: 2,
                key: key(),
                id: None,
            },
            Event::NoteOff {
                port: 0,
                channel: 15,
                key: key(),
                velocity: Velocity::SILENT,
                id: None,
            },
            Event::Midi {
                port: 2,
                channel: 3,
                message: Message::control_change(
                    ControllerNumber::new(7).unwrap(),
                    U7::new(100).unwrap(),
                ),
            },
            Event::Midi {
                port: 0,
                channel: 0,
                message: Message::PitchBend(U14::new(9000).unwrap()),
            },
            Event::SysEx {
                port: 1,
                data: &[0xf0, 0x7e, 0x00, 0xf7],
            },
        ];
        events.extend(
            expressions
                .into_iter()
                .map(|expression| Event::NoteExpression {
                    port: 0,
                    channel: 1,
                    key: key(),
                    id: NoteId::new(9),
                    expression,
                }),
        );
        for event in events {
            let timed = Timed::new(Samples::new(31), event);
            let bytes = postcard::to_stdvec(&timed).unwrap();
            assert_eq!(
                postcard::from_bytes::<Timed<Event<'_>>>(&bytes).unwrap(),
                timed
            );
        }
    }

    #[test]
    fn param_changes_and_out_events_round_trip() {
        through_json(ParamChange {
            id: ParamId::new(7),
            value: half(),
        });
        through_json(ParamModulation {
            id: ParamId::new(7),
            amount: Bipolar::new(-0.5).unwrap(),
        });
        let out_events = [
            OutEvent::NoteOn {
                port: 1,
                channel: 2,
                key: key(),
                velocity: half_velocity(),
                id: OutNoteId::new(-1000),
            },
            OutEvent::NoteOff {
                port: 0,
                channel: 0,
                key: key(),
                velocity: half_velocity(),
                id: None,
            },
            OutEvent::NoteExpression {
                port: 0,
                channel: None,
                key: Some(key()),
                id: OutNoteId::new(3),
                expression: Expression::Vibrato(half()),
            },
            OutEvent::Midi {
                port: 0,
                channel: 9,
                message: Message::ProgramChange(U7::new(5).unwrap()),
            },
            OutEvent::SysEx {
                port: 2,
                data: &[0xf0, 0x7e, 0xf7],
            },
        ];
        // A SysEx message borrows its bytes, so this needs a format that lends them.
        for event in out_events {
            let bytes = postcard::to_stdvec(&event).unwrap();
            assert_eq!(postcard::from_bytes::<OutEvent<'_>>(&bytes).unwrap(), event);
        }
    }

    fn half_velocity() -> Velocity {
        Velocity::new(0.5).unwrap()
    }

    #[test]
    fn a_transport_round_trips_with_a_negative_time() {
        through_json(Transport::default());
        through_json(Transport {
            playing: true,
            recording: true,
            loop_range: LoopRange::new(Beat::new(4.0), Beat::new(8.0)),
            tempo: Bpm::new(96.0),
            bar: TimeSignature::from_numbers(7, 8).map(|s| s.bar_at(Beat::new(-1.0))),
            beat: Some(Beat::new(-1.0)),
            project_time: Some(FrameOffset::new(-48_000)),
        });
    }
}

mod notice {
    use tutti_plugin_types::{EditKind, EditorSize, Notice, ParamId, RestartReasons};
    use tutti_units::{Normalized, Samples, Tail};

    fn edit(kind: EditKind) -> Notice {
        Notice::Edit {
            id: ParamId::new(7),
            kind,
        }
    }

    #[test]
    fn every_notice_round_trips() {
        let notices = vec![
            Notice::Restart(RestartReasons::empty()),
            Notice::Restart(RestartReasons::PORTS | RestartReasons::LATENCY),
            Notice::ParamsChanged {
                values: true,
                info: false,
            },
            Notice::PortsRenamed,
            Notice::TailChanged(Tail::Finite(Samples::new(8191))),
            Notice::TailChanged(Tail::Unknown),
            Notice::StateDirty,
            Notice::ProcessRequested,
            Notice::EditorRequested,
            Notice::EditorResize(EditorSize::new(640, 480)),
            Notice::EditorClosed,
            Notice::EditGroupBegin,
            edit(EditKind::Begin),
            edit(EditKind::Value(Normalized::new(0.25).unwrap())),
            edit(EditKind::End),
            Notice::EditGroupEnd,
        ];
        let json = serde_json::to_string(&notices).unwrap();
        assert_eq!(serde_json::from_str::<Vec<Notice>>(&json).unwrap(), notices);
        let bytes = postcard::to_allocvec(&notices).unwrap();
        assert_eq!(
            postcard::from_bytes::<Vec<Notice>>(&bytes).unwrap(),
            notices
        );
    }

    #[test]
    fn the_wire_form_is_pinned() {
        assert_eq!(
            serde_json::to_string(&Notice::Restart(RestartReasons::PORTS)).unwrap(),
            r#"{"Restart":"PORTS"}"#
        );
        assert_eq!(
            serde_json::to_string(&Notice::ParamsChanged {
                values: false,
                info: true
            })
            .unwrap(),
            r#"{"ParamsChanged":{"values":false,"info":true}}"#
        );
        assert_eq!(
            serde_json::to_string(&edit(EditKind::Value(Normalized::new(0.25).unwrap()))).unwrap(),
            r#"{"Edit":{"id":7,"kind":{"Value":0.25}}}"#
        );
        // A value outside `0..=1` is refused as it comes in.
        assert!(
            serde_json::from_str::<Notice>(r#"{"Edit":{"id":7,"kind":{"Value":1.5}}}"#).is_err()
        );
    }
}

#[test]
fn what_closing_answers_crosses() {
    let mut closed = Closed::default();
    closed.stop_error = Some(Error::new(ErrorKind::TimedOut, "close: no answer"));
    closed.plugin_logs = vec![PluginLog {
        severity: LogSeverity::Other(9),
        text: "bye".to_owned(),
    }];
    closed.plugin_logs_lost = Losses::lost(2);
    let back: Closed = serde_json::from_str(&serde_json::to_string(&closed).unwrap()).unwrap();
    assert_eq!(back.stop_error.unwrap().kind(), ErrorKind::TimedOut);
    assert_eq!(back.plugin_logs, closed.plugin_logs);
    assert_eq!(back.plugin_logs_lost, Losses::lost(2));
}

#[test]
fn counts_and_a_failed_call_cross() {
    let mut processor = ProcessorCounts::default();
    processor.input_events_lost = Losses::refused(3);
    processor.panics = 4;
    let json = serde_json::to_string(&processor).unwrap();
    assert_eq!(
        serde_json::from_str::<ProcessorCounts>(&json).unwrap(),
        processor
    );
    let mut controller = ControllerCounts::default();
    controller.values_clamped = 5;
    let json = serde_json::to_string(&controller).unwrap();
    assert_eq!(
        serde_json::from_str::<ControllerCounts>(&json).unwrap(),
        controller
    );
}

/// An event's place in a block crosses with it.
#[test]
fn what_an_output_holds_crosses() {
    let mut out = Output::new(&Capacity::default());
    out.push_param(Timed::new(
        Samples::new(3),
        ParamChange {
            id: ParamId::new(1),
            value: Normalized::new(0.25).unwrap(),
        },
    ));
    let json = serde_json::to_string(out.params()).unwrap();
    assert_eq!(
        serde_json::from_str::<Vec<Timed<ParamChange>>>(&json).unwrap(),
        out.params()
    );
}

mod source {
    use std::path::PathBuf;

    use tutti_plugin_types::PluginSource;

    fn id(text: &str) -> tutti_plugin_types::tutti_plugin_db::PluginId {
        text.parse().expect("an id")
    }

    #[test]
    fn a_source_is_its_path_and_id_by_name() {
        for (source, text) in [
            (
                PluginSource::new("a/b.clap").with_id(id("clap:com.example.bass")),
                r#"{"path":"a/b.clap","id":"clap:com.example.bass"}"#,
            ),
            (
                PluginSource::from(id("au:aufx/dely/appl")),
                r#"{"path":null,"id":"au:aufx/dely/appl"}"#,
            ),
            (
                PluginSource::new("a/b.clap"),
                r#"{"path":"a/b.clap","id":null}"#,
            ),
        ] {
            assert_eq!(serde_json::to_string(&source).unwrap(), text);
            assert_eq!(serde_json::from_str::<PluginSource>(text).unwrap(), source);
            let bytes = postcard::to_allocvec(&source).unwrap();
            assert_eq!(
                postcard::from_bytes::<PluginSource>(&bytes).unwrap(),
                source
            );
        }
    }

    #[test]
    fn a_source_with_neither_is_refused() {
        for text in [r#"{"path":null,"id":null}"#, "{}"] {
            let error = serde_json::from_str::<PluginSource>(text).unwrap_err();
            assert!(
                error
                    .to_string()
                    .contains("a plugin source has neither a path nor an id"),
                "{error}"
            );
        }
    }

    #[test]
    fn a_path_that_is_not_utf8_is_not_written() {
        #[cfg(unix)]
        let path = {
            use std::os::unix::ffi::OsStringExt;
            PathBuf::from(std::ffi::OsString::from_vec(b"a\xff.clap".to_vec()))
        };
        #[cfg(windows)]
        let path = {
            use std::os::windows::ffi::OsStringExt;
            PathBuf::from(std::ffi::OsString::from_wide(&[0x61, 0xd800]))
        };
        let source = PluginSource::new(path);
        assert!(serde_json::to_string(&source).is_err());
        assert!(postcard::to_allocvec(&source).is_err());
    }
}
