//! The crawl of `preset-discovery.h`: each provider of the library declares its file types and
//! locations, and the host walks the locations and hands the provider each file for its presets. It
//! runs plugin code, so only a child process calls it.

use std::path::Path;

use tutti_clap::{
    Declarations, Entry, IndexerInfo, Location, MetadataReceiver, PresetFlags,
    PresetLocation as At, PresetLocationOwned, Provider, Ready, UniversalPluginId,
};
use tutti_plugin_db::{ClapId, ClassUid, PluginId};
use tutti_plugin_types::PresetLocation;

use super::found::{Found, size_of, text};
use super::has_extension;
use crate::Preset;

/// Adds the presets the library's providers know of.
pub(crate) fn crawl(entry: &Entry, found: &mut Found<'_>) {
    let Some(factory) = entry.preset_discovery_factory() else {
        return;
    };
    let indexer = IndexerInfo::new("tutti-plugin-scan").with_version(env!("CARGO_PKG_VERSION"));
    for descriptor in factory.descriptors() {
        if !found.visit() {
            return;
        }
        let descriptor = match descriptor {
            Ok(descriptor) => descriptor,
            Err(error) => {
                found.skip(None, error.to_string());
                continue;
            }
        };
        let provider = factory
            .create(&indexer, &descriptor.id)
            .and_then(Provider::init);
        match provider {
            Ok((provider, declared)) => read_declared(provider, &declared, found),
            Err(error) => found.skip(None, format!("{}: {error}", descriptor.id)),
        }
    }
}

/// Reads every location a provider declared.
fn read_declared(mut provider: Provider<Ready>, declared: &Declarations, found: &mut Found<'_>) {
    for location in &declared.locations {
        match &location.location {
            PresetLocationOwned::Plugin => {
                if found.visit() {
                    read(&mut provider, At::Plugin, location, declared, found);
                }
            }
            PresetLocationOwned::File(root) if !root.is_absolute() => found.skip(
                Some(PresetLocation::File(root.clone())),
                "the location is not an absolute path".to_owned(),
            ),
            PresetLocationOwned::File(root) => found.walk(root, |found, entry| {
                // A location that is one file is read whatever its name is; in a folder the declared types say which
                // files are presets, and a type with no extension says all of them.
                let is_preset = entry.depth() == 0
                    || declared.filetypes.iter().any(|filetype| {
                        match filetype.file_extension.as_deref() {
                            None | Some("") => true,
                            Some(extension) => has_extension(entry.path(), extension),
                        }
                    });
                if is_preset {
                    let at = At::File(entry.path());
                    read(&mut provider, at, location, declared, found);
                }
            }),
            // A kind of location this build does not know.
            _ => {}
        }
        if found.is_full() {
            return;
        }
    }
}

/// Asks the provider for the presets at `at` and adds those of the asked plugin and those that name
/// no plugin.
fn read(
    provider: &mut Provider<Ready>,
    at: At<'_>,
    location: &Location,
    declared: &Declarations,
    found: &mut Found<'_>,
) {
    let (path, owned) = match at {
        At::File(path) => (Some(path), PresetLocation::File(path.to_path_buf())),
        _ => (None, PresetLocation::Plugin),
    };
    let mut receiver = Receiver {
        found,
        path,
        location,
        declared,
        current: None,
        kept: Vec::new(),
        size: 0,
        error: None,
    };
    let answer = provider.metadata(at, &mut receiver);
    receiver.close();
    let Receiver {
        found, kept, error, ..
    } = receiver;
    match (answer, error) {
        // The provider failed on it: nothing it said of it is listed.
        (_, Some(message)) => found.skip(Some(owned), message),
        (Err(error), None) => found.skip(Some(owned), error.to_string()),
        (Ok(()), None) => {
            for preset in kept {
                found.add(preset);
            }
        }
    }
}

/// The preset the provider is telling of.
struct Current {
    preset: Preset,
    /// Whether it named any plugin.
    named: bool,
    /// Whether it named the asked one.
    asked: bool,
}

/// Collects what a provider says of one location, until it is known that the provider did not fail
/// on it.
struct Receiver<'a, 'b> {
    found: &'a mut Found<'b>,
    /// The file, or `None` for the presets inside the plugin.
    path: Option<&'a Path>,
    location: &'a Location,
    declared: &'a Declarations,
    current: Option<Current>,
    kept: Vec<Preset>,
    /// What `kept` and `current` add to the result.
    size: usize,
    error: Option<String>,
}

