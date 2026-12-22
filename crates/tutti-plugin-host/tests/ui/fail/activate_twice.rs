use tutti_plugin_host::Plugin;
use tutti_plugin_types::Setup;

fn twice(plugin: Plugin, setup: Setup) {
    // The first activation takes the plugin.
    let _first = plugin.activate::<f32>(setup.clone());
    let _second = plugin.activate::<f32>(setup);
}

fn main() {}
