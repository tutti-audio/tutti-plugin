use tutti_plugin_host::Controller;

fn without(controller: Controller) {
    // The plugin cannot be ended while the audio thread may still hold its processor.
    let _ = controller.close();
}

fn main() {}
