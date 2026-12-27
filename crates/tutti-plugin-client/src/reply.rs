//! Replies of a server: a [`Reply`] that keeps the connection it comes on.

use std::sync::Arc;

use tutti_plugin_types::hosting::{self, NoAnswer};
use tutti_plugin_types::{Error, ErrorKind, Failed, Reply};

use crate::connection::Connection;

/// A reply that has its answer already.
pub(crate) fn ready<T, E: NoAnswer>(
    answer: Result<T, E>,
    connection: Arc<Connection>,
) -> Reply<T, E> {
    hosting::with_owner(Reply::ready(answer), connection)
}

/// The error of an answer to another request than the one made.
pub(crate) fn another(call: &str) -> Error {
    Error::new(
        ErrorKind::Malformed,
        format!("{call}: the server answered with something else"),
    )
}

/// `error`, for a call that consumed a value which is lost with it.
pub(crate) fn lost<T>(error: Error) -> Failed<Option<T>> {
    Failed::new(None, error)
}
