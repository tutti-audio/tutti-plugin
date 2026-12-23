//! The fingerprint a search reads: the module file's stamp and its companions', each changing on its own.

use tutti_plugin_db::Format;
use tutti_plugin_scan::{PluginFileError, plugin_file_at};

use crate::plugin_files::tree::{EXT, make_plugin, set_mtime, write};

fn format() -> Format {
    if EXT == "clap" {
        Format::Clap
    } else {
        Format::Vst3
    }
}

#[test]
fn a_new_size_changes_the_module_stamp_and_the_fingerprint() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join(format!("x.{EXT}"));
    let module = make_plugin(&path);
    set_mtime(&module, 1_000_000);
    let before = plugin_file_at(&path, format()).unwrap().fingerprint;

    write(&module, b"a longer module");
    set_mtime(&module, 1_000_000);
    let after = plugin_file_at(&path, format()).unwrap().fingerprint;

    assert_ne!(after.module.size, before.module.size);
    assert_eq!(after.module.modified, before.module.modified);
    assert!(!after.matches(&before));
}

#[test]
fn a_new_modification_time_alone_changes_the_fingerprint() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join(format!("x.{EXT}"));
    let module = make_plugin(&path);
    set_mtime(&module, 1_000_000);
    let before = plugin_file_at(&path, format()).unwrap().fingerprint;

    // An older date of the same size: a downgrade restored with its build time.
    set_mtime(&module, 900_000);
    let after = plugin_file_at(&path, format()).unwrap().fingerprint;

    assert_eq!(after.module.size, before.module.size);
    assert_ne!(after.module.modified, before.module.modified);
    assert!(!after.matches(&before));
}

#[test]
fn an_untouched_file_matches_its_earlier_fingerprint() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join(format!("x.{EXT}"));
    set_mtime(&make_plugin(&path), 1_000_000);

    let first = plugin_file_at(&path, format()).unwrap().fingerprint;
    let second = plugin_file_at(&path, format()).unwrap().fingerprint;

    assert_eq!(first, second);
    assert!(second.matches(&first));
}

#[cfg(unix)]
#[test]
fn a_file_replaced_by_a_rename_has_another_identity_and_change_time() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join(format!("x.{EXT}"));
    let module = make_plugin(&path);
    set_mtime(&module, 1_000_000);
    let before = plugin_file_at(&path, format()).unwrap().fingerprint;

    // Same size, same modification time: a `cp -p` of another build moved into place.
    let other = tmp.path().join("other");
    write(&other, b"module");
    set_mtime(&other, 1_000_000);
    std::fs::rename(&other, &module).unwrap();
    let after = plugin_file_at(&path, format()).unwrap().fingerprint;

    assert_eq!(after.module.size, before.module.size);
    assert_eq!(after.module.modified, before.module.modified);
    assert!(before.module.identity.is_some() && after.module.identity.is_some());
    assert_ne!(after.module.identity, before.module.identity);
    assert!(!after.matches(&before));
}

#[cfg(windows)]
#[test]
fn a_file_replaced_by_a_rename_has_another_creation_time() {
    use std::fs::FileTimes;
    use std::os::windows::fs::FileTimesExt;
    use std::time::{Duration, SystemTime};

    let created = |path: &std::path::Path, secs: u64| {
        let times =
            FileTimes::new().set_created(SystemTime::UNIX_EPOCH + Duration::from_secs(secs));
        std::fs::File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_times(times)
            .unwrap();
    };
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join(format!("x.{EXT}"));
    let module = make_plugin(&path);
    created(&module, 1_000_000);
    set_mtime(&module, 1_000_000);
    let before = plugin_file_at(&path, format()).unwrap().fingerprint;

    // Same size, same modification time: a copy of another build that kept the date and was renamed into place.
    let other = tmp.path().join("other");
    write(&other, b"module");
    created(&other, 2_000_000);
    set_mtime(&other, 1_000_000);
    std::fs::rename(&other, &module).unwrap();
    let after = plugin_file_at(&path, format()).unwrap().fingerprint;

    assert_eq!(after.module.size, before.module.size);
    assert_eq!(after.module.modified, before.module.modified);
    assert_ne!(after.module.changed, before.module.changed);
    assert!(!after.matches(&before));
}

#[cfg(feature = "vst3")]
mod bundles {
    use super::*;
    use crate::plugin_files::tree::make_vst3;

    const PLIST: &str = "Info.plist";

    fn bundle() -> (tempfile::TempDir, std::path::PathBuf, std::path::PathBuf) {
        let tmp = tempfile::tempdir().unwrap();
        let bundle = tmp.path().join("Synth.vst3");
        let module = make_vst3(&bundle);
        set_mtime(&module, 1_000_000);
        (tmp, bundle, module)
    }

    #[test]
    fn the_module_is_stamped_and_not_the_bundle_folder() {
        let (_tmp, bundle, module) = bundle();

        let file = plugin_file_at(&bundle, Format::Vst3).unwrap();

        assert_eq!(file.fingerprint.module.size, 6, "the module is `module`");
        assert_eq!(
            file.fingerprint.module.modified.unwrap().secs,
            1_000_000,
            "{}",
            module.display()
        );
        assert!(file.fingerprint.companions.is_empty());
    }

    #[test]
    fn a_new_info_plist_changes_its_stamp_and_not_the_modules() {
        let (_tmp, bundle, _module) = bundle();
        let plist = bundle.join("Contents").join(PLIST);
        write(&plist, b"<plist/>");
        set_mtime(&plist, 2_000_000);
        let before = plugin_file_at(&bundle, Format::Vst3).unwrap().fingerprint;

        set_mtime(&plist, 2_500_000);
        let after = plugin_file_at(&bundle, Format::Vst3).unwrap().fingerprint;

        assert_eq!(after.module, before.module);
        assert_ne!(after.companions[PLIST], before.companions[PLIST]);
        assert!(!after.matches(&before));
    }

