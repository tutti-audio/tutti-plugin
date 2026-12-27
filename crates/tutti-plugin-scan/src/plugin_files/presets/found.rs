//! What a search for presets has found so far, within its bounds.

use std::path::Path;
use std::time::Instant;

use serde::{Deserialize, Serialize};
use tutti_plugin_db::{PluginFile, PluginId};
use tutti_plugin_types::PresetLocation;
use walkdir::{DirEntry, WalkDir};

use crate::{Preset, PresetLimit, Presets, SkippedPreset};

/// Whose presets a child is to list, and the bounds.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Crawl {
    /// The plugin whose presets are listed.
    pub(crate) plugin: PluginId,
    /// The file the plugin is in. An Audio Unit is in none.
    pub(crate) file: Option<PluginFile>,
    /// [`Limits::max_preset_files`](crate::Limits::max_preset_files).
    pub(crate) files: usize,
    /// [`Limits::max_preset_depth`](crate::Limits::max_preset_depth).
    pub(crate) depth: usize,
    /// [`Limits::max_presets`](crate::Limits::max_presets).
    pub(crate) presets: usize,
    /// [`Limits::max_preset_bytes`](crate::Limits::max_preset_bytes).
    pub(crate) bytes: usize,
}

/// What a text costs in the result besides its own bytes, so that a great number of empty ones is
/// bounded too.
const TEXT_COST: usize = 16;

/// The list being built, and how much of each bound it has used.
#[derive(Debug)]
pub(crate) struct Found<'a> {
    pub(crate) crawl: &'a Crawl,
    list: Presets,
    files: usize,
    bytes: usize,
    /// When a search on this thread is to end. A child that lists is killed at its limit instead.
    search_deadline: Option<Instant>,
}

impl<'a> Found<'a> {
    pub(crate) fn new(crawl: &'a Crawl) -> Found<'a> {
        Found {
            crawl,
            list: Presets::default(),
            files: 0,
            bytes: 0,
            search_deadline: None,
        }
    }

    /// The same list, whose search ends at `search_deadline`.
    #[cfg(feature = "vst3")]
    pub(crate) fn with_search_deadline(mut self, search_deadline: Option<Instant>) -> Found<'a> {
        self.search_deadline = search_deadline;
        self
    }

    pub(crate) fn into_presets(self) -> Presets {
        self.list
    }

    /// Records that a bound was hit.
    pub(crate) fn call_at(&mut self, limit: PresetLimit) {
        if !self.list.limits_reached.contains(&limit) {
            self.list.limits_reached.push(limit);
        }
    }

    /// Whether nothing more is to be looked at: a bound that ends the search was hit.
    pub(crate) fn is_full(&self) -> bool {
        self.list
            .limits_reached
            .iter()
            .any(|limit| *limit != PresetLimit::Depth)
    }

    /// Counts one more thing looked at (a file, a folder, a part of the plugin that lists presets).
    /// False when the search is to end.
    pub(crate) fn visit(&mut self) -> bool {
        if self.is_full() {
            return false;
        }
        if self
            .search_deadline
            .is_some_and(|until| Instant::now() >= until)
        {
            self.call_at(PresetLimit::SearchTime);
            return false;
        }
        if self.files >= self.crawl.files {
            self.call_at(PresetLimit::Files);
            return false;
        }
        self.files += 1;
        true
    }

    /// Whether `count` more presets of `size` bytes in all would fit; records the bound they would
    /// break.
    pub(crate) fn fits(&mut self, count: usize, size: usize) -> bool {
        if count > self.crawl.presets.saturating_sub(self.list.presets.len()) {
            self.call_at(PresetLimit::Presets);
            false
        } else if size > self.crawl.bytes.saturating_sub(self.bytes) {
            self.call_at(PresetLimit::Bytes);
            false
        } else {
            true
        }
    }

    /// Adds a preset, unless a bound is hit.
    pub(crate) fn add(&mut self, preset: Preset) {
        let size = size_of(&preset);
        if self.fits(1, size) {
            self.bytes += size;
            self.list.presets.push(preset);
        }
    }

    /// Lists something that could not be read, unless the bytes are used up.
    pub(crate) fn skip(&mut self, location: Option<PresetLocation>, reason: String) {
        let size = text(&reason) + location.as_ref().map_or(0, location_size);
        if self.fits(0, size) {
            self.bytes += size;
            self.list.skipped.push(SkippedPreset { location, reason });
        }
    }

    /// Calls `file` with each regular file at or below `root`, in name order, within the bounds. A
    /// `root` that does not exist holds nothing. Links are followed, and one that leads back to a
    /// folder above it is not entered.
    pub(crate) fn walk(&mut self, root: &Path, mut file: impl FnMut(&mut Self, &DirEntry)) {
        // The root is depth 0 and its own entries depth 1; one level more is read to see that there is more.
        let deepest = self.crawl.depth.saturating_add(1);
        let walk = WalkDir::new(root)
            .follow_links(true)
            .max_depth(deepest.saturating_add(1))
            .sort_by_file_name();
        for entry in walk {
            match entry {
                Ok(entry) => {
                    if !self.visit() {
                        return;
                    }
                    if entry.depth() > deepest {
                        self.call_at(PresetLimit::Depth);
                    // A pipe or a device is not opened: reading one may never end.
                    } else if entry.file_type().is_file() {
                        file(self, &entry);
                    }
                }
                Err(error) if error.loop_ancestor().is_some() => {}
                Err(error)
                    if error.depth() == 0
                        && error
                            .io_error()
                            .is_some_and(|e| e.kind() == std::io::ErrorKind::NotFound) => {}
                Err(error) => {
                    if !self.visit() {
                        return;
                    }
                    let path = error.path().unwrap_or(root).to_path_buf();
                    self.skip(Some(PresetLocation::File(path)), error.to_string());
                }
            }
            if self.is_full() {
                return;
            }
        }
    }
}

/// What a text adds to the result.
pub(crate) fn text(text: &str) -> usize {
    text.len().saturating_add(TEXT_COST)
}

fn location_size(location: &PresetLocation) -> usize {
    match location {
        PresetLocation::File(path) => path.as_os_str().len() + TEXT_COST,
        _ => TEXT_COST,
    }
}

/// What a preset adds to the result.
pub(crate) fn size_of(preset: &Preset) -> usize {
    let texts = [Some(&preset.name), preset.key.as_ref()]
        .into_iter()
        .chain([preset.description.as_ref(), preset.soundpack.as_ref()])
        .flatten()
        .chain(&preset.creators)
        .chain(&preset.features)
        .map(|each| text(each))
        .sum::<usize>();
    let ids = preset
        .plugins
        .iter()
        .map(|id| text(&id.to_string()))
        .sum::<usize>();
    texts + ids + location_size(&preset.location)
}
