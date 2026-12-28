use probe_rs::probe::{DebugProbeInfo, DebugProbeSelector, cmsisdap::CmsisDapFactory};

fn info(serial: &str) -> DebugProbeInfo {
    DebugProbeInfo::new(
        "fixture",
        0x1a86,
        0x5021,
        Some(serial.into()),
        &CmsisDapFactory,
        Some(3),
        false,
    )
}

#[test]
fn upstream_selector_accepts_a_second_physical_identity() {
    let selected = info("4142");
    let selector = DebugProbeSelector::from(&selected);
    assert!(selector.matches_probe(&selected));
    assert!(selector.matches_probe(&info("AB")));
    assert!(!selector.matches_probe(&info("AC")));
}
