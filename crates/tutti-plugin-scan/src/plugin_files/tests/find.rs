//! `find_plugin_files` over trees built in the test: what it finds, in which order, and what it reports skipping.

use std::path::PathBuf;

use crate::{Folder, find_plugin_files};
use tutti_plugin_db::{Format, SearchFolder, Skipped, SkippedKind};

use crate::plugin_files::tests::tree::{
    EXT, absolute, folder, make_plugin, only_format, paths_of, search, write,
};

fn rel(parts: &[&str]) -> PathBuf {
    parts.iter().collect()
}

#[test]
fn files_are_found_in_the_byte_order_of_their_names() {
    let tmp = tempfile::tempdir().unwrap();
    let base = absolute(tmp.path());
    for name in ["b", "a"] {
        make_plugin(&base.join(format!("{name}.{EXT}")));
    }
    make_plugin(&base.join("sub").join(format!("c.{EXT}")));
    make_plugin(&base.join("a-folder").join(format!("d.{EXT}")));

    let result = search(&[folder(tmp.path())]);

    assert_eq!(
        paths_of(&result, &base),
        [
            rel(&["a-folder", &format!("d.{EXT}")]),
            rel(&[&format!("a.{EXT}")]),
            rel(&[&format!("b.{EXT}")]),
            rel(&["sub", &format!("c.{EXT}")]),
        ]
    );
    assert!(result.skipped.is_empty(), "{:?}", result.skipped);
    assert_eq!(result.folders, [base]);
}

#[test]
fn a_file_records_where_it_was_found_and_a_non_plugin_is_ignored() {
    let tmp = tempfile::tempdir().unwrap();
    let base = absolute(tmp.path());
    make_plugin(&base.join(format!("x.{EXT}")));
    write(&base.join("notes.txt"), b"text");
    write(&base.join("x.clap.bak"), b"text");
    let at = Folder {
        group: 3,
        index: 9,
        ..folder(tmp.path())
    };

    let result = search(&[at]);

    assert_eq!(result.files.len(), 1);
    assert_eq!(
        result.files[0].folder,
        SearchFolder {
            path: base,
            group: 3,
            index: 9,
        }
    );
    assert!(result.skipped.is_empty());
}

#[test]
fn a_folder_that_does_not_exist_is_searched_and_skipped_as_missing() {
    let tmp = tempfile::tempdir().unwrap();
    let gone = absolute(&tmp.path().join("unmounted"));

    let result = search(&[folder(&gone)]);

    assert!(result.files.is_empty());
    assert_eq!(result.folders, std::slice::from_ref(&gone));
    assert_eq!(
        result.skipped,
        [Skipped {
            path: gone,
            kind: SkippedKind::FolderMissing
        }]
    );
}

#[test]
fn a_relative_folder_is_made_absolute() {
    let relative = rel(&["no", "such", "folder"]);

    let result = search(&[folder(&relative)]);

    assert_eq!(result.folders, [absolute(&relative)]);
    assert!(result.folders[0].is_absolute());
}

#[test]
fn a_folder_named_twice_is_searched_once_and_its_files_found_once() {
    let tmp = tempfile::tempdir().unwrap();
    let base = absolute(tmp.path());
    make_plugin(&base.join(format!("x.{EXT}")));

    let result = search(&[folder(tmp.path()), folder(tmp.path())]);

    assert_eq!(result.folders, [base]);
    assert_eq!(result.files.len(), 1);
}

#[test]
fn a_missing_folder_named_twice_is_skipped_once() {
    let tmp = tempfile::tempdir().unwrap();
    let gone = absolute(&tmp.path().join("unmounted"));

    let result = search(&[folder(&gone), folder(&gone)]);

    assert_eq!(result.folders, std::slice::from_ref(&gone));
    assert_eq!(result.skipped.len(), 1, "{:?}", result.skipped);
}

