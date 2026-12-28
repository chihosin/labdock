use super::core::{entry, halt, resume, status, store};
use super::*;

use sha2::{Digest, Sha256};
const CONFIG: u32 = 0x5004b500;
const READY: u32 = 0x5004b400;
const ERROR: u32 = 0x5004b10c;

fn ready(bus: &mut Transfer<'_>) -> Result<()> {
    let until = Instant::now() + Duration::from_millis(300);
    while load(bus, READY)? != 1 {
        if Instant::now() >= until {
            return Err("RRAMC busy".into());
        }
    }
    if load(bus, ERROR)? != 0 {
        return Err("RRAMC access error".into());
    }
    Ok(())
}

use crate::image::mcuboot::{compatible, layout, mcuboot_end, tlv_size, verified_tlv};
fn check_slot(bus: &mut Transfer<'_>, application: Option<&[u8]>) -> Result<()> {
    let mut header = memory::line(bus, 0x20000)?.to_vec();
    header.extend(memory::line(bus, 0x20010)?);
    let end = mcuboot_end(&header).ok_or("unknown MCUboot layout")?;
    if end + 16 > 0xd0000 {
        return Err("invalid MCUboot extent".into());
    }
    let start = 0x20000 + end as u32;
    let mut tlv = memory::line(bus, start)?.to_vec();
    let len = tlv_size(&tlv).ok_or("unknown MCUboot trailer")?;
    if end + len > 0xd0000 {
        return Err("trailer exceeds application slot".into());
    }
    while tlv.len() < len {
        let next = start + tlv.len() as u32;
        // A partial final line can end exactly at the slot boundary.
        let base = next.min(0xf0000 - 16);
        tlv.extend_from_slice(&memory::line(bus, base)?[(next - base) as usize..]);
    }
    tlv.truncate(len);
    if let Some(new) = application {
        if !compatible(&tlv, new) {
            return Err("MCUboot key or signature type mismatch".into());
        }
    } else {
        layout(&tlv).ok_or("unsupported MCUboot TLV")?;
        if end + len > 0xcc000 {
            return Err("no approved padding".into());
        }
    }
    Ok(())
}

fn matches_image(bus: &mut Transfer<'_>, address: u32, image: &[u8]) -> Result<bool> {
    for (i, chunk) in image.as_chunks::<16>().0.iter().enumerate() {
        if &memory::line(bus, address + i as u32 * 16)? != chunk {
            return Ok(false);
        }
    }
    Ok(true)
}

fn idle_config(bus: &mut Transfer<'_>) -> Result<u32> {
    let config = load(bus, CONFIG)?;
    if config & !0x3f00 != 0 {
        return Err("RRAMC in use".into());
    }
    ready(bus)?;
    Ok(config)
}

fn update(
    bus: &mut Transfer<'_>,
    address: u32,
    image: &[u8],
    previous: &str,
    dirty: &mut bool,
) -> Result<bool> {
    let config = idle_config(bus)?;
    let mut old = Sha256::new();
    let lines = image.as_chunks::<16>().0;
    let mut changes = Vec::new();
    for (i, chunk) in lines.iter().enumerate() {
        let addr = address + i as u32 * 16;
        let current = memory::line(bus, addr)?;
        if &current != chunk {
            // The largest approved slot has 53,248 lines.
            changes.push(u16::try_from(i)?);
        }
        old.update(current);
    }
    ready(bus)?;
    if changes.is_empty() {
        return Ok(false);
    }
    if crate::hex(&old.finalize()) != previous {
        return Err("RRAM preimage mismatch".into());
    }
    if status(bus)? & 0x20001 != 0x20001 {
        return Err("halt lost".into());
    }
    let written = (|| -> Result<()> {
        store(bus, CONFIG, 1)?;
        if load(bus, CONFIG)? != 1 {
            return Err("RRAMC mode".into());
        }
        for i in changes {
            let addr = address + u32::from(i) * 16;
            *dirty = true;
            Memory(bus).write_mem_32bit(addr.into(), &lines[usize::from(i)])?;
            ready(bus)?;
        }
        Ok(())
    })();
    if written.is_err() {
        let s = dp_word(bus)?;
        clear_fault(bus, s)?;
    }
    store(bus, CONFIG, config)?;
    if load(bus, CONFIG)? != config {
        return Err("RRAMC restoration failed".into());
    }
    written?;
    if !matches_image(bus, address, image)? {
        return Err("RRAM readback mismatch".into());
    }
    ready(bus)?;
    Ok(true)
}

