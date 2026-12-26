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
    let mut header = line(bus, 0x20000, None)?;
    header.extend(line(bus, 0x20010, None)?);
    let end = mcuboot_end(&header).ok_or("unknown MCUboot layout")?;
    if end + 16 > 0xd0000 {
        return Err("invalid MCUboot extent".into());
    }
    let start = 0x20000 + end as u32;
    let mut tlv = line(bus, start, None)?;
    let len = tlv_size(&tlv).ok_or("unknown MCUboot trailer")?;
    if end + len > 0xd0000 {
        return Err("trailer exceeds application slot".into());
    }
    while tlv.len() < len {
        let next = start + tlv.len() as u32;
        // A partial final line can end exactly at the slot boundary.
        let base = next.min(0xf0000 - 16);
        tlv.extend_from_slice(&line(bus, base, None)?[(next - base) as usize..]);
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

fn update(
    bus: &mut Transfer<'_>,
    address: u32,
    image: &[u8],
    previous: &str,
    dirty: &mut bool,
) -> Result<bool> {
    let config = load(bus, CONFIG)?;
    if config & !0x3f00 != 0 {
        return Err("RRAMC in use".into());
    }
    ready(bus)?;
    let mut old = Sha256::new();
    let mut changes = vec![];
    for (i, chunk) in image.as_chunks::<16>().0.iter().enumerate() {
        let addr = address + i as u32 * 16;
        let current = line(bus, addr, None)?;
        if current != chunk {
            changes.push((addr, chunk))
        }
        old.update(&current);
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
        for (addr, data) in changes {
            *dirty = true;
            line(bus, addr, Some(data))?;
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
    for (i, chunk) in image.as_chunks::<16>().0.iter().enumerate() {
        if line(bus, address + i as u32 * 16, None)? != chunk {
            return Err("RRAM readback mismatch".into());
        }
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
    let application = match address {
        0x20000 if image.len() <= 0xd0000 => Some(verified_tlv(image).ok_or("bad application")?),
        0xec000 if image.len() == 16 => None,
        _ => return Err("unapproved RRAM extent".into()),
    };
    powered(send, "r2-program", |bus| {
        ap(bus, |bus| {
            let before = entry(bus)?;
            let mut dirty = false;
            let result = halt(bus).and_then(|_| {
                check_slot(bus, application)?;
                update(bus, address, image, previous, &mut dirty)
            });
            if dirty && application.is_some() {
                result
                    .as_ref()
                    .map_err(|e| format!("application unverified, keep halted: {e}"))?;
                store(bus, 0xe000ed0c, 0x05fa0004)?;
                std::thread::sleep(Duration::from_millis(100));
                if load(bus, DHCSR)? & RESET_ST == 0 {
                    return Err("application reset unknown".into());
                }
            }
            resume(bus)?;
            let changed = result?;
            let after = observe(bus, false)?;
            if before["watch_after"] != after["watch_after"]
                || (application.is_none() && before["cause_after"] != after["cause_after"])
            {
                return Err("target changed".into());
            }
            Ok(json!({"changed":changed,"running":true,"reset":application.is_some()&&dirty}))
        })
    })
}

pub(in crate::hardware) fn digest(
    send: impl FnMut(&[u8]) -> Result<Vec<u8>>,
    size: u32,
) -> Result<Value> {
    if !(16..=0xd0000).contains(&size) || !size.is_multiple_of(16) {
        return Err("invalid RRAM digest extent".into());
    }
    powered(send, "r2-digest", |bus| {
        ap(bus, |bus| {
            let initial = entry(bus)?;
            let mut sha = Sha256::new();
            let deadline = Instant::now() + Duration::from_secs(300);
            for offset in (0..size).step_by(16) {
                if Instant::now() > deadline {
                    return Err("RRAM digest timed out".into());
                }
                sha.update(line(bus, 0x20000 + offset, None)?);
            }
            let exit = observe(bus, false)?;
            if initial["watch_after"] != exit["watch_after"]
                || initial["cause_after"] != exit["cause_after"]
                || exit["entry"].as_u64().unwrap() & u64::from(RESET_ST) != 0
            {
                return Err("state changed during digest".into());
            }
            Ok(
                json!({"address":0x20000,"size":size,"sha256":crate::hex(&sha.finalize()),"running":true}),
            )
        })
    })
}
