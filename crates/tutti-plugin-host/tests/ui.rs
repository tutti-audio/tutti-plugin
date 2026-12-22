//! What the types of the lifecycle refuse to compile.

// With no format on, a `Plugin` has no value and the compiler words these errors differently.
#![cfg(any(feature = "clap", feature = "vst3"))]

#[test]
fn the_lifecycle_types_say_what_compiles() {
    let cases = trybuild::TestCases::new();
    cases.compile_fail("tests/ui/fail/*.rs");
}