#[test]
fn a_folder_named_twice_at_other_ranks_is_searched_for_each_rank() {
    let tmp = tempfile::tempdir().unwrap();
    let base = absolute(tmp.path());
    make_plugin(&base.join(format!("x.{EXT}")));
    let ranked = |group| Folder {
        group,
        ..folder(tmp.path())
    };

    let result = search(&[ranked(2), ranked(1)]);

    // The same file by two routes is one file, under the better rank.
    assert_eq!(result.files.len(), 1);
    assert_eq!(result.files[0].folder.group, 1);
}

#[test]
fn an_extension_in_another_case_is_a_plugin_only_where_the_os_folds_case() {
    let tmp = tempfile::tempdir().unwrap();
    let base = absolute(tmp.path());
    // The VST 3 SDK's hosts compare the extension exactly on Linux and macOS, even on a case-insensitive file
    // system, and ignoring case on Windows. This search does the same, so on Windows `Quiet.VST3` is a bundle: its
    // module `Quiet.vst3`, a file with the extension, is not listed on its own.
    make_plugin(&base.join(format!("Loud.{EXT}")));
    let upper = base.join(format!("Quiet.{}", EXT.to_uppercase()));
    if EXT == "clap" {
        write(&upper, b"module");
    } else {
        crate::plugin_files::tests::tree::make_vst3(&upper);
    }

    let result = search(&[folder(tmp.path())]);

    let mut expected = vec![rel(&[&format!("Loud.{EXT}")])];
    if cfg!(windows) {
        expected.push(rel(&[&format!("Quiet.{}", EXT.to_uppercase())]));
    }
    assert_eq!(paths_of(&result, &base), expected);
    assert!(result.skipped.is_empty(), "{:?}", result.skipped);
}

#[test]
fn the_depth_limit_stops_at_the_named_folder_and_says_so() {
    let tmp = tempfile::tempdir().unwrap();
    let base = absolute(tmp.path());
    make_plugin(&base.join("a").join("b").join("c").join(format!("x.{EXT}")));
    let limited = |max_depth| Folder {
        max_depth,
        ..folder(tmp.path())
    };

    let result = search(&[limited(2)]);
    assert!(result.files.is_empty());
    assert_eq!(
        result.skipped,
        [Skipped {
            path: base.join("a").join("b").join("c"),
            kind: SkippedKind::TooDeep
        }]
    );

    let result = search(&[limited(3)]);
    assert_eq!(result.files.len(), 1);
    assert!(result.skipped.is_empty());

    let result = search(&[limited(0)]);
    assert_eq!(
        result.skipped,
        [Skipped {
            path: base.join("a"),
            kind: SkippedKind::TooDeep
        }]
    );
}

#[test]
fn the_better_ranked_route_decides_where_a_file_was_found_whatever_the_order() {
    let tmp = tempfile::tempdir().unwrap();
    let base = absolute(tmp.path());
    make_plugin(&base.join("inner").join(format!("x.{EXT}")));
    // `inner` is inside the first folder and is a folder of its own: two routes to one file.
    let outer = Folder {
        group: 2,
        index: 0,
        ..folder(tmp.path())
    };
    let inner = Folder {
        group: 1,
        index: 3,
        ..folder(&tmp.path().join("inner"))
    };

    for folders in [
        [outer.clone(), inner.clone()],
        [inner.clone(), outer.clone()],
    ] {
        let result = search(&folders);
        assert_eq!(result.files.len(), 1, "{result:?}");
        let at = &result.files[0].folder;
        assert_eq!((at.group, at.index), (1, 3));
        assert_eq!(at.path, base.join("inner"));
    }
}

#[test]
fn of_two_routes_of_one_rank_the_first_walked_stays() {
    let tmp = tempfile::tempdir().unwrap();
    let base = absolute(tmp.path());
    make_plugin(&base.join("inner").join(format!("x.{EXT}")));
    let first = folder(tmp.path());
    let second = folder(&tmp.path().join("inner"));

    let result = search(&[first, second]);

    assert_eq!(result.files.len(), 1);
    assert_eq!(result.files[0].folder.path, base);
}

