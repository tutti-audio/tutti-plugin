//! Which thread a half of an activation may be on, whatever the format.

use std::marker::PhantomData;

use tutti_plugin_host::{Controller, Editor, Plugin, Processor, RunLoop};

struct Probe<T>(PhantomData<T>);

/// What a type that is not `Send` answers.
trait NotSend {
    const SEND: bool = false;
}

impl<T> NotSend for Probe<T> {}

impl<T: Send> Probe<T> {
    /// What a type that is `Send` answers: an inherent item wins over the trait's.
    const SEND: bool = true;
}

#[test]
fn the_processor_is_send_and_the_controller_is_not() {
    // Each is a compile-time fact: a wrong answer is a build failure.
    const { assert!(Probe::<Processor<f32>>::SEND) };
    const { assert!(Probe::<Processor<f64>>::SEND) };
    const { assert!(!Probe::<Controller>::SEND) };
}

#[test]
fn main_thread_types_are_not_send() {
    const { assert!(!Probe::<Plugin>::SEND) };
    const { assert!(!Probe::<Editor<'static>>::SEND) };
    const { assert!(!Probe::<RunLoop<'static>>::SEND) };
}
