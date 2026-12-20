//! `describe` over the format bindings' own test plugins, copied into trees built in the test, and over files that
//! are not plugins.

use tutti_plugin_db::{FailureKind, Format, MalformedKind};
use tutti_plugin_scan::{Finding, Held, MainThreadMarker, describe, plugin_file_at};

use crate::tree::{plugins, write};

/// The proof that this thread is the host's main thread.
fn main_thread() -> MainThreadMarker {
    // SAFETY: the test makes every main-thread call itself, on this thread, and no other thread holds a marker.
    unsafe { MainThreadMarker::new_unchecked() }
}

fn failure(held: &Held) -> FailureKind {
    match held.finding() {
        Finding::Failed { kind, message } => {
            assert!(message.as_deref().is_some_and(|text| !text.is_empty()));
            kind.clone()
        }
        other => panic!("not a failure: {other:?}"),
    }
}

#[cfg(feature = "clap")]
mod clap {
    use tutti_plugin_db::{ClapId, Contents, IoKind, PluginId, PluginRecord};

    use super::*;

    fn described(file: &tutti_plugin_db::PluginFile) -> Held {
        describe(file, main_thread())
    }

    fn id(text: &str) -> PluginId {
        PluginId::Clap(ClapId::new(text.to_owned()).unwrap())
    }

    /// Makes the byte of the third descriptor's name that is not text into text, wherever the library has it.
    fn readable(bytes: &mut [u8]) {
        let name = b"bad\xFFname\0";
        let mut patched = 0;
        for at in 0..bytes.len() - name.len() {
            if bytes[at..at + name.len()] == *name {
                bytes[at + 3] = b'X';
                patched += 1;
            }
        }
        assert!(
            patched > 0,
            "the plugin's third descriptor is in its library"
        );
    }

    #[test]
    fn a_libraries_descriptors_are_copied_in_the_order_of_its_factory() {
        let tmp = tempfile::tempdir().unwrap();
        let path = plugins::clap(&tmp.path().join("plugin.clap"), readable);
        let file = plugin_file_at(&path, Format::Clap).unwrap();

        let held = described(&file);

        // The descriptors of `tutti-clap-test-plugin`, as its own documentation lists them.
        let expected = Contents {
            plugins: vec![
                PluginRecord {
                    id: id("tutti.test.instrument"),
                    name: "Test Instrument".into(),
                    vendor: Some("tutti".into()),
                    version: Some("1.0".into()),
                    url: None,
                    description: Some("records what the host does".into()),
                    tags: vec!["instrument".into(), "stereo".into()],
                },
                PluginRecord {
                    id: id("tutti.test.effect"),
                    name: "Test Effect".into(),
                    vendor: None,
                    version: None,
                    url: Some("https://example.invalid/effect".into()),
                    description: None,
                    tags: vec!["audio-effect".into(), "stereo".into()],
                },
                PluginRecord {
                    id: id("tutti.test.bad-name"),
                    name: "badXname".into(),
                    vendor: None,
                    version: None,
                    url: None,
                    description: None,
                    tags: Vec::new(),
                },
            ],
            factory_flags: 0,
            notes: Vec::new(),
        };
        assert_eq!(held.finding(), &Finding::Described(expected));
        held.unload();
    }

    #[test]
    fn a_descriptor_whose_name_is_not_text_fails_the_whole_file() {
        let tmp = tempfile::tempdir().unwrap();
        let path = plugins::clap(&tmp.path().join("plugin.clap"), |_| {});
        let file = plugin_file_at(&path, Format::Clap).unwrap();

        let held = described(&file);

        assert_eq!(
            failure(&held),
            FailureKind::Malformed(MalformedKind::Descriptor)
        );
        // The module loaded, so it is held to be unloaded.
        held.unload();
    }

    #[test]
    fn an_entry_that_refuses_to_initialize_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        // The test plugin refuses `init` when the path it is given names `refuse-init`.
        let path = plugins::clap(&tmp.path().join("refuse-init.clap"), |_| {});
        let file = plugin_file_at(&path, Format::Clap).unwrap();

        assert_eq!(failure(&described(&file)), FailureKind::Refused);
    }

    #[test]
    fn a_library_of_a_clap_version_the_host_cannot_use_is_incompatible() {
        // CLAP_VERSION 1.2.10 as three little-endian u32s; major 0 is not compatible (`version.h`).
        let pattern = [1u8, 0, 0, 0, 2, 0, 0, 0, 10, 0, 0, 0];
        let tmp = tempfile::tempdir().unwrap();
        let path = plugins::clap(&tmp.path().join("old.clap"), |bytes| {
            let mut patched = 0;
            for at in 0..bytes.len() - pattern.len() {
                if bytes[at..at + pattern.len()] == pattern {
                    bytes[at] = 0;
                    patched += 1;
                }
            }
            assert!(patched > 0, "the version is in the library");
        });
        let file = plugin_file_at(&path, Format::Clap).unwrap();

        assert_eq!(failure(&described(&file)), FailureKind::Incompatible);
    }

    #[test]
    fn a_library_with_no_clap_entry_is_not_a_plugin() {
        let tmp = tempfile::tempdir().unwrap();
        // A VST 3 module is a library, and has no `clap_entry`.
        let path = tmp.path().join("other.clap");
        write(&path, &std::fs::read(plugins::vst3_library()).unwrap());
        let file = plugin_file_at(&path, Format::Clap).unwrap();

        assert_eq!(
            failure(&described(&file)),
            FailureKind::Malformed(MalformedKind::NotAPlugin)
        );
    }

    #[test]
    fn a_file_that_is_not_a_library_is_an_io_failure() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("text.clap");
        write(&path, b"not an ELF, Mach-O or PE file");
        let file = plugin_file_at(&path, Format::Clap).unwrap();

        assert!(matches!(failure(&described(&file)), FailureKind::Io(_)));
    }

    #[test]
    fn a_file_that_vanished_after_the_search_is_not_found() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("gone.clap");
        write(&path, b"module");
        let file = plugin_file_at(&path, Format::Clap).unwrap();
        std::fs::remove_file(&path).unwrap();

        assert_eq!(
            failure(&described(&file)),
            FailureKind::Io(IoKind::NotFound)
        );
    }
}

