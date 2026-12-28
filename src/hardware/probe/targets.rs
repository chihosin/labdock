use crate::Result;
use probe_rs::{
    config::{Chip, ChipFamily},
    probe::{ProbeFactory, cmsisdap::CmsisDapFactory},
};
use serde_json::{Value, json};

include!(concat!(env!("OUT_DIR"), "/families.rs"));

fn decode(bytes: &[u8]) -> Result<ChipFamily> {
    let (family, used) = bincode::serde::decode_from_slice(bytes, bincode::config::standard())?;
    if used != bytes.len() {
        return Err("invalid probe family extent".into());
    }
    Ok(family)
}

pub(super) fn with_target<T>(
    name: &str,
    use_chip: impl FnOnce(&ChipFamily, &Chip) -> Result<T>,
) -> Result<T> {
    let &(_, index) = TARGETS
        .iter()
        .find(|(target, _)| *target == name)
        .ok_or("unsupported probe target")?;
    let family = decode(FAMILIES[index])?;
    let chip = family
        .variants
        .iter()
        .find(|c| c.name == name)
        .ok_or("probe target mismatch")?;
    use_chip(&family, chip)
}

pub(in crate::hardware) fn catalog() -> Result<Value> {
    let drivers: [&dyn ProbeFactory; 2] = [
        &CmsisDapFactory,
        &probe_rs_espressif::espusbjtag::EspUsbJtagFactory,
    ];
    let mut targets = Vec::with_capacity(TARGETS.len());
    for &(name, _) in TARGETS {
        targets.push(with_target(name, describe)?);
    }
    Ok(
        json!({"targets":targets,"factories":drivers.map(|d|d.to_string()),"families":FAMILIES.len()}),
    )
}

fn describe(_: &ChipFamily, chip: &Chip) -> Result<Value> {
    let cores: Vec<_> = chip
        .cores
        .iter()
        .map(|c| json!({"name":c.name,"type":c.core_type,"access":c.core_access_options}))
        .collect();
    let esp = chip
        .name
        .strip_prefix("esp")
        .map(|_| {
            chip.name
                .parse::<espflash::target::Chip>()
                .map(|chip| chip.id())
        })
        .transpose()?;
    Ok(json!({
        "name":chip.name,"cores":cores,"esp_id":esp,"algorithms":chip.flash_algorithms.len()
    }))
}

pub(super) fn esp_chain(name: &str) -> Result<(Vec<probe_rs_target::ScanChainElement>, u32)> {
    use probe_rs_target::{CoreAccessOptions, CoreType, MemoryRegion};
    with_target(name, |family, target| {
        let chain = target
            .jtag
            .as_ref()
            .and_then(|j| j.scan_chain.as_ref())
            .ok_or("missing JTAG chain")?;
        let count = if name == "esp32s3" { 2 } else { 1 };
        if chain.len() != count
            || target.cores.len() != count
            || chain.iter().any(|tap| tap.ir_len() != 5)
        {
            return Err("unexpected ESP scan chain".into());
        }
        for (index, core) in target.cores.iter().enumerate() {
            match (&core.core_access_options, core.core_type) {
                (CoreAccessOptions::Xtensa(x), CoreType::Xtensa)
                    if count == 2 && x.jtag_tap == Some(index) => {}
                (CoreAccessOptions::Riscv(x), CoreType::Riscv)
                    if count == 1
                        && x.hart_id.unwrap_or(0) == 0
                        && x.mem_ap.is_none()
                        && x.jtag_tap.unwrap_or(0) == 0 =>
                {
                    use crate::debug::riscv::Target;
                    let ram = if name == "esp32c3" {
                        Target::Esp32c3
                    } else {
                        Target::Esp32c6
                    }
                    .ram();
                    let fits = target.memory_map.iter().any(|region| {
                        matches!(region, MemoryRegion::Ram(r)
                            if r.range.start <= ram.start.into() && r.range.end >= ram.end.into())
                    });
                    if !fits {
                        return Err("unexpected ESP debug RAM".into());
                    }
                }
                _ => return Err("unexpected ESP core selection".into()),
            }
        }
        let id = family
            .chip_detection
            .iter()
            .filter_map(|m| m.as_espressif())
            .find(|d| d.variants.values().any(|v| v == name))
            .ok_or("missing ESP chip detection")?
            .idcode;
        Ok((chain.clone(), id))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn index_preserves_all_upstream_families() {
        probe_rs_espressif::register_plugin();
        let registry = probe_rs::config::Registry::from_builtin_families();
        assert_eq!(registry.families().len(), FAMILIES.len());
        for (bytes, upstream) in FAMILIES.iter().zip(registry.families()) {
            let family = decode(bytes).unwrap();
            assert_eq!(family.name, upstream.name);
            assert!(
                serde_json::to_value(family).unwrap() == serde_json::to_value(upstream).unwrap(),
                "target data differs for {}",
                upstream.name
            );
        }
        assert!(registry.get_target_by_name("RP2040").is_ok());
    }

    #[test]
    fn independent_lookups_do_not_grant_access() {
        std::thread::scope(|scope| {
            for &(name, _) in TARGETS {
                scope.spawn(move || {
                    with_target(name, |_, chip| {
                        assert_eq!(chip.name, name);
                        Ok(())
                    })
                    .unwrap()
                });
            }
        });
        for name in ["", "esp32", "ESP32C6", "nRF54L", "RP2040"] {
            assert!(with_target(name, |_, _| Ok(())).is_err());
        }
        assert_eq!(catalog().unwrap(), catalog().unwrap());
    }
}
