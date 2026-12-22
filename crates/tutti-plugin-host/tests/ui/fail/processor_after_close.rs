use tutti_plugin_host::{Controller, Processor};

fn after(controller: Controller, processor: Processor<f32>) {
    // The processor goes with the plugin.
    let _ = controller.close(processor);
    drop(processor);
}

fn main() {}