#[cfg(feature = "vst3")]
mod vst3 {
    use tutti_plugin_db::{ClassUid, Contents, PluginId, PluginRecord};

    use super::*;

    fn id(text: &str) -> PluginId {
        PluginId::Vst3(text.parse::<ClassUid>().unwrap())
    }

    #[test]
    fn a_factorys_audio_classes_are_copied_and_its_other_classes_are_not_plugins() {
        let tmp = tempfile::tempdir().unwrap();
        let bundle = plugins::vst3(&tmp.path().join("Test.vst3"));
        let file = plugin_file_at(&bundle, Format::Vst3).unwrap();

        let held = describe(&file, main_thread());

        // The classes of `tutti-vst3-test-plugin` as its documentation lists them, with their ids as Steinberg
        // prints the four words of each: 0 "Tutti Test Gain" and 2 "Tutti Test Instrument". Its controller class
        // and its compatibility class are not plugins.
        let record = |uid: &str, name: &str, tags: &[&str]| PluginRecord {
            id: id(uid),
            name: name.into(),
            vendor: Some("Tutti Test Vendor".into()),
            version: Some("1.0.0".into()),
            url: Some("https://example.invalid/tutti-test".into()),
            description: None,
            tags: tags.iter().map(|tag| (*tag).to_owned()).collect(),
        };
        let expected = Contents {
            plugins: vec![
                record(
                    "5455545449565433544553544741494E",
                    "Tutti Test Gain",
                    &["Fx"],
                ),
                record(
                    "545554544956543354455354494E5354",
                    "Tutti Test Instrument",
                    &["Instrument", "Synth"],
                ),
            ],
            // `kUnicode`.
            factory_flags: 1 << 4,
            notes: Vec::new(),
        };
        assert_eq!(held.finding(), &Finding::Described(expected));
        held.unload();
    }

    #[test]
    fn a_module_is_described_again_after_it_was_unloaded() {
        let tmp = tempfile::tempdir().unwrap();
        let bundle = plugins::vst3(&tmp.path().join("Test.vst3"));
        let file = plugin_file_at(&bundle, Format::Vst3).unwrap();

        let first = describe(&file, main_thread());
        // A second description while the first is held shares the loaded module.
        let second = describe(&file, main_thread());
        assert_eq!(second.finding(), first.finding());
        first.unload();
        second.unload();
        let third = describe(&file, main_thread());

        assert!(matches!(third.finding(), Finding::Described(_)));
        third.unload();
    }

    #[test]
    fn a_library_with_no_module_hooks_is_not_a_plugin() {
        let tmp = tempfile::tempdir().unwrap();
        // A CLAP library is a library, and has no `ModuleEntry`, `GetPluginFactory` or the like.
        let bundle =
            plugins::vst3_holding(&tmp.path().join("Other.vst3"), &plugins::clap_library());
        let file = plugin_file_at(&bundle, Format::Vst3).unwrap();

        assert_eq!(
            failure(&describe(&file, main_thread())),
            FailureKind::Malformed(MalformedKind::NotAPlugin)
        );
    }

    #[test]
    fn a_file_that_is_not_a_library_is_an_io_failure() {
        let tmp = tempfile::tempdir().unwrap();
        let bundle = tmp.path().join("Text.vst3");
        write(&crate::tree::vst3_module(&bundle, "Text"), b"not a library");
        if cfg!(target_os = "macos") {
            write(
                &bundle.join("Contents").join("Info.plist"),
                b"<plist><dict><key>CFBundleExecutable</key><string>Text</string></dict></plist>",
            );
        }
        let file = plugin_file_at(&bundle, Format::Vst3).unwrap();

        assert!(matches!(
            failure(&describe(&file, main_thread())),
            FailureKind::Io(_)
        ));
    }
}

#[cfg(not(feature = "vst3"))]
#[test]
fn a_format_this_build_has_no_binding_for_is_incompatible() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("plugin.vst3");
    write(&path, b"module");
    let mut file = crate::support::file("plugin.vst3");
    file.format = Format::Vst3;
    file.load_path = path;

    assert_eq!(
        failure(&describe(&file, main_thread())),
        FailureKind::Incompatible
    );
}

#[cfg(not(feature = "clap"))]
#[test]
fn a_clap_this_build_has_no_binding_for_is_incompatible() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("plugin.clap");
    write(&path, b"module");
    let mut file = crate::support::file("plugin.clap");
    file.load_path = path;

    assert_eq!(
        failure(&describe(&file, main_thread())),
        FailureKind::Incompatible
    );
}
