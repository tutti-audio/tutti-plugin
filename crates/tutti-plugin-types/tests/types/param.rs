use tutti_plugin_types::{ParamFlags, ParamId, ParamInfo, ParamInfoError, ParamRange};

fn info(range: ParamRange, default: f64) -> Result<ParamInfo, ParamInfoError> {
    ParamInfo::new(
        ParamId::new(1),
        "p".to_owned(),
        vec![],
        range,
        default,
        ParamFlags::empty(),
    )
}

#[test]
fn the_default_must_lie_in_the_range() {
    let range = ParamRange::new(-12.0..=0.0).unwrap();
    assert_eq!(info(range, -12.0).unwrap().default_value(), -12.0);
    assert_eq!(info(range, 0.0).unwrap().default_value(), 0.0);
    assert!(
        matches!(info(range, 0.1), Err(ParamInfoError::DefaultOutOfRange { default, .. }) if default == 0.1)
    );
    assert!(info(range, -12.1).is_err());
    assert!(info(range, f64::NAN).is_err());
    assert!(info(range, f64::INFINITY).is_err());
}

#[test]
fn the_error_names_the_default_and_the_range() {
    let range = ParamRange::new(-12.0..=0.0).unwrap();
    let e = info(range, 3.0).unwrap_err();
    assert_eq!(e.to_string(), "the default 3 is not in the range -12..=0");
}

#[test]
fn the_fields_read_back() {
    let range = ParamRange::new(0.0..=1.0).unwrap();
    let p = ParamInfo::new(
        ParamId::new(0x4000_0001),
        "Cutoff".to_owned(),
        vec!["Filter".to_owned(), "Low".to_owned()],
        range,
        0.5,
        ParamFlags::AUTOMATABLE | ParamFlags::PERIODIC,
    )
    .unwrap();
    assert_eq!(p.id().get(), 0x4000_0001);
    assert_eq!(p.name(), "Cutoff");
    assert_eq!(p.group(), ["Filter", "Low"]);
    assert_eq!(p.range(), range);
    assert_eq!(p.flags(), ParamFlags::AUTOMATABLE | ParamFlags::PERIODIC);
}

#[test]
fn the_flag_bits_are_pinned() {
    assert_eq!(ParamFlags::AUTOMATABLE.bits(), 0x01);
    assert_eq!(ParamFlags::READ_ONLY.bits(), 0x02);
    assert_eq!(ParamFlags::HIDDEN.bits(), 0x04);
    assert_eq!(ParamFlags::BYPASS.bits(), 0x08);
    assert_eq!(ParamFlags::ENUM.bits(), 0x10);
    assert_eq!(ParamFlags::PERIODIC.bits(), 0x20);
    assert_eq!(ParamFlags::MODULATABLE.bits(), 0x40);
    assert_eq!(ParamFlags::all().bits(), 0x7f);
    assert!(ParamFlags::default().is_empty());
}
