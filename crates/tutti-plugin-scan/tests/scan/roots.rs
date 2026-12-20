//! The standard roots: each binding's folders in its own order, with the groups scan ranks them by.

use std::path::PathBuf;

use tutti_plugin_db::Format;
use tutti_plugin_scan::{Root, standard_roots_from_process};

/// `(group, index, folder)` of each root.
fn listed(roots: Vec<Root>) -> Vec<(u8, u16, PathBuf)> {
    roots
        .into_iter()
        .map(|root| (root.group, root.index, root.path))
        .collect()
}

#[cfg(feature = "clap")]
mod clap {
    use tutti_clap::search::{Os, SearchEnv};

    use super::*;
    use tutti_plugin_scan::clap_roots;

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
            listed(clap_roots(&env)),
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
            listed(clap_roots(&env)),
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
    fn a_clap_root_is_searched_for_clap_alone() {
        let env = SearchEnv {
            os: Os::Linux,
            ..SearchEnv::default()
        };

        let roots = clap_roots(&env);

        assert!(!roots.is_empty());
        for root in roots {
            assert_eq!(root.formats, [Format::Clap]);
            assert_eq!(root.max_depth, Root::default().max_depth);
        }
    }
}

#[cfg(feature = "vst3")]
mod vst3 {
    use tutti_vst3::search::{Os, SearchEnv};

    use super::*;
    use tutti_plugin_scan::vst3_roots;

    #[test]
    fn the_portals_folders_keep_its_numbers_across_the_levels() {
        let env = SearchEnv {
            os: Os::Linux,
            home: Some("/home/ada".into()),
            app_dir: Some("/opt/daw".into()),
            ..SearchEnv::default()
        };

        // The portal numbers Linux's global folders 2 to 5: `/usr/lib64/vst3` ranks before `/usr/lib/vst3`.
        assert_eq!(
            listed(vst3_roots(&env)),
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
        let env = SearchEnv {
            os: Os::Linux,
            app_dir: Some("/opt/daw".into()),
            ..SearchEnv::default()
        };

        let numbers: Vec<_> = listed(vst3_roots(&env))
            .into_iter()
            .map(|(group, index, _)| (group, index))
            .collect();

        assert_eq!(numbers, [(2, 2), (2, 3), (2, 4), (2, 5), (3, 6)]);
    }

    #[test]
    fn a_vst3_root_is_searched_for_vst3_alone() {
        let env = SearchEnv {
            os: Os::Windows,
            ..SearchEnv::default()
        };

        for root in vst3_roots(&env) {
            assert_eq!(root.formats, [Format::Vst3]);
        }
    }
}

#[test]
fn the_standard_roots_of_a_process_name_one_format_each_and_clap_comes_first() {
    let formats: Vec<_> = standard_roots_from_process()
        .into_iter()
        .map(|root| root.formats)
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
fn a_default_root_ranks_before_every_standard_root() {
    let default = Root::default();

    assert_eq!(
        (default.group, default.index, default.max_depth),
        (0, 0, 32)
    );
    assert!(default.path.as_os_str().is_empty());
    assert!(
        standard_roots_from_process()
            .iter()
            .all(|root| root.group > default.group)
    );
}
