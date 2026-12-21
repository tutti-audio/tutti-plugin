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
            (Kind::Connect, 0, 0.0),
            (Kind::Setup, 512, 48_000.0),
            (Kind::Activate, 0, 0.0),
            (Kind::StartProcessing, 0, 0.0),
            (Kind::StopProcessing, 0, 0.0),
            (Kind::Deactivate, 0, 0.0),
        ]
    );
}

#[test]
fn a_restore_records_set_state_then_set_component_state_then_the_controllers_own_set_state() {
    let pair = Pair::start();
    // The SDK's order: the component takes its state, the controller is told it, then takes its own.
    let state = pair.component_bytes();
    let length = state.len() as u32;
    assert_eq!(pair.set_component_state(&state), kResultOk);
    let component_state = pair.component_bytes();
    assert_eq!(
        pair.set_state_on_controller_from_component(&component_state),
        kResultOk
    );
    let controller_state = pair.controller_bytes();
    assert_eq!(pair.set_controller_state(&controller_state), kResultOk);
    // `Restore` and `ComponentState` name their stream's length.
    let component = seen(&pair.component_saved().records);
    assert_eq!(
        component,
        [
            (Kind::Init, 0, 0.0),
            (Kind::Connect, 0, 0.0),
            (Kind::Restore, length, 0.0)
        ]
    );
    let controller = seen(&pair.controller_saved().records);
    assert_eq!(
        controller,
        [
            (Kind::Init, 0, 0.0),
            (Kind::Connect, 0, 0.0),
            (Kind::ComponentState, component_state.len() as u32, 0.0),
            (Kind::Restore, controller_state.len() as u32, 0.0),
        ]
    );
}

#[test]
fn a_connection_to_nothing_is_refused_and_not_recorded() {
    use tutti_vst3_sys::Steinberg::Vst::{IConnectionPoint, IConnectionPointTrait};
    let pair = Pair::new();
    let point: tutti_vst3_sys::ComPtr<IConnectionPoint> = pair.component.cast().unwrap();
    // SAFETY: the component is live; a null peer is the case under test.
    assert_ne!(unsafe { point.connect(std::ptr::null_mut()) }, kResultOk);
    assert!(pair.component_saved().of(Kind::Connect).next().is_none());
}
