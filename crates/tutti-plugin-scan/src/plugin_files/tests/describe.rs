//! `describe` over the format bindings' own test plugins, copied into trees built in the test, and over files that
//! are not plugins.

use tutti_plugin_db::{FailureKind, Format, MalformedKind};
use tutti_rt_main_thread::MainThreadMarker;

use crate::DescribeError;
use crate::plugin_files::describe::{Described, describe};
use crate::test_support::read_at;

use crate::plugin_files::tests::tree::{plugins, write};

/// The proof that this thread is the host's main thread.
#[expect(unsafe_code, reason = "a test thread is not the process's main thread")]
fn main_thread() -> MainThreadMarker {
    // SAFETY: the test makes every main-thread call itself, on this thread, and no other thread holds a marker.
    unsafe { MainThreadMarker::new_unchecked() }
}

fn failure(loaded: &Described) -> FailureKind {
    match loaded.result() {
        Err(DescribeError { kind, message }) => {
            assert!(message.as_deref().is_some_and(|text| !text.is_empty()));
            kind.clone()
        }
        other => panic!("not a failure: {other:?}"),
    }
}

#[cfg(feature = "clap")]
mod clap {
    use tutti_plugin_db::{ClapId, IoKind, Note, PluginId, PluginRecord};

    use super::*;

    fn described(file: &tutti_plugin_db::PluginFile) -> Described {
        describe(file, main_thread())
    }

    fn id(text: &str) -> PluginId {
        PluginId::Clap(ClapId::new(text.to_owned()).unwrap())
    }

    /// The descriptors of the test plugin, as its documentation lists them.
    fn valid() -> Vec<PluginRecord> {
        vec![
            PluginRecord {
                id: id("tutti.test.instrument"),
                name: "Test Instrument".into(),
                vendor: Some("tutti".into()),
                version: Some("1.0".into()),
                url: None,
                description: Some("records what the host does".into()),
                tags: vec!["instrument".into(), "stereo".into()],
                replaces: Vec::new(),
            },
            PluginRecord {
                id: id("tutti.test.effect"),
                name: "Test Effect".into(),
                vendor: None,
                version: None,
                url: Some("https://example.invalid/effect".into()),
                description: None,
                tags: vec!["audio-effect".into(), "stereo".into()],
                replaces: Vec::new(),
            },
            PluginRecord {
                id: id("tutti.test.third"),
                name: "Test Third".into(),
                vendor: None,
                version: None,
                url: None,
                description: None,
                tags: Vec::new(),
                replaces: Vec::new(),
            },
        ]
    }

    fn contents(loaded: &Described) -> &tutti_plugin_db::Contents {
        match loaded.result() {
            Ok(contents) => contents,
            other => panic!("not a listing: {other:?}"),
        }
    }

    #[test]
    fn a_libraries_descriptors_are_copied_in_the_order_of_its_factory() {
        let tmp = tempfile::tempdir().unwrap();
        let path = plugins::clap(&tmp.path().join("plugin.clap"));
        let file = read_at(&path, Format::Clap).unwrap();

        let loaded = described(&file);

        // CLAP has no factory flags.
        assert_eq!(contents(&loaded).plugins, valid());
        assert_eq!(contents(&loaded).factory_flags, 0);
        assert!(contents(&loaded).notes.is_empty());
        loaded.unload(main_thread());
    }

    #[test]
    fn a_descriptor_that_cannot_be_read_is_skipped_and_the_others_are_listed() {
        let tmp = tempfile::tempdir().unwrap();
        // The test plugin's third descriptor has a name that is not text when its path names `bad-name`.
        let path = plugins::clap(&tmp.path().join("bad-name.clap"));
        let file = read_at(&path, Format::Clap).unwrap();

        let loaded = described(&file);

        let contents = contents(&loaded);
        assert_eq!(contents.plugins, valid()[..2]);
        let [
            Note::Skipped {
                index,
                kind,
                message,
            },
        ] = contents.notes.as_slice()
        else {
            panic!("one skipped descriptor: {:?}", contents.notes)
        };
        assert_eq!(*index, 2);
        assert_eq!(*kind, FailureKind::Malformed(MalformedKind::Descriptor));
        assert!(message.contains("UTF-8"), "{message}");
        loaded.unload(main_thread());
    }

