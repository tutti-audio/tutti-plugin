//! The standard folders: each binding's folders in its own order, with the groups scan ranks them by.

use std::path::PathBuf;

use tutti_plugin_db::Format;
use tutti_plugin_scan::{Folder, standard_folders};

/// `(group, index, folder)` of each folder.
fn listed(folders: Vec<Folder>) -> Vec<(u8, u16, PathBuf)> {
    folders
        .into_iter()
        .map(|folder| (folder.group, folder.index, folder.path))
        .collect()
}

#[cfg(feature = "clap")]
mod clap {
    use tutti_clap::{Os, SearchEnv};

    use super::*;
    use tutti_plugin_scan::clap_folders;

    #[test]
    fn clap_path_ranks_before_the_users_folder_and_the_machines() {
        let env = SearchEnv {
            os: Os::Linux,
            home: Some("/home/ada".into()),
            // The relative entry is dropped by the binding.
            clap_path: Some("/opt/a:/opt/b:relative".into()),
            ..SearchEnv::default()
        };

        assert_eq!(
            listed(clap_folders(&env)),
            [
                (1, 0, "/opt/a".into()),
                (1, 1, "/opt/b".into()),
                (2, 2, "/home/ada/.clap".into()),
                (3, 3, "/usr/lib/clap".into()),
            ]
        );
    }

    #[test]
    fn windows_has_a_users_folder_and_a_machines() {
        let env = SearchEnv {
            os: Os::Windows,
            local_app_data: Some(r"C:\Users\ada\AppData\Local".into()),
            common_program_files: Some(r"C:\Program Files\Common Files".into()),
            ..SearchEnv::default()
        };

        assert_eq!(
            listed(clap_folders(&env)),
            [
                (
                    2,
                    0,
                    r"C:\Users\ada\AppData\Local\Programs\Common\CLAP".into()
                ),
                (3, 1, r"C:\Program Files\Common Files\CLAP".into()),
            ]
        );
    }

    #[test]
    fn a_clap_folder_is_searched_for_clap_alone() {
        let env = SearchEnv {
            os: Os::Linux,
            ..SearchEnv::default()
        };

        let folders = clap_folders(&env);

        assert!(!folders.is_empty());
        for folder in folders {
            assert_eq!(folder.formats, [Format::Clap]);
            assert_eq!(folder.max_depth, Folder::default().max_depth);
        }
    }
}

#[cfg(feature = "vst3")]
mod vst3 {
    use tutti_vst3::{Os, SearchEnv};

    use super::*;
    use tutti_plugin_scan::vst3_folders;

    #[test]
    fn the_portals_folders_keep_its_numbers_across_the_levels() {
        let env = SearchEnv::default()
            .with_os(Os::Linux)
            .with_home("/home/ada")
            .with_app_dir("/opt/daw");

        // The portal numbers Linux's global folders 2 to 5: `/usr/lib64/vst3` ranks before `/usr/lib/vst3`.
        assert_eq!(
            listed(vst3_folders(&env)),
            [
                (1, 1, "/home/ada/.vst3".into()),
                (2, 2, "/usr/lib64/vst3".into()),
                (2, 3, "/usr/lib/vst3".into()),
                (2, 4, "/usr/local/lib64/vst3".into()),
                (2, 5, "/usr/local/lib/vst3".into()),
                (3, 6, "/opt/daw/vst3".into()),
            ]
        );
    }

    #[test]
    fn a_folder_left_out_for_an_unset_variable_leaves_a_gap() {
        let env = SearchEnv::default()
            .with_os(Os::Linux)
            .with_app_dir("/opt/daw");

        let numbers: Vec<_> = listed(vst3_folders(&env))
            .into_iter()
            .map(|(group, index, _)| (group, index))
            .collect();

        assert_eq!(numbers, [(2, 2), (2, 3), (2, 4), (2, 5), (3, 6)]);
    }

    #[test]
    fn a_vst3_folder_is_searched_for_vst3_alone() {
        let env = SearchEnv::default().with_os(Os::Windows);

        for folder in vst3_folders(&env) {
            assert_eq!(folder.formats, [Format::Vst3]);
        }
    }
}

#[test]
fn the_standard_folders_of_a_process_name_one_format_each_and_clap_comes_first() {
    let formats: Vec<_> = standard_folders()
        .into_iter()
        .map(|folder| folder.formats)
        .collect();

    assert!(formats.iter().all(|formats| formats.len() == 1));
    let flat: Vec<Format> = formats.into_iter().flatten().collect();
    let first_vst3 = flat.iter().position(|f| *f == Format::Vst3);
    let last_clap = flat.iter().rposition(|f| *f == Format::Clap);
    if let (Some(first_vst3), Some(last_clap)) = (first_vst3, last_clap) {
        assert!(last_clap < first_vst3);
    }
    assert_eq!(
        flat.contains(&Format::Clap),
        cfg!(feature = "clap"),
        "a binding's folders are there when it is built"
    );
}

#[test]
fn a_default_folder_ranks_before_every_standard_folder() {
    let default = Folder::default();

    assert_eq!(
        (default.group, default.index, default.max_depth),
        (0, 0, 32)
    );
    assert!(default.path.as_os_str().is_empty());
    assert!(
        standard_folders()
            .iter()
            .all(|folder| folder.group > default.group)
    );
}
