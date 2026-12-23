use std::fmt;

use crate::Error;

/// An error that gives back the value you passed in.
///
/// Calls such as `Controller::close` take a plugin by value. If one fails, you would lose the plugin, so the error
/// holds it. [`into_inner`](Self::into_inner) returns it, and [`error`](Self::error) says what went wrong. With `?`, it
/// turns into an [`Error`] and the value is dropped.
pub struct Failed<T> {
    value: T,
    error: Error,
}

impl<T> Failed<T> {
    /// Creates a failure that holds `value`.
    pub fn new(value: T, error: Error) -> Failed<T> {
        Failed { value, error }
    }

    /// Returns the value you passed in, unchanged.
    #[must_use]
    pub fn into_inner(self) -> T {
        self.value
    }

    /// Returns the value you passed in, and the error.
    #[must_use]
    pub fn into_parts(self) -> (T, Error) {
        (self.value, self.error)
    }

    /// Returns what went wrong.
    pub fn error(&self) -> &Error {
        &self.error
    }

    /// Changes the value with a function, and keeps the error.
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