    #[test]
    fn an_entry_that_refuses_to_initialize_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        // The test plugin refuses `init` when the path it is given names `refuse-init`.
        let path = plugins::clap(&tmp.path().join("refuse-init.clap"));
        let file = read_at(&path, Format::Clap).unwrap();

        assert_eq!(failure(&described(&file)), FailureKind::Refused);
    }

    #[test]
    fn a_library_with_no_clap_entry_is_not_a_plugin() {
        let tmp = tempfile::tempdir().unwrap();
        // A VST 3 module is a library, and has no `clap_entry`.
        let path = tmp.path().join("other.clap");
        write(&path, &std::fs::read(plugins::vst3_library()).unwrap());
        let file = read_at(&path, Format::Clap).unwrap();

        assert_eq!(
            failure(&described(&file)),
            FailureKind::Malformed(MalformedKind::NotAPlugin)
        );
    }

    #[test]
    fn a_file_that_is_not_a_library_is_not_a_plugin_on_every_os() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("text.clap");
        write(&path, b"not an ELF, Mach-O or PE file");
        let file = read_at(&path, Format::Clap).unwrap();

        assert_eq!(
            failure(&described(&file)),
            FailureKind::Malformed(MalformedKind::NotAPlugin)
        );
    }

    #[test]
    fn a_library_for_another_processor_is_incompatible() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("foreign.clap");
        write(&path, &crate::plugin_files::tests::tree::foreign_image());
        let file = read_at(&path, Format::Clap).unwrap();

        assert_eq!(failure(&described(&file)), FailureKind::Incompatible);
    }

    #[test]
    fn a_file_that_vanished_after_the_search_is_not_found() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("gone.clap");
        write(&path, b"module");
        let file = read_at(&path, Format::Clap).unwrap();
        std::fs::remove_file(&path).unwrap();

        assert_eq!(
            failure(&described(&file)),
            FailureKind::Io(IoKind::NotFound)
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_dropped_loaded_leaves_the_library_loaded_and_unload_lets_it_go() {
        let tmp = tempfile::tempdir().unwrap();
        let dropped = plugins::clap(&tmp.path().join("dropped.clap"));
        let unloaded = plugins::clap(&tmp.path().join("unloaded.clap"));
        let dropped = read_at(&dropped, Format::Clap).unwrap();
        let unloaded = read_at(&unloaded, Format::Clap).unwrap();

        let loaded = described(&dropped);
        assert!(super::mapped(&dropped.path));
        drop(loaded);
        assert!(super::mapped(&dropped.path));

        let loaded = described(&unloaded);
        assert!(super::mapped(&unloaded.path));
        loaded.unload(main_thread());
        assert!(!super::mapped(&unloaded.path));
    }
}

#[cfg(feature = "vst3")]
mod vst3 {
    use tutti_plugin_db::{ClassUid, Contents, Note, PluginId, PluginRecord};

    use super::*;

    fn id(text: &str) -> PluginId {
        PluginId::Vst3(text.parse::<ClassUid>().unwrap())
    }

    /// The audio classes of the test plugin as its documentation lists them, with their ids as Steinberg prints the
    /// four words of each: "Tutti Test Gain" and "Tutti Test Instrument". Its controller class and its
    /// compatibility class are not plugins.
    fn valid() -> Vec<PluginRecord> {
        let record = |uid: &str, name: &str, tags: &[&str]| PluginRecord {
            id: id(uid),
            name: name.into(),
            vendor: Some("Tutti Test Vendor".into()),
            version: Some("1.0.0".into()),
            url: Some("https://example.invalid/tutti-test".into()),
            description: None,
            tags: tags.iter().map(|tag| (*tag).to_owned()).collect(),
            replaces: Vec::new(),
        };
        let gain = record(
            "5455545449565433544553544741494E",
            "Tutti Test Gain",
            &["Fx"],
        );
        vec![
            PluginRecord {
                // As the module's compatibility class says.
                replaces: vec![id("00000000000000000000000000000001")],
                ..gain
            },
            record(
                "545554544956543354455354494E5354",
                "Tutti Test Instrument",
                &["Instrument", "Synth"],
            ),
        ]
    }

