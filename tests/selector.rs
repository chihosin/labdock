use probe_rs::{
    config::Registry,
    probe::{DebugProbeInfo, DebugProbeSelector, ProbeFactory, cmsisdap::CmsisDapFactory},
};
use serde_json::json;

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

#[test]
fn catalog_matches_locked_backends() -> Result<(), Box<dyn std::error::Error>> {
    let drivers: [&dyn ProbeFactory; 2] = [
        &CmsisDapFactory,
        &probe_rs_espressif::espusbjtag::EspUsbJtagFactory,
    ];
    probe_rs_espressif::register_plugin();
    let registry = Registry::from_builtin_families();
    let mut targets = vec![];
    for name in ["nRF54L15", "esp32c3", "esp32c6", "esp32s3"] {
        let target = registry.get_target_by_name(name)?;
        let cores: Vec<_> = target
            .cores
            .iter()
            .map(|c| json!({"name":c.name,"type":c.core_type,"access":c.core_access_options}))
            .collect();
        let esp = name
            .strip_prefix("esp")
            .map(|_| name.parse::<espflash::target::Chip>().map(|chip| chip.id()))
            .transpose()?;
        targets.push(json!({"name":target.name,"cores":cores,"esp_id":esp,"algorithms":target.flash_algorithms.len()}));
    }
    let shipped: serde_json::Value =
        serde_json::from_str(include_str!("../src/hardware/catalog.json"))?;
    assert_eq!(
        shipped,
        json!({"targets":targets,"factories":drivers.map(|d|d.to_string()),"families":registry.families().len()}),
    );
    Ok(())
}
