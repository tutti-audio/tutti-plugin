use std::fmt;

use crate::Error;

/// A call that consumed a value and did not happen: the value back, and why.
///
/// The type is generic over what the call consumed, as [`std::io::IntoInnerError`] is over its writer.
/// [`Display`](fmt::Display) says what did not happen and the [source](std::error::Error::source) is the cause, so a
/// chain printer shows each once. `From<Failed<T>> for Error` drops the value and keeps the cause.
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Failed<T> {
    value: T,
    error: Error,
}

impl<T> Failed<T> {
    /// `value` back, because of `error`.
    pub fn new(value: T, error: Error) -> Failed<T> {
        Failed { value, error }
    }

    /// The value, as it was before the call.
    #[must_use]
    pub fn into_inner(self) -> T {
        self.value
    }

    /// The value and the cause.
    #[must_use]
    pub fn into_parts(self) -> (T, Error) {
        (self.value, self.error)
    }

    /// The cause.
    pub fn error(&self) -> &Error {
        &self.error
    }

    /// The same failure with the value seen as another type.
    ///
    /// ```
    /// use tutti_plugin_types::{Error, ErrorKind, Failed};
    ///
    /// let failed = Failed::new(2, Error::new(ErrorKind::Busy, "close: in use"));
    /// let failed = failed.map(|handle| (handle, "its processor"));
    /// assert_eq!(failed.into_inner(), (2, "its processor"));
    /// ```
    pub fn map<U>(self, change: impl FnOnce(T) -> U) -> Failed<U> {
        Failed {
            value: change(self.value),
            error: self.error,
        }
    }
}

/// Drops the value and keeps the cause (`?` in a function that returns [`Error`]).
impl<T> From<Failed<T>> for Error {
    fn from(failed: Failed<T>) -> Error {
        failed.error
    }
}

impl<T: fmt::Debug> fmt::Debug for Failed<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Failed")
            .field("value", &self.value)
            .field("error", &self.error)
            .finish()
    }
}

impl<T> fmt::Display for Failed<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the call did not happen")
    }
}

impl<T: fmt::Debug> std::error::Error for Failed<T> {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.error)
    }
}