    #[test]
    fn a_factorys_audio_classes_are_copied_and_its_other_classes_are_not_plugins() {
        let tmp = tempfile::tempdir().unwrap();
        let bundle = plugins::vst3(&tmp.path().join("Test.vst3"));
        let file = read_at(&bundle, Format::Vst3).unwrap();

        let mut loaded = describe(&file, main_thread());
        assert!(loaded.read_replaced(main_thread()));

        let expected = Contents {
            plugins: valid(),
            // `kUnicode`.
            factory_flags: 1 << 4,
            notes: Vec::new(),
        };
        assert_eq!(loaded.result(), &Ok(expected));
        loaded.unload(main_thread());
    }

    #[test]
    fn a_broken_moduleinfo_file_is_a_note_and_the_plugins_are_listed() {
        let tmp = tempfile::tempdir().unwrap();
        let bundle = plugins::vst3(&tmp.path().join("Test.vst3"));
        let info = tutti_vst3::module_info_path(&bundle);
        std::fs::create_dir_all(info.parent().unwrap()).unwrap();
        std::fs::write(info, "{").unwrap();
        let file = read_at(&bundle, Format::Vst3).unwrap();

        let mut loaded = describe(&file, main_thread());
        assert!(loaded.read_replaced(main_thread()));

        let contents = loaded.result().as_ref().unwrap();
        assert_eq!(contents.plugins.len(), 2);
        assert!(contents.plugins.iter().all(|p| p.replaces.is_empty()));
        assert!(
            matches!(
                contents.notes[..],
                [Note::ReplacesUnread {
                    kind: FailureKind::Malformed(_),
                    ..
                }]
            ),
            "{:?}",
            contents.notes
        );
        loaded.unload(main_thread());
    }

