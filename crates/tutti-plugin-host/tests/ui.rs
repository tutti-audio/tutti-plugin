//! What the types of the lifecycle refuse to compile.

#[test]
fn the_lifecycle_types_say_what_compiles() {
    let cases = trybuild::TestCases::new();
    cases.compile_fail("tests/ui/fail/*.rs");
    #[cfg(feature = "ara")]
    cases.compile_fail("tests/ui/ara/*.rs");
}
