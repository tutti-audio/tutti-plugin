use tutti_shared_plugin::transcript::{self, CAPACITY, Kind, ParseError};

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
