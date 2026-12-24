use tutti_plugin_db::{AttemptId, AuId, ClapId, ClassUid, Format, ParseIdError, PluginId};

/// `inline_uid(0xE831FF31, 0xF2D54301, 0x928EBBEE, 0x25697802)` printed by Steinberg's `FUID::toString`, the text
/// `moduleinfo.json` writes in `CID`.
const PRINTED: &str = "E831FF31F2D54301928EBBEE25697802";
const BYTES: [u8; 16] = [
    0xE8, 0x31, 0xFF, 0x31, 0xF2, 0xD5, 0x43, 0x01, 0x92, 0x8E, 0xBB, 0xEE, 0x25, 0x69, 0x78, 0x02,
];

#[test]
fn class_uid_prints_the_bytes_in_printed_order_in_uppercase() {
    assert_eq!(ClassUid::from(BYTES).to_string(), PRINTED);
}

#[test]
fn class_uid_parses_either_case_to_the_same_bytes() {
    let upper: ClassUid = PRINTED.parse().unwrap();
    let lower: ClassUid = PRINTED.to_lowercase().parse().unwrap();
    assert_eq!(upper.as_bytes(), &BYTES);
    assert_eq!(upper, lower);
}

#[test]
fn class_uid_refuses_what_is_not_32_hex_digits() {
    let bad = [
        "",
        &PRINTED[..31],
        &format!("{PRINTED}0"),
        "G831FF31F2D54301928EBBEE25697802",
        "E831FF31-F2D5-4301-928E-BBEE25697802",
        " E831FF31F2D54301928EBBEE2569780",
        // 32 bytes but not ASCII digits: two 3-byte characters and 26 digits.
        "€€E831FF31F2D54301928EBBEE25",
    ];
    for text in bad {
        assert!(text.parse::<ClassUid>().is_err(), "{text:?} parsed");
    }
}

#[test]
fn attempt_id_prints_lowercase_and_round_trips() {
    let id = AttemptId::from(BYTES);
    assert_eq!(id.to_string(), PRINTED.to_lowercase());
    assert_eq!(id.to_string().parse::<AttemptId>().unwrap(), id);
    assert_eq!(PRINTED.parse::<AttemptId>().unwrap(), id);
    assert!("e831".parse::<AttemptId>().is_err());
}

#[test]
fn clap_id_refuses_blank_and_nul_and_keeps_every_byte() {
    for text in ["", " ", "\t\n", "a\0b", "\0"] {
        assert!(ClapId::new(text.to_owned()).is_none(), "{text:?} accepted");
    }
    // Never trimmed or case-folded: these are three different ids.
    let ids: Vec<ClapId> = ["com.x.Synth", "com.x.synth", "com.x.synth "]
        .map(|text| ClapId::new(text.to_owned()).unwrap())
        .into();
    assert_eq!(ids[2].as_str(), "com.x.synth ");
    assert_ne!(ids[0], ids[1]);
    assert_ne!(ids[1], ids[2]);
}

#[test]
fn plugin_id_text_round_trips() {
    let clap = PluginId::Clap(ClapId::new("com.example.synth".to_owned()).unwrap());
    let vst3 = PluginId::Vst3(ClassUid::from(BYTES));
    assert_eq!(clap.to_string(), "clap:com.example.synth");
    assert_eq!(vst3.to_string(), format!("vst3:{PRINTED}"));
    for id in [clap, vst3] {
        assert_eq!(id.to_string().parse::<PluginId>().unwrap(), id);
    }
    assert_eq!(
        format!("vst3:{}", PRINTED.to_lowercase())
            .parse::<PluginId>()
            .unwrap()
            .to_string(),
        format!("vst3:{PRINTED}")
    );
}

#[test]
fn clap_id_may_hold_a_colon() {
    let id: PluginId = "clap:com.x:y".parse().unwrap();
    assert_eq!(
        id,
        PluginId::Clap(ClapId::new("com.x:y".to_owned()).unwrap())
    );
}

#[test]
fn plugin_id_reports_its_format() {
    assert_eq!("clap:a".parse::<PluginId>().unwrap().format(), Format::Clap);
    assert_eq!(PluginId::Vst3(ClassUid::from(BYTES)).format(), Format::Vst3);
}

#[test]
fn a_bad_plugin_id_is_a_parse_id_error_naming_the_input() {
    // The error names the part that failed: the whole text without a known prefix, the rest after one.
    for (text, named) in [
        ("", ""),
        ("au:x", "x"),
        ("au:aufx/dely/app", "aufx/dely/app"),
        ("au:aufx/dely/appl ", "aufx/dely/appl "),
        ("au:aufx-dely-appl", "aufx-dely-appl"),
        ("aax:x", "aax:x"),
        ("CLAP:x", "CLAP:x"),
        ("com.example.synth", "com.example.synth"),
        ("clap:", ""),
        ("clap: ", " "),
        ("vst3:xyz", "xyz"),
    ] {
        let err: ParseIdError = text.parse::<PluginId>().unwrap_err();
        assert!(
            err.to_string().ends_with(&format!("{named:?}")),
            "{text:?}: {err}"
        );
    }
}

#[test]
fn ids_order_by_format_then_value() {
    let clap_b: PluginId = "clap:b".parse().unwrap();
    let clap_a: PluginId = "clap:a".parse().unwrap();
    let vst3 = PluginId::Vst3(ClassUid::from([0; 16]));
    let mut ids = vec![vst3.clone(), clap_b.clone(), clap_a.clone()];
    ids.sort();
    assert_eq!(ids, [clap_a, clap_b, vst3]);
}

#[test]
fn format_text_is_one_form_for_display_from_str_and_serde() {
    for (format, text) in [
        (Format::Clap, "clap"),
        (Format::Vst3, "vst3"),
        (Format::Au, "au"),
    ] {
        assert_eq!(format.to_string(), text);
        assert_eq!(text.parse::<Format>().unwrap(), format);
    }
    assert!("Clap".parse::<Format>().is_err());
    assert!("aax".parse::<Format>().is_err());
}

#[test]
fn clap_id_is_a_str_and_a_moved_string_keeps_its_bytes() {
    let id = ClapId::new("com.x.a".to_owned()).unwrap();
    assert_eq!(AsRef::<str>::as_ref(&id), "com.x.a");
    assert_eq!(ClapId::try_from("com.x.a".to_owned()).unwrap(), id);
    assert!(ClapId::try_from(" ".to_owned()).is_err());
}

#[test]
fn an_audio_unit_id_round_trips_whatever_its_codes_hold() {
    let id = |kind, subtype, manufacturer| AuId {
        kind,
        subtype,
        manufacturer,
    };
    for (id, text) in [
        (id(*b"aufx", *b"dely", *b"appl"), "au:aufx/dely/appl"),
        (id(*b"aumu", *b"a/b ", *b"0x12"), "au:aumu/a/b /0x12"),
        (
            id(*b"aumf", *b"\0\0\x01\xFF", *b"/// "),
            "au:aumf/0x000001FF//// ",
        ),
    ] {
        let id = PluginId::from(id);
        assert_eq!(id.to_string(), text);
        assert_eq!(text.parse::<PluginId>().unwrap(), id);
        assert_eq!(id.format(), Format::Au);
    }
}
