use tutti_plugin_types::{NoteId, OutNoteId};
use tutti_test_support::range_contract::{RangeContract, check_range_contract};

const IDS: RangeContract<'static, NoteId, i32> = RangeContract {
    new: NoteId::new,
    get: NoteId::get,
    valid: &[0, 1, i32::MAX],
    // -1 is how both formats write "no id".
    invalid: &[-1, -2, i32::MIN],
};

// A plugin's output id is any `i32` but -1, VST 3's and CLAP's "no id"; VST 3 keeps -10000..=-1000 for plugin ids.
const OUT_IDS: RangeContract<'static, OutNoteId, i32> = RangeContract {
    new: OutNoteId::new,
    get: OutNoteId::get,
    valid: &[0, 1, -2, -1000, -10_000, i32::MIN, i32::MAX],
    invalid: &[-1],
};

#[test]
fn an_output_note_id_is_any_i32_but_minus_one() {
    check_range_contract(&OUT_IDS);
}

#[cfg(feature = "serde")]
#[test]
fn an_output_note_id_reads_back_through_its_range() {
    tutti_test_support::range_contract::check_range_serde(&OUT_IDS);
}

#[test]
fn a_note_id_is_a_non_negative_i32() {
    check_range_contract(&IDS);
}

#[cfg(feature = "serde")]
#[test]
fn a_note_id_reads_back_through_its_range() {
    tutti_test_support::range_contract::check_range_serde(&IDS);
}
