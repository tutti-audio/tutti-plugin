//! The `tracing` events a call emits, read back: the layer reports what it skipped as events until it has counts, and a
//! case holds it to that.

use std::fmt;
use std::sync::{Arc, Mutex, PoisonError};

use tracing::field::{Field, Visit};
use tracing::span::{Attributes, Id, Record};
use tracing::{Event, Level, Metadata, Subscriber};

/// One event: its level and its fields as text, `message` included.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Seen {
    /// The event's level.
    pub(crate) level: Level,
    /// `(name, value)` of each field, in the order the event gave them.
    pub(crate) fields: Vec<(String, String)>,
}

impl Seen {
    /// The field `name`, as text.
    pub(crate) fn field(&self, name: &str) -> Option<&str> {
        self.fields
            .iter()
            .find(|(field, _)| field == name)
            .map(|(_, value)| value.as_str())
    }
}

#[derive(Default)]
struct Fields(Vec<(String, String)>);

impl Visit for Fields {
    fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
        self.0.push((field.name().to_owned(), format!("{value:?}")));
    }
}

struct Capture(Arc<Mutex<Vec<Seen>>>);

impl Subscriber for Capture {
    fn enabled(&self, _: &Metadata<'_>) -> bool {
        true
    }

    fn new_span(&self, _: &Attributes<'_>) -> Id {
        Id::from_u64(1)
    }

    fn record(&self, _: &Id, _: &Record<'_>) {}

    fn record_follows_from(&self, _: &Id, _: &Id) {}

    fn event(&self, event: &Event<'_>) {
        let mut fields = Fields::default();
        event.record(&mut fields);
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(Seen {
                level: *event.metadata().level(),
                fields: fields.0,
            });
    }

    fn enter(&self, _: &Id) {}

    fn exit(&self, _: &Id) {}
}

/// Runs `call` and returns what it returned with every event it emitted on this thread.
pub(crate) fn capture<T>(call: impl FnOnce() -> T) -> (T, Vec<Seen>) {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let result = tracing::subscriber::with_default(Capture(Arc::clone(&seen)), call);
    let seen = std::mem::take(&mut *seen.lock().unwrap_or_else(PoisonError::into_inner));
    (result, seen)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_event_is_read_back_with_its_level_and_fields_and_only_from_the_call() {
        tracing::warn!(outside = 1, "before");
        let ((), seen) = capture(|| tracing::warn!(skipped = 3_usize, call = "params", "one"));
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].level, Level::WARN);
        assert_eq!(seen[0].field("skipped"), Some("3"));
        assert_eq!(seen[0].field("call"), Some("\"params\""));
        assert_eq!(seen[0].field("message"), Some("one"));
        assert_eq!(seen[0].field("outside"), None);
    }
}
