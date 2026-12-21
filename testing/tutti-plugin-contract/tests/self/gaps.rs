use tutti_plugin_contract::{Format, Gap, check_case, ratchet};

const GAP: Gap = Gap {
    case: "c",
    text: "the figure",
};

#[test]
fn a_case_that_fails_and_is_no_gap_is_an_error() {
    let problem = check_case(&[], "c", || assert_eq!(1, 2, "the figure")).unwrap_err();
    assert!(problem.starts_with("c: "), "{problem}");
}

#[test]
fn a_case_that_passes_and_is_no_gap_is_fine() {
    assert_eq!(check_case(&[], "c", || ()), Ok(()));
}

#[test]
fn a_gapped_case_that_fails_with_the_gaps_text_is_fine() {
    assert_eq!(
        check_case(&[GAP], "c", || panic!(
            "not the figure it wants: the figure"
        )),
        Ok(())
    );
}

#[test]
fn a_gapped_case_that_passes_is_an_error_so_a_closed_gap_is_removed() {
    let problem = check_case(&[GAP], "c", || ()).unwrap_err();
    assert!(problem.contains("remove the gap"), "{problem}");
}

#[test]
fn a_gapped_case_that_fails_with_other_text_is_an_error() {
    let problem = check_case(&[GAP], "c", || panic!("something else")).unwrap_err();
    assert!(problem.contains("another message"), "{problem}");
}

#[test]
fn a_gap_applies_to_its_own_case_only() {
    assert!(check_case(&[GAP], "d", || panic!("the figure")).is_err());
}

#[test]
fn a_gap_count_that_is_not_the_ratchet_fails() {
    let found = ratchet(Format::ALL[0], &[], 1).unwrap_err();
    assert!(
        found.iter().any(|p| p.contains("the ratchet says 1")),
        "{found:?}"
    );
}

#[test]
fn a_gap_that_names_no_case_fails() {
    let wrong = [Gap {
        case: "no_such_case",
        text: "x",
    }];
    let found = ratchet(Format::ALL[0], &wrong, 1).unwrap_err();
    assert!(
        found.iter().any(|p| p.contains("does not exist")),
        "{found:?}"
    );
}

#[test]
fn a_gap_that_names_a_case_at_its_count_holds() {
    let right = [Gap {
        case: "load_by_id",
        text: "x",
    }];
    assert_eq!(ratchet(Format::ALL[0], &right, 1), Ok(()));
}

/// A case about a controller class has no trial for a format with none, and a gap cannot name it there.
#[cfg(all(feature = "clap", feature = "vst3"))]
#[test]
fn the_controller_case_is_listed_for_vst3_only() {
    use tutti_plugin_contract::cases;
    let has = |format| {
        cases(format)
            .iter()
            .any(|(n, _)| *n == "controller_class_is_not_a_plugin")
    };
    assert!(has(Format::Vst3));
    assert!(!has(Format::Clap));
    let gap = [Gap {
        case: "controller_class_is_not_a_plugin",
        text: "x",
    }];
    assert!(ratchet(Format::Clap, &gap, 1).is_err());
    assert_eq!(ratchet(Format::Vst3, &gap, 1), Ok(()));
}