    #[test]
    fn a_module_is_described_again_while_it_is_loaded_and_after_it_was_unloaded() {
        let tmp = tempfile::tempdir().unwrap();
        let bundle = plugins::vst3(&tmp.path().join("Test.vst3"));
        let file = read_at(&bundle, Format::Vst3).unwrap();

        let first = describe(&file, main_thread());
        let second = describe(&file, main_thread());
        assert_eq!(second.result(), first.result());
        first.unload(main_thread());
        second.unload(main_thread());
        let third = describe(&file, main_thread());

        assert!(third.result().is_ok());
        third.unload(main_thread());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_dropped_loaded_leaves_the_module_loaded_and_unload_lets_it_go() {
        let tmp = tempfile::tempdir().unwrap();
        let dropped = plugins::vst3(&tmp.path().join("Dropped.vst3"));
        let unloaded = plugins::vst3(&tmp.path().join("Unloaded.vst3"));
        let dropped = read_at(&dropped, Format::Vst3).unwrap();
        let unloaded = read_at(&unloaded, Format::Vst3).unwrap();
        let module =
            |file: &tutti_plugin_db::PluginFile| tutti_vst3::module_binary(&file.path).unwrap();

        let loaded = describe(&dropped, main_thread());
        assert!(super::mapped(&module(&dropped)));
        drop(loaded);
        assert!(super::mapped(&module(&dropped)));

        let loaded = describe(&unloaded, main_thread());
        assert!(super::mapped(&module(&unloaded)));
        loaded.unload(main_thread());
        assert!(!super::mapped(&module(&unloaded)));
    }

    #[test]
    fn a_library_with_no_module_hooks_is_not_a_plugin() {
        let tmp = tempfile::tempdir().unwrap();
        // A CLAP library is a library, and has no `ModuleEntry`, `GetPluginFactory` or the like.
        let bundle =
            plugins::vst3_holding(&tmp.path().join("Other.vst3"), &plugins::clap_library());
        let file = read_at(&bundle, Format::Vst3).unwrap();

        assert_eq!(
            failure(&describe(&file, main_thread())),
            FailureKind::Malformed(MalformedKind::NotAPlugin)
        );
    }

    #[test]
    fn a_library_for_another_processor_is_incompatible() {
        let tmp = tempfile::tempdir().unwrap();
        let bundle = tmp.path().join("Foreign.vst3");
        write(
            &crate::plugin_files::tests::tree::vst3_module(&bundle, "Foreign"),
            &crate::plugin_files::tests::tree::foreign_image(),
        );
        if cfg!(target_os = "macos") {
            write(
                &bundle.join("Contents").join("Info.plist"),
                b"<plist><dict><key>CFBundleExecutable</key><string>Foreign</string></dict></plist>",
            );
        }
        let file = read_at(&bundle, Format::Vst3).unwrap();

        assert_eq!(
            failure(&describe(&file, main_thread())),
            FailureKind::Incompatible
        );
    }

    #[test]
    fn a_file_that_is_not_a_library_is_not_a_plugin_on_every_os() {
        let tmp = tempfile::tempdir().unwrap();
        let bundle = tmp.path().join("Text.vst3");
        write(
            &crate::plugin_files::tests::tree::vst3_module(&bundle, "Text"),
            b"not a library",
        );
        if cfg!(target_os = "macos") {
            write(
                &bundle.join("Contents").join("Info.plist"),
                b"<plist><dict><key>CFBundleExecutable</key><string>Text</string></dict></plist>",
            );
        }
        let file = read_at(&bundle, Format::Vst3).unwrap();

        assert_eq!(
            failure(&describe(&file, main_thread())),
            FailureKind::Malformed(MalformedKind::NotAPlugin)
        );
    }

    /// `Foo.vst3 -> store/Foo-1.2.vst3`, whose module is named `Foo`: the layout of a versioned bundle.
    #[cfg(unix)]
    #[test]
    fn a_link_to_a_versioned_bundle_is_described_through_the_link() {
        let tmp = tempfile::tempdir().unwrap();
        let base = std::path::absolute(tmp.path()).unwrap();
        let real = base.join("store").join("Foo-1.2.vst3");
        plugins::vst3_holding_named(&real, "Foo", &plugins::vst3_library());
        std::fs::create_dir(base.join("plugins")).unwrap();
        std::os::unix::fs::symlink(&real, base.join("plugins").join("Foo.vst3")).unwrap();
        let result = crate::find_plugin_files(
            &[crate::Folder {
                path: base.join("plugins"),
                ..crate::Folder::default()
            }],
            &mut || false,
        )
        .unwrap();
        assert_eq!(result.files.len(), 1, "{result:?}");

        let loaded = describe(&result.files[0], main_thread());

        assert!(loaded.result().is_ok(), "{loaded:?}");
        loaded.unload(main_thread());
    }

    #[test]
    fn a_class_that_cannot_be_read_is_skipped_and_the_others_are_listed() {
        let tmp = tempfile::tempdir().unwrap();
        let bundle = plugins::vst3(&tmp.path().join("bad-class.vst3"));
        let file = read_at(&bundle, Format::Vst3).unwrap();

        let mut loaded = describe(&file, main_thread());
        assert!(loaded.read_replaced(main_thread()));

        let Ok(contents) = loaded.result() else {
            panic!("{loaded:?}")
        };
        assert_eq!(contents.plugins.len(), 1);
        use tutti_plugin_db::Note;
        assert!(matches!(
            contents.notes.as_slice(),
            [Note::Skipped {
                kind: FailureKind::Malformed(MalformedKind::Descriptor),
                ..
            }]
        ));
        loaded.unload(main_thread());
    }
}

/// Whether `library` is mapped into this process.
#[cfg(target_os = "linux")]
fn mapped(library: &std::path::Path) -> bool {
    let maps = std::fs::read_to_string("/proc/self/maps").unwrap();
    let library = library.to_str().unwrap();
    maps.lines().any(|line| line.ends_with(library))
}

#[cfg(not(feature = "vst3"))]
#[test]
fn a_format_this_build_has_no_binding_for_is_incompatible() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("plugin.vst3");
    write(&path, b"module");
    let mut file = crate::test_support::file("plugin.vst3");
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
    let mut file = crate::test_support::file("plugin.clap");
    file.load_path = path;

    assert_eq!(
        failure(&describe(&file, main_thread())),
        FailureKind::Incompatible
    );
}
