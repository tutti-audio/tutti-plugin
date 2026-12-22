use tutti_plugin_types::NoteId;
use tutti_test_support::range_contract::{RangeContract, check_range_contract};

const IDS: RangeContract<'static, NoteId, i32> = RangeContract {
    new: NoteId::new,
    get: NoteId::get,
    valid: &[0, 1, i32::MAX],
    // -1 is how both formats write "no id".
    invalid: &[-1, -2, i32::MIN],
};

#[test]
fn a_note_id_is_a_non_negative_i32() {
    check_range_contract(&IDS);
}

#[cfg(feature = "serde")]
#[test]
fn a_note_id_reads_back_through_its_range() {
    tutti_test_support::range_contract::check_range_serde(&IDS);
}
