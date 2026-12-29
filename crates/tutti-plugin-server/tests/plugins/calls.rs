//! Load, ports, parameters, state, and errors that cross.

use std::error::Error as _;
use std::fs;
use std::path::PathBuf;
use std::thread;
use std::time::{Duration, Instant};

use tutti_plugin_client::tutti_buffers::{ChannelCount, ChannelMap, MaxBlock};
use tutti_plugin_client::tutti_plugin_types::{
    AudioPort, EventPort, Layout, ParamFlags, PortRole, Setup,
};
use tutti_plugin_client::tutti_units::{SampleRate, Samples};
use tutti_plugin_client::{
    ErrorKind, ExitCause, Ports, Server, State, StatePurpose, Timeouts, TryWaitError,
};
use tutti_plugin_db::{ClapId, Format, PluginId};
use tutti_plugin_types::PluginSource;
use tutti_shared_plugin::transcript::Kind;

use crate::script::{VALUES, saved, state};
use crate::support::*;

fn audio(name: &str, role: PortRole, channels: ChannelMap, default_active: bool) -> AudioPort {
    AudioPort {
        name: name.to_owned(),
        role,
        channels,
        default_active,
    }
}

fn notes(name: &str) -> Vec<EventPort> {
    vec![EventPort {
        name: name.to_owned(),
        channels: ChannelCount::from_count(16),
    }]
}

#[test]
fn a_loaded_plugin_declares_the_test_plugins_ports() {
    let (plugin_files, server) = (PluginFiles::new(), server());
    for format in FORMATS {
        let mut plugin = load(&server, &plugin_files.shared(format));
        assert_eq!(plugin.format(), format);
        // VST 3 marks the aux bus not default-active; CLAP has no such flag.
        let aux_active = format == Format::Clap;
        let expected = Ports {
            audio_inputs: vec![
                audio("Main in", PortRole::Main, ChannelMap::STEREO, true),
                audio("Aux in", PortRole::Aux, ChannelMap::MONO, aux_active),
            ],
            audio_outputs: vec![audio("Main out", PortRole::Main, ChannelMap::STEREO, true)],
            event_inputs: notes("Notes in"),
            event_outputs: notes("Notes out"),
        };
        assert_eq!(get(plugin.ports()), expected, "{format}");
    }
}

#[test]
fn the_parameters_are_listed_as_the_plugin_declares_them() {
    let (plugin_files, server) = (PluginFiles::new(), server());
    for format in FORMATS {
        let mut plugin = load(&server, &plugin_files.shared(format));
        let params: Vec<_> = get(plugin.params())
            .into_iter()
            .map(|p| p.expect("every parameter is read"))
            .collect();
        let names: Vec<_> = params.iter().map(|p| (p.id().get(), p.name())).collect();
        assert_eq!(
            names,
            [
                (0, "Gain"),
                (1, "Mode"),
                (2, "Meter"),
                (3, "Hidden"),
                (4, "Script"),
                (5, "Tone")
            ],
            "{format}"
        );
        let gain = &params[0];
        assert_eq!((gain.range().start(), gain.range().end()), (-12.0, 0.0));
        assert_eq!(gain.default_value(), -6.0);
        assert_eq!(
            params[1].range().steps().map(std::num::NonZeroU32::get),
            Some(3)
        );
        assert!(params[2].flags().contains(ParamFlags::READ_ONLY));
        assert!(params[3].flags().contains(ParamFlags::HIDDEN));
        assert_eq!(params[5].group(), ["Voices", "Filter"]);

        // Script bit 7: `Mode` is declared unreadable, and is an error at its position.
        get(plugin.restore(&state(1 << 7, VALUES), StatePurpose::Project));
        let params = get(plugin.params());
        assert_eq!(params.len(), 6, "{format}");
        let unread = params[1].as_ref().expect_err("Mode cannot be read");
        assert_eq!(unread.kind(), ErrorKind::Malformed, "{unread}");
        assert!(params[0].is_ok() && params[2].is_ok(), "{format}");
    }
}

#[test]
fn a_saved_state_holds_what_was_restored_and_goes_to_another_server() {
    let plugin_files = PluginFiles::new();
    let (first, second) = (server(), server());
    for format in FORMATS {
        let file = plugin_files.shared(format);
        let mut plugin = load(&first, &file);
        // Script word 1: the mode that delays.
        get(plugin.restore(&state(1, VALUES), StatePurpose::Project));
        let kept: State = get(plugin.save(StatePurpose::Project));

        let mut other = load(&second, &file);
        get(other.restore(&kept, StatePurpose::Project));
        let read = saved(&mut other);
        assert_eq!((read.word, read.values), (1, VALUES), "{format}");
        assert!(read.of(Kind::Restore).next().is_some(), "{format}");
    }
}

