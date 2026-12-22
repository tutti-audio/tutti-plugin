use tutti_plugin_host::Controller;

fn without(controller: Controller) {
    // The plugin cannot be deactivated while the audio thread may still hold its processor.
    let _plugin = controller.deactivate();
}

fn main() {}
