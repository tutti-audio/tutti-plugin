use tutti_shared_plugin::transcript::Kind;
use tutti_vst3_sys::Steinberg::Vst::{IAudioProcessorTrait, IComponentTrait};
use tutti_vst3_sys::Steinberg::kResultOk;

use super::host::Pair;

fn seen(records: &[tutti_shared_plugin::transcript::Record]) -> Vec<(Kind, u32, f64)> {
    records.iter().map(|r| (r.kind, r.id, r.value)).collect()
}

#[test]
fn the_component_records_the_calls_in_the_order_they_arrived() {
    let pair = Pair::start();
    assert_eq!(pair.setup(48_000.0, 512), kResultOk);
    // SAFETY: the component and the processor are live.
    unsafe {
        assert_eq!(pair.component.setActive(1), kResultOk);
        assert_eq!(pair.processor.setProcessing(1), kResultOk);
        assert_eq!(pair.processor.setProcessing(0), kResultOk);
        assert_eq!(pair.component.setActive(0), kResultOk);
    }
    // initialize before setupProcessing, setupProcessing before setActive, setActive before setProcessing.
    assert_eq!(
        seen(&pair.component_saved().records),
        [
            (Kind::Init, 0, 0.0),
            (Kind::Setup, 512, 48_000.0),
            (Kind::Activate, 0, 0.0),
            (Kind::StartProcessing, 0, 0.0),
            (Kind::StopProcessing, 0, 0.0),
            (Kind::Deactivate, 0, 0.0),
        ]
    );
}
