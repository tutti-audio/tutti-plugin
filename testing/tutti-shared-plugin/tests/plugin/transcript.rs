use tutti_shared_plugin::transcript::{self, CAPACITY, FAREWELLS, Kind, ParseError};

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

/// What follows the records: the saving object's serial, then each ended object's serial and record kinds, then the
/// handles of the windows the library's editors are in, then the host's name and version, then what the last save and
/// the last load were for.
fn tail(serial: u32, farewells: &[(u32, &[u8])], parents: &[u64]) -> Vec<u8> {
    let mut b = serial.to_le_bytes().to_vec();
    b.extend((farewells.len() as u32).to_le_bytes());
    for (serial, kinds) in farewells {
        b.extend(serial.to_le_bytes());
        b.extend((kinds.len() as u32).to_le_bytes());
        b.extend(*kinds);
    }
    b.extend((parents.len() as u32).to_le_bytes());
    for parent in parents {
        b.extend(parent.to_le_bytes());
    }
    for text in ["a host", "1.2"] {
        b.extend((text.len() as u32).to_le_bytes());
        b.extend(text.bytes());
    }
    for purpose in [2u32, 1] {
        b.extend(purpose.to_le_bytes());
    }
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
    b.extend(tail(9, &[(4, &[0, 13])], &[7, 1 << 40]));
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
    assert_eq!(saved.serial, 9);
    assert_eq!(saved.farewell(4), Some(&[Kind::Init, Kind::Terminate][..]));
    assert_eq!(saved.farewell(9), None);
    assert_eq!(saved.parents, [7, 1 << 40]);
    assert_eq!((&*saved.host_name, &*saved.host_version), ("a host", "1.2"));
    assert_eq!((saved.saved_for, saved.loaded_for), (2, 1));
}

#[test]
fn the_reader_refuses_what_is_not_a_state() {
    let good = head(0, 0, 1)
        .into_iter()
        .chain(record(0, 0, 0.0))
        .chain(tail(1, &[], &[]))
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
    let mut crowd = head(0, 0, 0);
    crowd.extend(1u32.to_le_bytes());
    crowd.extend((FAREWELLS as u32 + 1).to_le_bytes());
    assert_eq!(
        transcript::parse(&crowd),
        Err(ParseError::TooManyFarewells(FAREWELLS as u32 + 1))
    );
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
fn a_destroyed_plugin_is_remembered_by_its_serial() {
    let remaining = Plugin::new();
    let serial = {
        let ended = Plugin::new();
        assert!(ended.activate(44_100.0, 1, 256));
        ended.deactivate();
        ended.saved().serial
    };
    let saved = remaining.saved();
    assert_ne!(saved.serial, serial);
    assert_eq!(
        saved.farewell(serial),
        Some(
            &[
                Kind::Init,
                Kind::MinBlock,
                Kind::Activate,
                Kind::Deactivate,
                Kind::Terminate
            ][..]
        )
    );
    let own: Vec<Kind> = saved.records.iter().map(|r| r.kind).collect();
    assert_eq!(own, [Kind::Init]);
}

#[test]
fn a_kind_is_named_by_its_code() {
    // The codes are the kinds' positions in their declaration, which a blob's records carry.
    for (code, kind) in [
        (0, Kind::Init),
        (10, Kind::Connect),
        (11, Kind::MinBlock),
        (12, Kind::EventBusActive),
        (13, Kind::Terminate),
        (14, Kind::Layout),
        (15, Kind::Block),
        (16, Kind::BusChannels),
        (17, Kind::BusSilence),
        (18, Kind::OutputLists),
        (19, Kind::RenderMode),
        (20, Kind::ParamIn),
        (21, Kind::ParamAt),
        (22, Kind::ParamCookie),
        (23, Kind::ControllerSet),
        (24, Kind::BeginEdit),
        (25, Kind::EndEdit),
        (26, Kind::NoteOn),
        (27, Kind::NoteOff),
        (28, Kind::NoteAt),
        (29, Kind::NoteVelocity),
        (30, Kind::Midi),
        (31, Kind::SysEx),
        (32, Kind::SysExBytes),
        (33, Kind::Expression),
        (34, Kind::Pressure),
        (35, Kind::EventFor),
        (36, Kind::EventAt),
        (37, Kind::MainThread),
        (38, Kind::Transport),
        (39, Kind::TransportValue),
        (40, Kind::Flush),
        (41, Kind::EditorCreate),
        (42, Kind::EditorFrame),
        (43, Kind::EditorScale),
        (44, Kind::EditorParent),
        (45, Kind::EditorShow),
        (46, Kind::EditorSize),
        (47, Kind::EditorCanResize),
        (48, Kind::EditorAdjust),
        (49, Kind::EditorSetSize),
        (50, Kind::EditorRemoved),
        (51, Kind::EditorDestroy),
        (52, Kind::EditorAnswer),
        (53, Kind::TimerCalled),
        (54, Kind::FdCalled),
        (55, Kind::Modulation),
        (56, Kind::ModulationAt),
        (57, Kind::NoteChoke),
        (58, Kind::EditorFocus),
        (59, Kind::EditorKey),
        (63, Kind::MenuPopup),
        (64, Kind::MenuPopulate),
        (65, Kind::MenuRun),
        (66, Kind::Ump),
        (67, Kind::Automation),
        (68, Kind::Mapping),
        (69, Kind::IndicationText),
        (70, Kind::IndicationColor),
    ] {
        assert_eq!(Kind::from_code(code), Some(kind));
    }
    assert_eq!(Kind::from_code(71), None);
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