#[test]
fn a_folder_looks_only_for_its_formats() {
    let tmp = tempfile::tempdir().unwrap();
    let base = absolute(tmp.path());
    make_plugin(&base.join(format!("x.{EXT}")));
    let none = Folder {
        formats: Vec::new(),
        ..folder(tmp.path())
    };

    assert!(search(&[none]).files.is_empty());
    let all = search(&[folder(tmp.path())]);
    assert_eq!(
        only_format(&all),
        if EXT == "clap" {
            Format::Clap
        } else {
            Format::Vst3
        }
    );
}

#[cfg(feature = "vst3")]
mod vst3 {
    use super::*;
    use crate::plugin_files::tests::tree::make_vst3;

    #[test]
    fn a_bundle_with_a_module_is_a_file_and_is_not_entered() {
        let tmp = tempfile::tempdir().unwrap();
        let base = absolute(tmp.path());
        let bundle = base.join("Synth.vst3");
        make_vst3(&bundle);
        make_vst3(&bundle.join("Contents").join("Resources").join("Inner.vst3"));

        let result = search(&[folder(tmp.path())]);

        assert_eq!(paths_of(&result, &base), [rel(&["Synth.vst3"])]);
        assert_eq!(result.files[0].format, Format::Vst3);
        assert!(result.skipped.is_empty(), "{:?}", result.skipped);
    }

    #[test]
    fn a_folder_named_like_a_bundle_without_a_module_is_skipped_and_entered() {
        let tmp = tempfile::tempdir().unwrap();
        let base = absolute(tmp.path());
        let vendor = base.join("Vendor.vst3");
        make_vst3(&vendor.join("Synth.vst3"));
        write(&vendor.join("readme.txt"), b"text");

        let result = search(&[folder(tmp.path())]);

        assert_eq!(
            paths_of(&result, &base),
            [rel(&["Vendor.vst3", "Synth.vst3"])]
        );
        assert_eq!(
            result.skipped,
            [Skipped {
                path: vendor,
                kind: SkippedKind::NoModuleForArch
            }]
        );
    }

    #[cfg(not(windows))]
    #[test]
    fn a_vst3_file_is_not_a_plugin_where_a_bundle_is_the_only_form() {
        let tmp = tempfile::tempdir().unwrap();
        write(&tmp.path().join("old.vst3"), b"module");

        let result = search(&[folder(tmp.path())]);

        assert!(result.files.is_empty());
        assert!(result.skipped.is_empty());
    }

    #[cfg(windows)]
    #[test]
    fn a_vst3_file_is_a_plugin_on_windows() {
        let tmp = tempfile::tempdir().unwrap();
        let base = absolute(tmp.path());
        write(&base.join("old.vst3"), b"module");

        let result = search(&[folder(tmp.path())]);

        assert_eq!(paths_of(&result, &base), [rel(&["old.vst3"])]);
    }

    #[test]
    fn a_folder_named_like_a_bundle_keeps_to_the_depth_limit() {
        let tmp = tempfile::tempdir().unwrap();
        let base = absolute(tmp.path());
        let vendor = base.join("Vendor.vst3");
        make_vst3(&vendor.join("Synth.vst3"));
        let shallow = Folder {
            max_depth: 0,
            ..folder(tmp.path())
        };

        let result = search(&[shallow]);

        assert!(result.files.is_empty());
        assert!(result.skipped.contains(&Skipped {
            path: vendor,
            kind: SkippedKind::TooDeep
        }));
    }

