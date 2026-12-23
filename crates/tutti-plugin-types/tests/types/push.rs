use assert_no_alloc::assert_no_alloc;
use tutti_events::Timed;
use tutti_plugin_types::{Error, ErrorKind, Event, ProcessError, PushError, PushErrorKind};
use tutti_units::Samples;

#[test]
fn a_refused_push_is_an_error_of_the_kind_its_reason_is() {
    use ErrorKind as E;
    use PushErrorKind as P;
    let kinds = [
        (P::Full, E::Busy),
        (P::Unsorted, E::InvalidInput),
        (P::PastBlock, E::InvalidInput),
        (P::NoSuchPort, E::NotFound),
        (P::NoSuchChannel, E::NotFound),
        (P::NoSuchParam, E::NotFound),
        (P::ReadOnly, E::Refused),
        (P::InvalidRange, E::Malformed),
        (P::NotModulatable, E::Unsupported),
        (P::NoteAsMidi, E::InvalidInput),
        (P::UnsupportedEvent, E::Unsupported),
        (P::OutOfRange, E::InvalidInput),
    ];
    for (refused, kind) in kinds {
        let message = PushError::new(refused, ()).to_string();
        let block = ProcessError::from(PushError::new(refused, ()));
        assert_eq!((block.kind(), block.reason()), (kind, message.as_str()));
        let error = Error::from(PushError::new(refused, ()));
        assert_eq!((error.kind(), error.reason()), (kind, message.as_str()));
    }
}

/// The `?` of an audio callback: the refused item borrows bytes and is dropped there.
#[test]
fn a_refused_push_becomes_a_process_error_with_no_allocation_or_free() {
    let data = vec![0xF0, 0x7E, 0xF7];
    let kind = assert_no_alloc(|| {
        let event = Timed::new(
            Samples::ZERO,
            Event::SysEx {
                port: 0,
                data: &data,
            },
        );
        let refused = PushError::new(PushErrorKind::Full, event);
        ProcessError::from(refused).kind()
    });
    assert_eq!(kind, ErrorKind::Busy);
}
