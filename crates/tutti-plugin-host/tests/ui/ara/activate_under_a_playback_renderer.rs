//! ARA has a playback renderer's regions change only while the plugin is inactive: the view borrows the plugin, which
//! cannot be activated while the view lives.

use tutti_plugin_host::Plugin;
use tutti_plugin_host::tutti_ara::{ExtensionInstance, PlaybackRegionId};
use tutti_plugin_host::tutti_plugin_types::Setup;

fn add_while_active(mut plugin: Plugin, bound: &mut ExtensionInstance, setup: Setup) {
    let mut renderer = plugin.ara_playback_renderer(bound).unwrap();
    let _active = plugin.activate::<f32>(setup);
    let _ = renderer.add_region(PlaybackRegionId::new(1));
}

fn main() {}