    #[cfg(unix)]
    #[test]
    fn a_link_to_a_versioned_bundle_is_found_through_the_link() {
        use crate::plugin_files::tests::tree::make_vst3_named;

        let tmp = tempfile::tempdir().unwrap();
        let base = absolute(tmp.path());
        let real = base.join("store").join("Foo-1.2.vst3");
        // The module is named after the link `Foo.vst3`, which is what a loader is given.
        make_vst3_named(&real, "Foo");
        std::fs::create_dir(base.join("plugins")).unwrap();
        std::os::unix::fs::symlink(&real, base.join("plugins").join("Foo.vst3")).unwrap();

        let result = search(&[folder(&base.join("plugins"))]);

        assert_eq!(result.files.len(), 1, "{result:?}");
        assert_eq!(
            result.files[0].load_path,
            base.join("plugins").join("Foo.vst3")
        );
        assert_eq!(result.files[0].path, std::fs::canonicalize(&real).unwrap());
        assert!(result.skipped.is_empty(), "{:?}", result.skipped);
    }
}

#[cfg(all(feature = "clap", not(target_os = "macos")))]
mod clap_files {
    use super::*;

    #[test]
    fn a_clap_folder_is_entered_like_any_folder() {
        let tmp = tempfile::tempdir().unwrap();
        let base = absolute(tmp.path());
        write(&base.join("Vendor.clap").join("Synth.clap"), b"module");

        let result = search(&[folder(tmp.path())]);

        assert_eq!(
            paths_of(&result, &base),
            [rel(&["Vendor.clap", "Synth.clap"])]
        );
        assert_eq!(result.files[0].format, Format::Clap);
        assert!(result.skipped.is_empty());
    }
}

#[cfg(all(feature = "clap", target_os = "macos"))]
mod clap_bundles {
    use super::*;

    #[test]
    fn a_clap_bundle_is_a_file_and_is_not_entered_and_a_clap_file_is_not_a_module() {
        let tmp = tempfile::tempdir().unwrap();
        let base = absolute(tmp.path());
        crate::plugin_files::tests::tree::make_clap(&base.join("Synth.clap"));
        crate::plugin_files::tests::tree::make_clap(
            &base.join("Synth.clap").join("Contents").join("Inner.clap"),
        );
        write(&base.join("flat.clap"), b"module");

        let result = search(&[folder(tmp.path())]);

        assert_eq!(paths_of(&result, &base), [rel(&["Synth.clap"])]);
        assert!(result.skipped.is_empty(), "{:?}", result.skipped);
    }
}

#[cfg(unix)]
mod links {
    use std::os::unix::fs::symlink;

    use super::*;

    #[test]
    fn a_link_to_a_plugin_is_found_by_its_own_name_and_keeps_its_extension() {
        let tmp = tempfile::tempdir().unwrap();
        let base = absolute(tmp.path());
        let target = base.join("store").join(format!("Foo.{EXT}"));
        make_plugin(&target);
        std::fs::create_dir(base.join("plugins")).unwrap();
        // The link's name decides the format, not the target's.
        let link = base.join("plugins").join(format!("Foo.{EXT}"));
        symlink(&target, &link).unwrap();

        let result = search(&[folder(&base.join("plugins"))]);

        assert_eq!(result.files.len(), 1, "{result:?}");
        assert_eq!(result.files[0].load_path, link);
        assert_eq!(
            result.files[0].path,
            std::fs::canonicalize(&target).unwrap()
        );
    }

    #[test]
    fn a_link_that_loops_back_ends_the_walk_there() {
        let tmp = tempfile::tempdir().unwrap();
        let base = absolute(tmp.path());
        make_plugin(&base.join(format!("x.{EXT}")));
        symlink(&base, base.join("again")).unwrap();

        let result = search(&[folder(tmp.path())]);

        assert_eq!(paths_of(&result, &base), [rel(&[&format!("x.{EXT}")])]);
        assert!(result.skipped.is_empty(), "{:?}", result.skipped);
    }

    #[test]
    fn a_link_to_a_folder_is_entered_once() {
        let tmp = tempfile::tempdir().unwrap();
        let base = absolute(tmp.path());
        make_plugin(&base.join("store").join(format!("x.{EXT}")));
        symlink(base.join("store"), base.join("also-store")).unwrap();

        let result = search(&[folder(tmp.path())]);

        // `also-store` is met first, in name order: its route is the one kept.
        assert_eq!(
            paths_of(&result, &base),
            [rel(&["also-store", &format!("x.{EXT}")])]
        );
    }