/// An error of the in-process host crosses with its kind, its reason and its cause as text.
#[test]
fn an_error_crosses_with_its_kind_reason_and_cause() {
    let (plugin_files, server) = (PluginFiles::new(), server());
    for format in FORMATS {
        let file = plugin_files.shared(format);
        let unknown = PluginId::Clap(ClapId::new("tutti.shared.nope".to_owned()).unwrap());
        if format == Format::Clap {
            let error =
                answer(server.load(PluginSource::new(&file.path).with_id(unknown), &host()))
                    .expect_err("no such id");
            assert_eq!(error.kind(), ErrorKind::NotFound, "{error}");
            assert!(error.reason().starts_with("load: "), "{error}");
        }
        let mut plugin = load(&server, &file);
        // Script bit 9: the aux input cannot be read, so the ports cannot.
        get(plugin.restore(&state(1 << 9, VALUES), StatePurpose::Project));
        let error = answer(plugin.ports()).expect_err("an unreadable port");
        assert!(error.reason().starts_with("ports: audio input"), "{error}");
        assert!(error.source().is_some(), "{format}: the cause crosses");
        // The plugin and the server go on.
        get(plugin.save(StatePurpose::Project));
    }
}

/// A state too long for a message is refused by name, and nothing of it is sent.
#[test]
fn a_state_longer_than_a_message_is_refused() {
    let (plugin_files, server) = (PluginFiles::new(), server());
    let mut plugin = load(&server, &plugin_files.shared(Format::Clap));
    let long = State::new(vec![0; tutti_plugin_wire::MAX_MESSAGE]);
    let error = answer(plugin.restore(&long, StatePurpose::Project)).expect_err("too long");
    assert_eq!(error.kind(), ErrorKind::InvalidInput, "{error}");
    assert!(error.reason().starts_with("restore: "), "{error}");
    get(plugin.save(StatePurpose::Project));
}

#[test]
fn two_servers_never_give_two_plugins_one_id() {
    let plugin_files = PluginFiles::new();
    let first = server();
    let second = Server::spawn(SERVER, Timeouts::new().with_spawn(LIMIT))
        .wait()
        .unwrap();
    let file = plugin_files.shared(Format::Clap);
    let ids = [
        load(&first, &file).id(),
        load(&second, &file).id(),
        load(&first, &file).id(),
    ];
    assert!(
        ids[0] != ids[1] && ids[1] != ids[2] && ids[0] != ids[2],
        "{ids:?}"
    );
}

/// Without an id a file's only plugin is loaded; of several the error names each, and nothing is picked for the app.
#[test]
fn a_file_with_several_plugins_needs_an_id() {
    let (plugin_files, server) = (PluginFiles::new(), server());
    for (format, library) in [
        (Format::Clap, "tutti_clap_test_plugin"),
        (Format::Vst3, "tutti_vst3_test_plugin"),
    ] {
        let alone = plugin_files.shared(format);
        get(server.load(&alone.path, &host()));

        let several = plugin_files.install("several", library, format);
        let error = answer(server.load(&several, &host())).expect_err("which one?");
        assert_eq!(error.kind(), ErrorKind::InvalidInput, "{error}");
        let ids: Vec<PluginId> = error
            .reason()
            .split([' ', ',', ';'])
            .filter_map(|word| word.parse().ok())
            .collect();
        assert!(ids.len() > 1, "{error}");
        for id in ids {
            let source = PluginSource::new(&several).with_id(id.clone());
            // A plugin made to fail its own load is still the one that was asked for.
            if let Err(error) = answer(server.load(source, &host())) {
                assert_ne!(error.kind(), ErrorKind::InvalidInput, "{id}: {error}");
                assert_ne!(error.kind(), ErrorKind::NotFound, "{id}: {error}");
            }
        }
    }
}

/// The test plugin has an editor and the fault plugin, in CLAP, none: inactive, active and after.
#[test]
fn a_plugin_without_an_editor_gives_none() {
    let (plugin_files, server) = (PluginFiles::new(), server());
    for format in FORMATS {
        let mut with = load(&server, &plugin_files.shared(format));
        assert!(with.editor().is_some(), "{format}");
    }

    let path = plugin_files.install("none", "tutti_fault_plugin", Format::Clap);
    // The sidecar the fault plugin reads its mode from: one in which it creates an instance.
    let mut sidecar = path.clone().into_os_string();
    sidecar.push(".fault");
    fs::write(sidecar, "segfault-in-process").expect("a sidecar");
    let id = clap_id("tutti.fault");
    let mut without = load(&server, &File { path, id });
    assert!(without.editor().is_none());
    let ports = get(without.ports());
    let setup = Setup::new(
        SampleRate::HZ_48000,
        MaxBlock::new(Samples::new(64)).expect("a block size"),
        Layout::default_for(&ports),
    );
    let (mut controller, processor) = get(without.activate::<f32>(setup));
    assert!(controller.editor().is_none(), "active");
    let mut back = get(controller.deactivate(processor)).plugin;
    assert!(back.editor().is_none(), "deactivated");
}

