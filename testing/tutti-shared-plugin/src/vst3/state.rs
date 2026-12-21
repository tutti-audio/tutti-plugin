//! The `IBStream` a state travels in.

use std::ffi::c_void;

use tutti_vst3_sys::ComRef;
use tutti_vst3_sys::Steinberg::{IBStream, IBStreamTrait, kResultOk};

/// The largest state a read takes; a stream that goes on past it is refused.
const LIMIT: usize = 1 << 20;

/// The stream's bytes from where it is to its end, or `None` for a null stream, a failed read or one past [`LIMIT`].
///
/// # Safety
///
/// `stream` is null or a live `IBStream`.
pub(super) unsafe fn read_all(stream: *mut IBStream) -> Option<Vec<u8>> {
    // SAFETY: null or live per the caller.
    let stream = unsafe { ComRef::from_raw(stream) }?;
    let mut bytes = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        let mut got = 0i32;
        // SAFETY: `chunk` is `chunk.len()` writable bytes and `got` is writable.
        let result =
            unsafe { stream.read(chunk.as_mut_ptr().cast(), chunk.len() as i32, &mut got) };
        let got = usize::try_from(got).ok().filter(|&n| n <= chunk.len())?;
        if result != kResultOk {
            return None;
        }
        if got == 0 {
            return Some(bytes);
        }
        if bytes.len() + got > LIMIT {
            return None;
        }
        bytes.extend_from_slice(&chunk[..got]);
    }
}

/// Writes every byte to the stream; false for a null stream or a write that took none or a failure.
///
/// # Safety
///
/// `stream` is null or a live `IBStream`.
pub(super) unsafe fn write_all(stream: *mut IBStream, bytes: &[u8]) -> bool {
    // SAFETY: null or live per the caller.
    let Some(stream) = (unsafe { ComRef::from_raw(stream) }) else {
        return false;
    };
    let mut done = 0;
    while done < bytes.len() {
        let rest = &bytes[done..];
        let ask = i32::try_from(rest.len()).unwrap_or(i32::MAX);
        let mut wrote = 0i32;
        // SAFETY: `rest` is at least `ask` readable bytes; the stream only reads them.
        let result =
            unsafe { stream.write(rest.as_ptr().cast_mut().cast::<c_void>(), ask, &mut wrote) };
        match usize::try_from(wrote) {
            Ok(n) if result == kResultOk && n > 0 && n <= rest.len() => done += n,
            _ => return false,
        }
    }
    true
}