    #[test]
    fn a_dangling_link_is_skipped_as_dangling() {
        let tmp = tempfile::tempdir().unwrap();
        let base = absolute(tmp.path());
        let link = base.join(format!("gone.{EXT}"));
        symlink(base.join("nowhere"), &link).unwrap();

        let result = search(&[folder(tmp.path())]);

        assert!(result.files.is_empty());
        assert_eq!(
            result.skipped,
            [Skipped {
                path: link,
                kind: SkippedKind::Dangling
            }]
        );
    }

    #[test]
    fn a_symlinked_folder_walks_its_route_and_files_are_keyed_by_the_target() {
        let tmp = tempfile::tempdir().unwrap();
        let base = absolute(tmp.path());
        make_plugin(&base.join("data").join(format!("x.{EXT}")));
        symlink(base.join("data"), base.join("home")).unwrap();

        let result = search(&[folder(&base.join("home"))]);

        assert_eq!(result.files.len(), 1);
        let file = &result.files[0];
        assert_eq!(file.load_path, base.join("home").join(format!("x.{EXT}")));
        assert_eq!(
            file.path,
            std::fs::canonicalize(base.join("data").join(format!("x.{EXT}"))).unwrap()
        );
        assert_eq!(file.folder.path, base.join("home"));
        assert_eq!(result.folders, [base.join("home")]);
    }

    #[test]
    fn a_folder_the_search_may_not_read_is_skipped_and_the_rest_is_found() {
        use std::os::unix::fs::PermissionsExt;

        use tutti_plugin_db::IoKind;

        /// Gives the folder its mode back so the temporary tree can be removed.
        struct Restore(PathBuf);
        impl Drop for Restore {
            fn drop(&mut self) {
                std::fs::set_permissions(&self.0, std::fs::Permissions::from_mode(0o755)).unwrap();
            }
        }

        let tmp = tempfile::tempdir().unwrap();
        let base = absolute(tmp.path());
        make_plugin(&base.join(format!("x.{EXT}")));
        let locked = base.join("locked");
        std::fs::create_dir(&locked).unwrap();
        let _restore = Restore(locked.clone());
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();

        let result = search(&[folder(tmp.path())]);

        assert_eq!(result.files.len(), 1);
        assert_eq!(
            result.skipped,
            [Skipped {
                path: locked,
                kind: SkippedKind::Unreadable(IoKind::PermissionDenied)
            }]
        );
    }
}

#[cfg(all(target_os = "linux", feature = "clap"))]
#[test]
fn a_name_that_is_not_text_is_skipped_as_such() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    let tmp = tempfile::tempdir().unwrap();
    let base = absolute(tmp.path());
    let bad = base.join(OsStr::from_bytes(b"caf\xe9.clap"));
    write(&bad, b"module");
    write(&base.join("good.clap"), b"module");

    let result = search(&[folder(tmp.path())]);

    assert_eq!(paths_of(&result, &base), [rel(&["good.clap"])]);
    assert_eq!(
        result.skipped,
        [Skipped {
            path: bad,
            kind: SkippedKind::NotUtf8
        }]
    );
}

#[test]
fn a_cancelled_search_stops_at_the_next_entry_and_yields_nothing() {
    let tmp = tempfile::tempdir().unwrap();
    for name in ["a", "b", "c", "d"] {
        make_plugin(&tmp.path().join(format!("{name}.{EXT}")));
    }
    let mut asked = 0;

    let found = find_plugin_files(&[folder(tmp.path())], &mut || {
        asked += 1;
        asked == 2
    });

    assert_eq!(found, None, "a part of a search is no result");
    assert_eq!(asked, 2, "nothing after the cancellation is walked");
}
