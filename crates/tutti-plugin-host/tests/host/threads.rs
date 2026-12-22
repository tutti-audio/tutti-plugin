//! Which thread a half of an activation may be on, whatever the format.

use std::marker::PhantomData;

use tutti_plugin_host::{Controller, Processor};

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
fn the_processor_moves_to_the_audio_thread_and_the_controller_stays_on_the_main_one() {
    // Each is a compile-time fact: a wrong answer is a build failure.
    const { assert!(Probe::<Processor<f32>>::SEND) };
    const { assert!(Probe::<Processor<f64>>::SEND) };
    const { assert!(!Probe::<Controller>::SEND) };
}
