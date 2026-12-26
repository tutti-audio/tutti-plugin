//! The fields of a slot, written and read one after another.

use std::fmt;

use tutti_units::Losses;

/// `bit` of a byte of flags, when `set`.
pub(super) fn flag(set: bool, bit: u8) -> u8 {
    if set { bit } else { 0 }
}

/// Writes fields into a buffer. One that does not fit is left out and marks the whole as not
/// written.
pub struct Put<'a> {
    buf: &'a mut [u8],
    at: usize,
    full: bool,
}

impl<'a> Put<'a> {
    pub fn new(buf: &'a mut [u8]) -> Put<'a> {
        Put::at(buf, 0)
    }

    /// Writes on from `at`.
    pub fn at(buf: &'a mut [u8], at: usize) -> Put<'a> {
        Put {
            buf,
            at,
            full: false,
        }
    }

    /// The bytes written, when everything fit.
    pub fn written(&self) -> Option<usize> {
        (!self.full).then_some(self.at)
    }

    pub fn bytes(&mut self, bytes: &[u8]) {
        let end = self.at.saturating_add(bytes.len());
        match self.buf.get_mut(self.at..end) {
            Some(room) if !self.full => {
                room.copy_from_slice(bytes);
                self.at = end;
            }
            _ => self.full = true,
        }
    }

    pub fn u8(&mut self, v: u8) {
        self.bytes(&[v]);
    }

    pub fn u16(&mut self, v: u16) {
        self.bytes(&v.to_le_bytes());
    }

    pub fn u32(&mut self, v: u32) {
        self.bytes(&v.to_le_bytes());
    }

    /// A count or an offset, which a block's limits keep inside a `u32`.
    pub fn count(&mut self, v: usize) {
        match u32::try_from(v) {
            Ok(v) => self.u32(v),
            Err(_) => self.full = true,
        }
    }

    pub fn i32(&mut self, v: i32) {
        self.bytes(&v.to_le_bytes());
    }

    pub fn u64(&mut self, v: u64) {
        self.bytes(&v.to_le_bytes());
    }

    pub fn i64(&mut self, v: i64) {
        self.bytes(&v.to_le_bytes());
    }

    pub fn f64(&mut self, v: f64) {
        self.bytes(&v.to_le_bytes());
    }

    pub(super) fn losses(&mut self, losses: Losses) {
        for n in [losses.lost, losses.evicted, losses.refused, losses.late] {
            self.u64(n);
        }
    }

    /// At most 255 bytes, which a [`ProcessError`]'s texts are.
    ///
    /// [`ProcessError`]: tutti_plugin_types::ProcessError
    pub(super) fn text(&mut self, text: &str) {
        self.u8(u8::try_from(text.len()).unwrap_or(0));
        self.bytes(text.as_bytes());
    }
}

/// Reads fields from a buffer; `None` once there is not enough of it.
pub struct Get<'a>(&'a [u8]);

impl<'a> Get<'a> {
    pub fn new(buf: &'a [u8]) -> Get<'a> {
        Get(buf)
    }

    pub fn bytes(&mut self, len: usize) -> Option<&'a [u8]> {
        let (taken, rest) = self.0.split_at_checked(len)?;
        self.0 = rest;
        Some(taken)
    }

    fn array<const N: usize>(&mut self) -> Option<[u8; N]> {
        self.bytes(N)?.try_into().ok()
    }

    pub fn u8(&mut self) -> Option<u8> {
        self.array::<1>().map(|[v]| v)
    }

    pub fn u16(&mut self) -> Option<u16> {
        self.array().map(u16::from_le_bytes)
    }

    pub fn u32(&mut self) -> Option<u32> {
        self.array().map(u32::from_le_bytes)
    }

    pub fn count(&mut self) -> Option<usize> {
        usize::try_from(self.u32()?).ok()
    }

    pub fn i32(&mut self) -> Option<i32> {
        self.array().map(i32::from_le_bytes)
    }

    pub fn u64(&mut self) -> Option<u64> {
        self.array().map(u64::from_le_bytes)
    }

    pub fn i64(&mut self) -> Option<i64> {
        self.array().map(i64::from_le_bytes)
    }

    pub fn f64(&mut self) -> Option<f64> {
        self.array().map(f64::from_le_bytes)
    }

    pub(super) fn losses(&mut self) -> Option<Losses> {
        let mut losses = Losses::ZERO;
        losses.lost = self.u64()?;
        losses.evicted = self.u64()?;
        losses.refused = self.u64()?;
        losses.late = self.u64()?;
        Some(losses)
    }

    pub(super) fn text(&mut self) -> Option<&'a str> {
        let len = usize::from(self.u8()?);
        std::str::from_utf8(self.bytes(len)?).ok()
    }

    /// What has not been read.
    pub fn rest(self) -> &'a [u8] {
        self.0
    }
}

impl fmt::Debug for Put<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Put").field("at", &self.at).finish()
    }
}

impl fmt::Debug for Get<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Get").field("left", &self.0.len()).finish()
    }
}
