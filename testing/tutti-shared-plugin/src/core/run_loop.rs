//! What both shells register with a host's run loop.

/// The periods of the timers, in milliseconds: slot 0's, slot 1's and the frame's.
pub(crate) const PERIODS: [u32; 3] = [30, 70, 50];

/// The descriptors. They name nothing: a host only hands them back.
pub(crate) const FIRST_FD: i32 = 901;
pub(crate) const SECOND_FD: i32 = 902;
pub(crate) const FRAME_FD: i32 = 903;
