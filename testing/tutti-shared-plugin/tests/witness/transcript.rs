use tutti_shared_plugin::transcript::{self, CAPACITY, Kind, ParseError};

use crate::host::Plugin;

/// A blob written by hand from the layout: magic, word, six values, dropped, count, then the records.
fn head(word: u32, dropped: u32, count: u32) -> Vec<u8> {
    let mut b = b"TSP1".to_vec();
    b.extend(word.to_le_bytes());
    for i in 0..6 {
        b.extend((i as f64 / 10.0).to_le_bytes());
    }
    b.extend(dropped.to_le_bytes());
    b.extend(count.to_le_bytes());
    b
}

fn record(kind: u8, id: u32, value: f64) -> Vec<u8> {
    let mut b = vec![kind];
    b.extend(id.to_le_bytes());
    b.extend(value.to_le_bytes());
    b
}

#[test]
fn the_reader_parses_the_layout() {
    let mut b = head(0x21, 3, 2);
    b.extend(record(1, 512, 48_000.0));
    b.extend(record(7, 65_536, 1.0));
    let saved = transcript::parse(&b).unwrap();
    assert_eq!((saved.word, saved.dropped), (0x21, 3));
    assert_eq!(saved.values, [0.0, 0.1, 0.2, 0.3, 0.4, 0.5]);
    let got: Vec<_> = saved
        .records
        .iter()
        .map(|r| (r.kind, r.id, r.value))
        .collect();
    assert_eq!(
        got,
        [
            (Kind::Activate, 512, 48_000.0),
            (Kind::PortActive, 65_536, 1.0)
        ]
    );
}

#[test]
fn the_reader_refuses_what_is_not_a_state() {
    let good = head(0, 0, 1)
        .into_iter()
        .chain(record(0, 0, 0.0))
        .collect::<Vec<_>>();
    assert!(transcript::parse(&good).is_ok());
    assert_eq!(transcript::parse(&good[..2]), Err(ParseError::Truncated));
    assert_eq!(
        transcript::parse(&good[..good.len() - 1]),
        Err(ParseError::Truncated)
    );
    assert_eq!(transcript::parse(&good[..30]), Err(ParseError::Truncated));
    let mut magic = good.clone();
    magic[3] = b'2';
    assert_eq!(transcript::parse(&magic), Err(ParseError::BadMagic));
    let mut trailing = good.clone();
    trailing.push(0);
    assert_eq!(transcript::parse(&trailing), Err(ParseError::TrailingBytes));
    let mut unknown = head(0, 0, 1);
    unknown.extend(record(200, 0, 0.0));
    assert_eq!(
        transcript::parse(&unknown),
        Err(ParseError::UnknownKind(200))
    );
    let many = head(0, 0, CAPACITY as u32 + 1);
    assert_eq!(
        transcript::parse(&many),
        Err(ParseError::TooManyRecords(CAPACITY as u32 + 1))
    );
}

#[test]
fn the_plugin_records_the_calls_in_the_order_they_arrived() {
    let plugin = Plugin::new();
    assert!(plugin.activate(48_000.0, 1, 512));
    assert!(plugin.start_processing());
    plugin.deactivate();
    let got: Vec<_> = plugin
        .saved()
        .records
        .iter()
        .map(|r| (r.kind, r.id, r.value))
        .collect();
    // init before activate, activate before start_processing; Activate carries the largest block and the rate, and
    // the smallest block comes just before it.
    assert_eq!(
        got,
        [
            (Kind::Init, 0, 0.0),
            (Kind::MinBlock, 1, 0.0),
            (Kind::Activate, 512, 48_000.0),
            (Kind::StartProcessing, 0, 0.0),
            (Kind::Deactivate, 0, 0.0),
        ]
    );
}

#[test]
fn a_kind_is_named_by_its_code_and_a_code_past_the_kinds_names_none() {
    // The codes are the kinds' positions in their declaration, which a blob's records carry.
    for (code, kind) in [
        (0, Kind::Init),
        (10, Kind::Connect),
        (11, Kind::MinBlock),
        (12, Kind::EventBusActive),
    ] {
        assert_eq!(Kind::from_code(code), Some(kind));
    }
    assert_eq!(Kind::from_code(13), None);
    assert_eq!(Kind::from_code(u32::MAX), None);
}

#[test]
fn a_full_transcript_counts_what_it_could_not_hold() {
    let plugin = Plugin::new();
    for _ in 0..1100 {
        // SAFETY: the instance is live.
        unsafe { (&*plugin.raw()).reset.expect("reset")(plugin.raw()) };
    }
    let saved = plugin.saved();
    // One Init and 1100 resets, 1024 held.
    assert_eq!((saved.records.len(), saved.dropped), (1024, 77));
}