pub(in crate::hardware) fn program(
    send: impl FnMut(&[u8]) -> Result<Vec<u8>>,
    address: u32,
    image: &[u8],
    previous: &str,
) -> Result<Value> {
    if !u32::try_from(image.len()).is_ok_and(|size| crate::image::rram_write_extent(address, size))
    {
        return Err("unapproved RRAM extent".into());
    }
    let application = match address {
        0 => {
            crate::image::validate("nrf54l15", 0, image)?;
            None
        }
        0x20000 => Some(verified_tlv(image).ok_or("bad application")?),
        0xec000 => None,
        _ => return Err("unapproved RRAM extent".into()),
    };
    let reset = address != 0xec000;
    powered(send, "r2-program", |bus| {
        ap(bus, |bus| {
            let before = entry(bus)?;
            // Halting a live radio for a full slot comparison can miss a deadline.
            // Never use the running comparison to authorize a write.
            if application.is_some() {
                let config = idle_config(bus)?;
                let same = matches_image(bus, address, image)?;
                if same {
                    check_slot(bus, application)?;
                }
                if idle_config(bus)? != config {
                    return Err("RRAMC changed during comparison".into());
                }
                verify_running(bus, &before)?;
                if same {
                    return Ok(json!({"changed":false,"running":true,"reset":false}));
                }
            }
            let mut dirty = false;
            let result = halt(bus).and_then(|_| {
                if address == 0 {
                    check_boot_config(bus)?;
                } else {
                    check_slot(bus, application)?;
                }
                update(bus, address, image, previous, &mut dirty)
            });
            if dirty && reset {
                result
                    .as_ref()
                    .map_err(|e| format!("application unverified, keep halted: {e}"))?;
                system_reset(bus)?;
                std::thread::sleep(Duration::from_millis(100));
                if load(bus, DHCSR)? & RESET_ST == 0 {
                    return Err("application reset unknown".into());
                }
            }
            resume(bus)?;
            let changed = result?;
            let after = observe(bus, false)?;
            if before["watch_after"] != after["watch_after"]
                || (!reset && before["cause_after"] != after["cause_after"])
            {
                return Err("target changed".into());
            }
            Ok(json!({"changed":changed,"running":true,"reset":reset&&dirty}))
        })
    })
}

fn verify_running(bus: &mut Transfer<'_>, initial: &Value) -> Result<()> {
    let exit = entry(bus)?;
    if initial["watch_after"] != exit["watch_after"]
        || initial["cause_after"] != exit["cause_after"]
        || exit["entry"].as_u64().unwrap() & u64::from(RESET_ST) != 0
    {
        return Err("state changed during live read".into());
    }
    Ok(())
}

fn check_boot_config(bus: &mut Transfer<'_>) -> Result<()> {
    // Never try to change boot protection to make a standalone write succeed.
    if load(bus, 0xffd080)? != u32::MAX {
        return Err("configured UICR.BOOTCONF, refusing boot replacement".into());
    }
    Ok(())
}

pub(in crate::hardware) fn digest(
    send: impl FnMut(&[u8]) -> Result<Vec<u8>>,
    size: u32,
    standalone: bool,
) -> Result<Value> {
    if !crate::image::rram_extent(standalone, size) {
        return Err("invalid RRAM digest extent".into());
    }
    powered(send, "r2-digest", |bus| {
        ap(bus, |bus| {
            let initial = entry(bus)?;
            let address = if standalone {
                check_boot_config(bus)?;
                0
            } else {
                0x20000
            };
            let mut sha = Sha256::new();
            let deadline = Instant::now() + Duration::from_secs(300);
            for offset in (0..size).step_by(16) {
                if Instant::now() > deadline {
                    return Err("RRAM digest timed out".into());
                }
                sha.update(memory::line(bus, address + offset)?);
            }
            verify_running(bus, &initial)?;
            Ok(
                json!({"address":address,"size":size,"sha256":crate::hex(&sha.finalize()),"running":true}),
            )
        })
    })
}