impl Receiver<'_, '_> {
    /// Keeps the preset that was being told of if it is the asked plugin's or names no plugin.
    fn close(&mut self) {
        // A bound that was hit inside it leaves it half told: it is not listed.
        let cut = self.found.is_full();
        let Some(current) = self.current.take() else {
            return;
        };
        if (current.asked || !current.named) && !cut {
            self.kept.push(current.preset);
        } else {
            self.size = self.size.saturating_sub(size_of(&current.preset));
        }
    }

    /// Makes room for `bytes` more of the current preset. False when the bytes are used up.
    fn charge(&mut self, bytes: usize) -> bool {
        let size = self.size.saturating_add(bytes);
        let fits = !self.found.is_full() && self.found.fits(self.kept.len(), size);
        if fits {
            self.size = size;
        }
        fits
    }

    /// Adds `value` to the current preset with `set`, if the bytes allow it.
    fn tell(&mut self, value: &str, set: impl FnOnce(&mut Preset, String)) {
        if self.current.is_some()
            && self.charge(text(value))
            && let Some(current) = &mut self.current
        {
            set(&mut current.preset, value.to_owned());
        }
    }
}

impl MetadataReceiver for Receiver<'_, '_> {
    fn on_error(&mut self, os_error: i32, message: &str) {
        let message: String = message.chars().take(1024).collect();
        self.error.get_or_insert_with(|| match os_error {
            0 => message,
            code => format!("{message} (OS error {code})"),
        });
    }

    fn begin_preset(&mut self, name: Option<&str>, load_key: Option<&str>) -> bool {
        self.close();
        // The provider is stopped as soon as one more preset could not be listed.
        if self.found.is_full() || !self.found.fits(self.kept.len() + 1, self.size) {
            return false;
        }
        let name = match name.filter(|name| !name.is_empty()) {
            Some(name) => name.to_owned(),
            None => match self.path.and_then(Path::file_stem) {
                Some(stem) => stem.to_string_lossy().into_owned(),
                None => self.location.name.clone(),
            },
        };
        let flags = self.location.flags;
        let preset = Preset {
            name,
            location: self.path.map_or(PresetLocation::Plugin, |path| {
                PresetLocation::File(path.to_path_buf())
            }),
            key: load_key.map(str::to_owned),
            plugins: Vec::new(),
            creators: Vec::new(),
            description: None,
            features: Vec::new(),
            soundpack: None,
            factory: flags.contains(PresetFlags::IS_FACTORY_CONTENT),
            user: flags.contains(PresetFlags::IS_USER_CONTENT),
            demo: flags.contains(PresetFlags::IS_DEMO_CONTENT),
            favorite: flags.contains(PresetFlags::IS_FAVORITE),
        };
        if !self.charge(size_of(&preset)) {
            return false;
        }
        self.current = Some(Current {
            preset,
            named: false,
            asked: false,
        });
        true
    }

    fn add_plugin_id(&mut self, id: &UniversalPluginId) {
        let plugin = match id.abi.as_str() {
            "clap" => ClapId::new(id.id.clone()).map(PluginId::Clap),
            // "print the id as a standard UUID" (universal-plugin-id.h).
            "vst3" => id
                .id
                .replace('-', "")
                .parse::<ClassUid>()
                .ok()
                .map(PluginId::Vst3),
            _ => None,
        };
        let asked = plugin.as_ref() == Some(&self.found.crawl.plugin);
        if let Some(current) = &mut self.current {
            current.named = true;
            current.asked |= asked;
        }
        if let Some(plugin) = plugin {
            self.tell(&plugin.to_string(), |preset, _| preset.plugins.push(plugin));
        }
    }

    fn set_soundpack_id(&mut self, id: &str) {
        let declared = self.declared.soundpacks.iter().find(|pack| pack.id == id);
        let name = declared.map_or(id, |pack| pack.name.as_str());
        self.tell(name, |preset, name| preset.soundpack = Some(name));
    }

    fn set_flags(&mut self, flags: PresetFlags) {
        if let Some(current) = &mut self.current {
            current.preset.factory = flags.contains(PresetFlags::IS_FACTORY_CONTENT);
            current.preset.user = flags.contains(PresetFlags::IS_USER_CONTENT);
            current.preset.demo = flags.contains(PresetFlags::IS_DEMO_CONTENT);
            current.preset.favorite = flags.contains(PresetFlags::IS_FAVORITE);
        }
    }

    fn add_creator(&mut self, creator: &str) {
        self.tell(creator, |preset, creator| preset.creators.push(creator));
    }

    fn set_description(&mut self, description: &str) {
        self.tell(description, |preset, text| preset.description = Some(text));
    }

    fn add_feature(&mut self, feature: &str) {
        self.tell(feature, |preset, feature| preset.features.push(feature));
    }
}
