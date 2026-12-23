//! The bounds of a block.

/// The most audio ports a plugin declares in one direction for the layer to activate it: the list of buffers one block
/// is handed to the binding in lives on the stack, at this capacity.
pub(crate) const MAX_AUDIO_PORTS: usize = 128;
