//! Which of VST 3's preset folders hold the user's presets.

#![cfg(feature = "vst3")]

use std::path::PathBuf;

use tutti_vst3::{Os, SearchEnv};

use super::{PresetFolder, vst3};

/// The portal's Windows table: number 1, `Documents`, is "User"; `AppData` is "User_Factory", and the two after it
/// are factory folders too.
#[test]
fn only_the_portals_first_folder_holds_the_users_presets() {
    let env = SearchEnv::default()
        .with_os(Os::Windows)
        .with_documents(r"C:\d")
        .with_app_data(r"C:\a")
        .with_program_data(r"C:\p");
    let folder = |base: &str, user| PresetFolder {
        path: PathBuf::from(format!(r"{base}\VST3 Presets")),
        user,
        factory: !user,
    };
    assert_eq!(
        vst3::folders(&env),
        [
            folder(r"C:\d", true),
            folder(r"C:\a", false),
            folder(r"C:\p", false),
        ]
    );
}
