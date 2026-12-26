use std::fmt;

use crate::Error;

/// An error that gives back the value you passed in.
///
/// Calls such as `Controller::close` take a plugin by value. If one fails, you would lose the
/// plugin, so the error holds it. [`into_inner`](Self::into_inner) returns it, and
/// [`error`](Self::error) says what went wrong. Printing it, and its
/// [`source`](std::error::Error::source), are the error's.
///
/// In a function that returns [`Error`], `?` drops the value and keeps the error. In one that
/// returns a boxed error, `?` would box the value with it, which needs a value that can live in the
/// box; write `.map_err(Error::from)?` to drop it first.
///
/// # Examples
///
/// ```
/// use tutti_plugin_types::{Error, ErrorKind, Failed};
///
/// fn close(plugin: String) -> Result<(), Failed<String>> {
///     let busy = Error::new(ErrorKind::Busy, "close: the plugin is in use");
///     Err(Failed::new(plugin, busy))
/// }
///
/// fn run() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
///     close("synth".into()).map_err(Error::from)?;
///     Ok(())
/// }
///
/// let failed = close("synth".into()).unwrap_err();
/// assert_eq!(failed.to_string(), "close: the plugin is in use");
/// assert_eq!(failed.into_inner(), "synth");
///
/// // Keep both, or change the value and keep the error.
/// let failed = close("synth".into()).unwrap_err().map(|name| name.len());
/// let (length, error) = failed.into_parts();
/// assert_eq!(length, 5);
/// assert_eq!(error.kind(), ErrorKind::Busy);
///
/// let busy = Error::new(ErrorKind::Busy, "close: the plugin is in use");
/// assert_eq!(Failed::new(1, busy).into_inner(), 1);
/// assert!(run().is_err());
/// ```
pub struct Failed<T> {
    value: T,
    error: Error,
}

impl<T> Failed<T> {
    /// Creates a failure that holds `value`.
    ///
    /// See [`Failed`] for an example.
    pub fn new(value: T, error: Error) -> Failed<T> {
        Failed { value, error }
    }

    /// Returns the value you passed in, unchanged.
    ///
    /// See [`Failed`] for an example.
    #[must_use]
    pub fn into_inner(self) -> T {
        self.value
    }

    /// Returns the value you passed in, and the error.
    ///
    /// See [`Failed`] for an example.
    #[must_use]
    pub fn into_parts(self) -> (T, Error) {
        (self.value, self.error)
    }

    /// Returns what went wrong.
    pub fn error(&self) -> &Error {
        &self.error
    }

    /// Changes the value with a function, and keeps the error.
    ///
    /// See [`Failed`] for an example.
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
        self.error.fmt(f)
    }
}

impl<T: fmt::Debug> std::error::Error for Failed<T> {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.error.source()
    }
}