/// Apple's delay, a version 2 unit, asked for together with another plugin: each load gets its own answer.
#[test]
fn an_audio_unit_loads_where_there_are_any() {
    let (plugin_files, server) = (PluginFiles::new(), server());
    let id: PluginId = "au:aufx/dely/appl".parse().expect("an id");
    let unit = server.load(id.clone(), &host());
    let mut other = load(&server, &plugin_files.shared(Format::Clap));
    if cfg!(all(target_os = "macos", feature = "au")) {
        let (mut unit, _reports) = answer(unit).unwrap_or_else(|e| panic!("load: {e}"));
        assert_eq!(unit.plugin_id(), id);
        assert_ne!(get(unit.params()).len(), 0);
        assert_eq!(get(unit.ports()).audio_outputs.len(), 1);
        get(unit.close());
    } else {
        let error = answer(unit).expect_err("no unit without the feature, or on another system");
        assert_eq!(error.kind(), ErrorKind::Unsupported, "{error}");
    }
    assert_ne!(get(other.params()).len(), 0);
}

#[test]
fn a_server_keeps_running_while_a_clone_of_it_is_left() {
    let (plugin_files, first) = (PluginFiles::new(), server());
    let (second, third) = (first.clone(), first.clone());
    drop(first);
    let mut plugin = load(&second, &plugin_files.shared(Format::Clap));
    assert_eq!(get(plugin.ports()).audio_inputs.len(), 2);
    // They are one server: what ends it through one ends it for all.
    third.kill();
    let exit = answer(second.ended()).expect("ended");
    assert_eq!(exit.cause(), ExitCause::Killed);
}

/// A failed load ends with what was to be loaded, once: the server's own failure, one of the plugin's process that the
/// client makes, here of a server that has ended, and one the client finds before it asks.
#[test]
fn a_failed_load_names_the_plugin() {
    let (plugin_files, server) = (PluginFiles::new(), server());
    let id = clap_id("com.example.absent");
    let failed = |source: &PluginSource| {
        answer(server.load(source.clone(), &host()))
            .map(drop)
            .expect_err("a load that cannot succeed")
    };
    let named = |source: &PluginSource, error: &tutti_plugin_client::Error| {
        let reason = error.reason();
        assert!(reason.starts_with("load: "), "{error}");
        let path = source.path().expect("a path").display().to_string();
        assert_eq!(reason.matches(&path).count(), 1, "{error}");
        if let Some(id) = source.id() {
            assert_eq!(reason.matches(&id.to_string()).count(), 1, "{error}");
        }
    };

    let absent = PluginSource::new(plugin_files.path("absent.clap"));
    for source in [absent.clone(), absent.clone().with_id(id.clone())] {
        let error = failed(&source);
        assert_eq!(error.kind(), ErrorKind::Io, "{error}");
        named(&source, &error);
    }

    let unnamed = PluginSource::new(plugin_files.path("absent.txt"));
    let error = failed(&unnamed);
    assert_eq!(error.kind(), ErrorKind::InvalidInput, "{error}");
    named(&unnamed, &error);

    server.kill();
    answer(server.ended()).expect("how it ended");
    let source = absent.with_id(id);
    let error = failed(&source);
    assert_eq!(error.kind(), ErrorKind::Gone, "{error}");
    named(&source, &error);
}

/// A plugin that restarts slowly: the test plugin's activation waits at a gate the test shuts, so the reply of an
/// activation is pending for as long as the test likes, and there once it opens the gate.
#[test]
fn an_activation_is_pending_while_the_plugin_is_in_it() {
    let (plugin_files, server) = (PluginFiles::new(), server());
    for format in FORMATS {
        let file = plugin_files.shared(format);
        let mut plugin = load(&server, &file);
        let layout = Layout::default_for(&get(plugin.ports()));
        let block = MaxBlock::new(Samples::new(64)).expect("a block size");
        let setup = Setup::new(SampleRate::HZ_48000, block, layout);
        let (controller, processor) = get(plugin.activate::<f32>(setup.clone()));
        let plugin = get(controller.deactivate(processor)).plugin;

        // Beside the file the loader opens, which in a macOS VST 3 bundle is the binary inside it.
        let library = if cfg!(target_os = "macos") && format == Format::Vst3 {
            file.path.join("Contents/MacOS/shared")
        } else {
            file.path.clone()
        };
        let beside = |suffix: &str| {
            let mut path = library.clone().into_os_string();
            path.push(suffix);
            PathBuf::from(path)
        };
        let (gate, waiting) = (beside(".activate-gate"), beside(".activate-waiting"));
        fs::write(&gate, []).expect("a gate");
        let mut reply = plugin.activate::<f32>(setup);
        let start = Instant::now();
        while !waiting.exists() {
            assert!(
                start.elapsed() < LIMIT,
                "{format}: the plugin never came to the gate"
            );
            thread::sleep(Duration::from_millis(2));
        }
        assert!(
            matches!(reply.try_wait(), Err(TryWaitError::Pending)),
            "{format}: answered from inside the activation"
        );

        fs::remove_file(&gate).expect("the gate opens");
        let (controller, processor) = get(reply);
        assert_eq!(controller.source(), &file.source());
        get(controller.close(processor));
    }
}
