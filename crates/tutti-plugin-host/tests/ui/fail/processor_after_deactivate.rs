use tutti_plugin_host::{Controller, Processor};

fn after(controller: Controller, processor: Processor<f32>) {
    // The processor goes with the deactivation: it cannot be used for the next block.
    let _plugin = controller.deactivate(processor);
    drop(processor);
}

fn main() {}
