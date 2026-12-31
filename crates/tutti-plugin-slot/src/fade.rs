//! What is heard where a plugin goes away and comes back.

use tutti_buffers::{Float, Planes, PlanesMut};
use tutti_dsp_splice::{Entry, Splice};
use tutti_plugin_types::Layout;
use tutti_units::{Latency, Samples};

/// Fades what a plugin played last to silence, and what it plays next in, with a [`Splice`] for
/// each output. Allocated with the processor.
#[derive(Debug)]
pub(crate) struct Joint<F: Float> {
    outputs: Box<[OutputFade<F>]>,
    /// The last block had no plugin.
    is_away: bool,
    /// Back, and silent so far: it is faded in from its first frame that is not zero, or when
    /// these have passed.
    waits: Option<Samples>,
}

struct OutputFade<F: Float> {
    splice: Splice<F>,
    /// What [`Splice::jump`] gets as the old sound: a plugin that is gone plays no more, so its
    /// last frame goes on, or silence does.
    old: Box<[F]>,
    /// The last frame that was heard.
    last: Box<[F]>,
}

impl<F: Float> std::fmt::Debug for OutputFade<F> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OutputFade").finish_non_exhaustive()
    }
}

impl<F: Float> OutputFade<F> {
    fn jump(&mut self, has_old: bool) {
        let frames = self.splice.fade_length().get();
        for (plane, &last) in self.old.chunks_exact_mut(frames).zip(&self.last) {
            plane.fill(if has_old { last } else { F::ZERO });
        }
        let old =
            Planes::new(&self.old, self.splice.channels()).expect("one fade for each channel");
        self.splice
            .jump(old, Entry::Faded)
            .expect("as long as the fade");
    }

    fn is_heard(&self) -> bool {
        self.last.iter().any(|&frame| frame != F::ZERO)
    }

    fn compose(&mut self, out: &mut PlanesMut<'_, F>) {
        self.splice
            .compose_in_place(out)
            .expect("the channels of the layout");
    }

    fn end_block(&mut self, out: &PlanesMut<'_, F>) {
        for (last, plane) in self.last.iter_mut().zip(out.iter()) {
            if let Some(&frame) = plane.last() {
                *last = frame;
            }
        }
    }
}

impl<F: Float> Joint<F> {
    /// One for each output that is on, in the order a block has them.
    pub(crate) fn new(layout: Option<&Layout>) -> Joint<F> {
        let outputs = layout
            .map_or(&[][..], Layout::outputs)
            .iter()
            .flatten()
            .map(|map| {
                let splice = Splice::new(map.channels());
                let channels = map.channels().count();
                OutputFade {
                    old: vec![F::ZERO; channels * splice.fade_length().get()].into(),
                    last: vec![F::ZERO; channels].into(),
                    splice,
                }
            })
            .collect();
        Joint {
            outputs,
            is_away: false,
            waits: None,
        }
    }

    pub(crate) fn is_fading(&self) -> bool {
        self.outputs.iter().any(|output| output.splice.is_fading())
    }

    /// The plugin played into `out`.
    pub(crate) fn follow(&mut self, out: &mut [PlanesMut<'_, F>], latency: Latency) {
        if std::mem::take(&mut self.is_away) {
            self.waits = Some(latency.get());
            self.jump_from_last();
        }
        if let Some(waits) = self.waits {
            let waits = waits.get();
            let frames = out.first().map_or(0, |out| out.frames().get());
            let start = out
                .iter()
                .filter_map(|out| {
                    out.iter()
                        .filter_map(|plane| plane.iter().position(|&frame| frame != F::ZERO))
                        .min()
                })
                .min()
                .unwrap_or(frames)
                .min(waits);
            if start < frames || waits == start {
                self.waits = None;
                for (output, out) in self.outputs.iter_mut().zip(&mut *out) {
                    output.compose(&mut out.slice_mut(..start));
                    if start > 0 || !output.is_heard() {
                        output.jump(false);
                    }
                    output.compose(&mut out.slice_mut(start..));
                    output.end_block(out);
                }
                return;
            }
            self.waits = Some(Samples::new(waits - frames));
        }
        self.play(out);
    }

    fn play(&mut self, out: &mut [PlanesMut<'_, F>]) {
        for (output, out) in self.outputs.iter_mut().zip(out) {
            output.compose(out);
            output.end_block(out);
        }
    }

    fn jump_from_last(&mut self) {
        for output in &mut self.outputs {
            if output.is_heard() {
                output.jump(true);
            }
        }
    }

    /// No plugin for this block, and `out` has what is heard in its place. Returns whether nothing
    /// was faded, and whether nothing of the fade is left.
    pub(crate) fn leave(&mut self, out: &mut [PlanesMut<'_, F>]) -> (bool, bool) {
        self.waits = None;
        if !std::mem::replace(&mut self.is_away, true) {
            self.jump_from_last();
        }
        let is_silent = !self.is_fading();
        self.play(out);
        (is_silent, !self.is_fading())
    }
}
