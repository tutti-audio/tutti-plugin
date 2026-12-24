//! The state dictionary and its bytes.

use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::AnyObject;
use objc2_foundation::{
    NSData, NSDictionary, NSPropertyListFormat, NSPropertyListMutabilityOptions,
    NSPropertyListSerialization, NSString, ns_string,
};

/// A state of the unit.
pub(super) type Dictionary = NSDictionary<NSString, AnyObject>;

/// The dictionary with `blob`.
pub(super) fn dictionary(blob: &[u8]) -> Retained<Dictionary> {
    let data = NSData::with_bytes(blob);
    let data: &AnyObject = &data;
    NSDictionary::from_slices(&[ns_string!("tutti.shared")], &[data])
}

/// The blob of a state of this plugin.
pub(super) fn blob(dictionary: &Dictionary) -> Option<Vec<u8>> {
    let data = dictionary.objectForKey(ns_string!("tutti.shared"))?;
    data.downcast::<NSData>().ok().map(|data| data.to_vec())
}

/// The bytes of a unit's state (a binary property list) that holds `blob`.
///
/// # Panics
///
/// Never: a dictionary of data is a property list.
#[must_use]
pub fn state_property_list(blob: &[u8]) -> Vec<u8> {
    autoreleasepool(|_| {
        let dictionary = dictionary(blob);
        let object: &AnyObject = &dictionary;
        // SAFETY: a dictionary of a string and data is a property list.
        let data = unsafe {
            NSPropertyListSerialization::dataWithPropertyList_format_options_error(
                object,
                NSPropertyListFormat::BinaryFormat_v1_0,
                0,
            )
        };
        data.expect("a property list").to_vec()
    })
}

/// The blob a unit's state holds, `None` for bytes that are no state of this plugin.
#[must_use]
pub fn transcript_blob(property_list: &[u8]) -> Option<Vec<u8>> {
    autoreleasepool(|_| {
        let data = NSData::with_bytes(property_list);
        // SAFETY: the options are valid, and a null format pointer asks for none.
        let object = unsafe {
            NSPropertyListSerialization::propertyListWithData_options_format_error(
                &data,
                NSPropertyListMutabilityOptions::Immutable,
                std::ptr::null_mut(),
            )
        }
        .ok()?;
        let dictionary = object.downcast::<NSDictionary>().ok()?;
        let data = dictionary.objectForKey(ns_string!("tutti.shared"))?;
        data.downcast::<NSData>().ok().map(|data| data.to_vec())
    })
}
