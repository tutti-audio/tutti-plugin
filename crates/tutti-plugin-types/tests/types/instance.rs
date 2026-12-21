use std::collections::HashSet;
use tutti_plugin_types::InstanceId;

#[test]
fn identity_is_the_number() {
    assert_eq!(InstanceId(7), InstanceId(7));
    assert_ne!(InstanceId(7), InstanceId(8));
    assert!(InstanceId(1) < InstanceId(2));
    assert_eq!(InstanceId(42).to_string(), "42");
    let set: HashSet<_> = [InstanceId(1), InstanceId(1), InstanceId(2)].into();
    assert_eq!(set.len(), 2);
}
