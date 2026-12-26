//! The `.vstpreset` files of a plugin: `<folder>/<company>/<plugin name>/` in each preset folder.
//! Reading them runs no plugin code.

use std::fs::File;

use tutti_plugin_db::{PluginId, PluginRecord};
use tutti_plugin_types::PresetLocation;
use tutti_vst3::{PresetFile, SearchEnv, preset_folder_name, preset_folders};

use super::found::Found;
use super::{PresetFolder, has_extension};
use crate::{CancelHandle, Preset};

/// The extension the portal's "Preset Format" page gives: "The file extension has to be
/// .vstpreset".
const EXTENSION: &str = "vstpreset";

/// The portal's preset folders of `env`, in its order.
pub(crate) fn folders(env: &SearchEnv) -> Vec<PresetFolder> {
    preset_folders(env)
        .into_iter()
        .map(|folder| {
            // Number 1 of each OS's table is the one the portal calls "User"; the others hold factory presets,
            // the user's "User_Factory" among them.
            let user = folder.index == 1;
            PresetFolder {
                path: folder.path,
                user,
                factory: !user,
            }
        })
        .collect()
}

/// Adds the presets of `plugin` that are in `folders`: the files whose header names its class.
/// Stops early when `cancel` is cancelled.
pub(crate) fn search(
    folders: &[PresetFolder],
    plugin: &PluginRecord,
    cancel: &CancelHandle,
    found: &mut Found<'_>,
) {
    let PluginId::Vst3(class) = &plugin.id else {
        return;
    };
    let company = plugin.vendor.as_deref().and_then(preset_folder_name);
    let (Some(company), Some(name)) = (company, preset_folder_name(&plugin.name)) else {
        return;
    };
    for folder in folders {
        let root = folder.path.join(&company).join(&name);
        // A walk of nothing but folders calls no closure, so the handle is read before each folder too.
        if found.is_full() || cancel.is_cancelled() {
            return;
        }
        found.walk(&root, |found, entry| {
            let path = entry.path();
            if cancel.is_cancelled() || !has_extension(path, EXTENSION) {
                return;
            }
            let location = PresetLocation::File(path.to_path_buf());
            let read = File::open(path)
                .map_err(|error| error.to_string())
                .and_then(|file| {
                    PresetFile::read_class_id(file).map_err(|error| error.to_string())
                });
            match read {
                Ok(id) if id.to_string().parse() == Ok(*class) => found.add(Preset {
                    name: path
                        .file_stem()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .into_owned(),
                    location,
                    key: None,
                    plugins: vec![plugin.id.clone()],
                    creators: Vec::new(),
                    description: None,
                    features: Vec::new(),
                    soundpack: None,
                    factory: folder.factory,
                    user: folder.user,
                    demo: false,
                    favorite: false,
                }),
                // Another plugin's.
                Ok(_) => {}
                Err(reason) => found.skip(Some(location), reason),
            }
        });
    }
}