    #[test]
    fn a_new_module_changes_its_stamp_and_not_the_info_plists() {
        let (_tmp, bundle, module) = bundle();
        let plist = bundle.join("Contents").join(PLIST);
        write(&plist, b"<plist/>");
        let before = plugin_file_at(&bundle, Format::Vst3).unwrap().fingerprint;

        write(&module, b"another module");
        let after = plugin_file_at(&bundle, Format::Vst3).unwrap().fingerprint;

        assert_ne!(after.module, before.module);
        assert_eq!(after.companions, before.companions);
        assert!(!after.matches(&before));
    }

    #[test]
    fn an_info_plist_that_appears_is_a_difference() {
        let (_tmp, bundle, _module) = bundle();
        let before = plugin_file_at(&bundle, Format::Vst3).unwrap().fingerprint;

        write(&bundle.join("Contents").join(PLIST), b"<plist/>");
        let after = plugin_file_at(&bundle, Format::Vst3).unwrap().fingerprint;

        assert_eq!(after.companions.keys().collect::<Vec<_>>(), [PLIST]);
        assert!(!after.matches(&before));
    }

    #[test]
    fn a_bundle_without_a_module_for_this_os_has_no_fingerprint() {
        let tmp = tempfile::tempdir().unwrap();
        let bundle = tmp.path().join("Synth.vst3");
        write(
            &bundle.join("Contents").join("Resources").join("a.txt"),
            b"x",
        );

        let error = plugin_file_at(&bundle, Format::Vst3).unwrap_err();

        assert!(matches!(error, PluginFileError::NoModuleForArch), "{error}");
    }
}

/// Where the OS loads a bundle's binary the plist names; elsewhere a CLAP plugin is the file itself.
#[cfg(all(feature = "clap", target_os = "macos"))]
#[test]
fn a_clap_bundles_module_is_the_one_its_info_plist_names() {
    let tmp = tempfile::tempdir().unwrap();
    let bundle = tmp.path().join("Synth.clap");
    write(
        &bundle.join("Contents").join("MacOS").join("Named"),
        b"named module",
    );
    write(
        &bundle.join("Contents").join("Info.plist"),
        b"<plist><dict><key>CFBundleExecutable</key><string>Named</string></dict></plist>",
    );

    let file = plugin_file_at(&bundle, Format::Clap).unwrap();

    assert_eq!(file.fingerprint.module.size, 12);
    assert!(file.fingerprint.companions.contains_key("Info.plist"));
}

#[test]
fn a_path_that_is_not_there_is_an_io_error() {
    let tmp = tempfile::tempdir().unwrap();

    let error = plugin_file_at(tmp.path().join(format!("none.{EXT}")), format()).unwrap_err();

    match error {
        PluginFileError::Io(error) => assert_eq!(error.kind(), std::io::ErrorKind::NotFound),
        other => panic!("{other}"),
    }
}

#[cfg(unix)]
#[test]
fn a_link_without_a_target_is_dangling() {
    let tmp = tempfile::tempdir().unwrap();
    let link = tmp.path().join(format!("gone.{EXT}"));
    std::os::unix::fs::symlink(tmp.path().join("nowhere"), &link).unwrap();

    let error = plugin_file_at(&link, format()).unwrap_err();

    assert!(matches!(error, PluginFileError::Dangling), "{error}");
}

#[test]
fn a_file_is_ranked_first_under_its_own_folder() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join(format!("x.{EXT}"));
    make_plugin(&path);

    let file = plugin_file_at(&path, format()).unwrap();

    assert_eq!((file.folder.group, file.folder.index), (0, 0));
    assert_eq!(file.folder.path, tmp.path());
    assert_eq!(file.load_path, path);
    assert_eq!(file.format, format());
}

#[cfg(unix)]
#[test]
fn a_relative_path_is_made_absolute_with_its_folder_as_the_folder() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join(format!("x.{EXT}"));
    make_plugin(&path);
    // The same file named from the working directory: up to the file system's folder, then down.
    let up = std::env::current_dir().unwrap().components().count() - 1;
    let mut relative = std::path::PathBuf::new();
    for _ in 0..up {
        relative.push("..");
    }
    relative.push(path.strip_prefix("/").unwrap());
    assert!(relative.is_relative());

    let file = plugin_file_at(&relative, format()).unwrap();

    assert!(file.load_path.is_absolute(), "{:?}", file.load_path);
    assert!(file.folder.path.is_absolute(), "{:?}", file.folder.path);
    assert_eq!(file.path, std::fs::canonicalize(&path).unwrap());
    assert_eq!(std::fs::canonicalize(&file.load_path).unwrap(), file.path);
    assert_eq!(
        std::fs::canonicalize(&file.folder.path).unwrap(),
        std::fs::canonicalize(tmp.path()).unwrap()
    );
}

#[cfg(not(feature = "vst3"))]
#[test]
fn a_format_without_a_binding_is_unsupported() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("x.vst3");
    make_plugin(&path);

    let error = plugin_file_at(&path, Format::Vst3).unwrap_err();

    assert!(
        matches!(error, PluginFileError::Unsupported(Format::Vst3)),
        "{error}"
    );
}

#[cfg(not(feature = "clap"))]
#[test]
fn a_clap_without_a_binding_is_unsupported() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("x.clap");
    write(&path, b"module");

    let error = plugin_file_at(&path, Format::Clap).unwrap_err();

    assert!(
        matches!(error, PluginFileError::Unsupported(Format::Clap)),
        "{error}"
    );
}
