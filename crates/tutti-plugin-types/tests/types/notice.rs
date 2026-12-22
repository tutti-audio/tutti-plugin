use tutti_plugin_types::RestartReasons;

#[test]
fn the_reason_bits_are_pinned() {
    assert_eq!(RestartReasons::RELOAD.bits(), 0x01);
    assert_eq!(RestartReasons::PORTS.bits(), 0x02);
    assert_eq!(RestartReasons::LATENCY.bits(), 0x04);
    assert_eq!(RestartReasons::all().bits(), 0x07);
    assert!(RestartReasons::default().is_empty());
}
