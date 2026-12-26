use super::{DPIDR, Transfer, bank, connected, dp_word, target};
use crate::Result;
use serde_json::{Value, json};
use std::time::{Duration, Instant};

fn write(send: &mut Transfer<'_>, reg: u8, value: u32) -> Result<()> {
    let mut cmd = [5, 0, 1, reg, 0, 0, 0, 0];
    cmd[4..].copy_from_slice(&value.to_le_bytes());
    let reply = send(&cmd)?;
    if !reply.starts_with(&[5, 1, 1]) {
        return Err(format!("SWD write {reg} failed, status {:?}", reply.get(2)).into());
    }
    Ok(())
}
fn read(send: &mut Transfer<'_>, reg: u8) -> Result<u32> {
    let reply = send(&[5, 0, 1, reg])?;
    if !reply.starts_with(&[5, 1, 1]) || reply.len() < 7 {
        return Err(format!("SWD read {reg} failed, status {:?}", reply.get(2)).into());
    }
    Ok(u32::from_le_bytes(reply[3..7].try_into()?))
}
fn power(send: &mut Transfer<'_>, req: u32) -> Result<()> {
    write(send, 4, req)?;
    let until = Instant::now() + Duration::from_millis(250);
    loop {
        let status = dp_word(send)?;
        if status & 0xf0000000 == req * 3 {
            return Ok(());
        }
        if Instant::now() >= until {
            return Err(format!("power {req:#x} unconfirmed, CTRL/STAT {status:#x}").into());
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}
fn set_ap(send: &mut Transfer<'_>, reg: u8, value: u32) -> Result<()> {
    write(send, reg, value)?;
    let actual = read(send, reg | 2)?;
    if actual != value {
        return Err(format!("AP0 register {reg} mismatch {actual:#x}, expected {value:#x}").into());
    }
    Ok(())
}
fn load(send: &mut Transfer<'_>, addr: u32) -> Result<u32> {
    set_ap(send, 5, addr)?;
    read(send, 15).map_err(|e| format!("read at {addr:#x}: {e}").into())
}
fn line(bus: &mut Transfer<'_>, address: u32, data: Option<&[u8]>) -> Result<Vec<u8>> {
    let mut request = vec![5, 0, 8];
    for offset in (0..16).step_by(4) {
        request.push(5);
        request.extend((address + offset as u32).to_le_bytes());
        if let Some(bytes) = data {
            request.push(13);
            request.extend(&bytes[offset..offset + 4])
        } else {
            request.push(15)
        }
    }
    let reply = bus(&request)?;
    if !reply.starts_with(&[5, 8, 1]) {
        return Err("partial memory transfer".into());
    }
    if data.is_some() {
        Ok(vec![])
    } else {
        Ok(reply.get(3..19).ok_or("short memory read")?.to_vec())
    }
}

fn watch(send: &mut Transfer<'_>) -> Result<[u32; 4]> {
    Ok([
        load(send, 0x50108400)?,
        load(send, 0x5010850c)?,
        load(send, 0x50109400)?,
        load(send, 0x5010950c)?,
    ])
}
const DHCSR: u32 = 0xe000edf0;
const RESET_ST: u32 = 1 << 25;
fn running(status: u32) -> Result<()> {
    if status & ((1 << 17) | (1 << 19) | 3) != 0 {
        return Err(format!("unexpected core state {status:#010x}").into());
    }
    Ok(())
}
fn observe(send: &mut Transfer<'_>, reset: bool) -> Result<Value> {
    observe_state(send, reset, false)
}
fn observe_state(send: &mut Transfer<'_>, reset: bool, held: bool) -> Result<Value> {
    let state = |value: u32| -> Result<()> {
        if !held {
            return running(value);
        }
        if reset || value & ((1 << 17) | (1 << 19) | 15) != 0x20003 {
            return Err("expected clean halted core".into());
        }
        Ok(())
    };
    let part = load(send, 0xffc31c)?;
    if part != 0x54b15 {
        return Err(format!("unexpected FICR part {part:#010x}").into());
    }
    let variant = load(send, 0xffc320)?;
    let ram = load(send, 0xffc328)?;
    let rram = load(send, 0xffc32c)?;
    if matches!(variant, 0 | 0xffffffff | 0x41414142) || ram != 256 || rram != 1524 {
        return Err(format!("unexpected variant or capacity {variant:#010x} {ram}/{rram}").into());
    }
    let cpu = load(send, 0xe000ed00)?;
    if cpu & 0xff0ffff0 != 0x410fd210 {
        return Err(format!("unexpected CPUID {cpu:#010x}").into());
    }
    if reset && !super::super::session::measured_r2(variant, cpu) {
        return Err("R2 revision differs, no reset".into());
    }
    let before = watch(send)?;
    let cause = load(send, 0x5010e600)?;
    let entry = load(send, DHCSR)?;
    state(entry)?;
    let mut seen = false;
    if reset {
        if before[0] != 0 || before[2] != 0 || load(send, 0xe000edfc)? & 1 != 0 {
            return Err("active watchdog or vector catch, no reset".into());
        }
        let ready = load(send, DHCSR)?;
        running(ready)?;
        if ready & RESET_ST != 0 {
            return Err("intervening reset".into());
        }
        set_ap(send, 5, 0xe000ed0c)?;
        write(send, 13, 0x05fa0004).map_err(|_| "SYSRESETREQ uncertain, do not retry")?;
        std::thread::sleep(Duration::from_millis(60));
        let status = load(send, DHCSR)?;
        running(status)?;
        seen = status & RESET_ST != 0;
        if !seen {
            return Err("SYSRESETREQ not observed, do not retry".into());
        }
    }
    let after = watch(send)?;
    let end_cause = load(send, 0x5010e600)?;
    let exit = load(send, DHCSR)?;
    state(exit)?;
    if before != after || exit & RESET_ST != 0 || (!reset && cause != end_cause) {
        return Err("watchdog or reset changed".into());
    }
    Ok(
        json!({"part":part,"variant":variant,"ram_kib":ram,"rram_kib":rram,"cpuid":cpu,
        "watch_before":before,"watch_after":after,"cause_before":cause,"cause_after":end_cause,
        "entry":entry,"exit":exit,"running":!held,"system_reset":reset,"reset_seen":seen}),
    )
}
fn parameters(send: &mut Transfer<'_>) -> Result<(u32, u32, u32)> {
    let id = bank(send, 240).and_then(|_| read(send, 15));
    bank(send, 0)?;
    let id = id?;
    if id != 0x84770001 {
        return Err(format!("unexpected AP0 IDR {id:#010x}").into());
    }
    let csw = read(send, 3)?;
    if csw & 0xc0 != 0x40 {
        return Err(format!("AP0 unavailable, CSW {csw:#010x}").into());
    }
    let tar = read(send, 7)?;
    Ok((id, csw, tar))
}

fn ap(
    send: &mut Transfer<'_>,
    action: impl FnOnce(&mut Transfer<'_>) -> Result<Value>,
) -> Result<Value> {
    let (id, csw, tar) = parameters(send)?;
    if csw & 0x00800000 == 0 {
        return Err("secure AP0 access not enabled".into());
    }
    let word = (csw & !0x40000037) | 0x03000002;
    let configure = if word != csw {
        set_ap(send, 1, word)
    } else {
        Ok(())
    };
    let accessed = configure.is_ok();
    let result = configure.and_then(|_| action(send));
    if result.is_err() {
        let status = dp_word(send)?;
        clear_fault(send, status)?;
    }
    let t = if accessed {
        set_ap(send, 5, tar)
    } else {
        Ok(())
    };
    let c = if word != csw {
        set_ap(send, 1, csw)
    } else {
        Ok(())
    };
    if t.is_err() || c.is_err() {
        return Err(format!(
            "AP0 restoration uncertain, TAR {t:?}, CSW {c:?}, prior error {:?}",
            result.err()
        )
        .into());
    }
    let mut data = result?;
    data["ap_idr"] = json!(id);
    Ok(data)
}
pub(in crate::hardware) fn inspect_target(
    send: impl FnMut(&[u8]) -> Result<Vec<u8>>,
    reset: bool,
) -> Result<Value> {
    powered(send, super::super::session::r2_op(reset), |send| {
        ap(send, |send| observe(send, reset))
    })
}

pub(in crate::hardware) fn inspect_ap(send: impl FnMut(&[u8]) -> Result<Vec<u8>>) -> Result<Value> {
    powered(send, "r2-ap-state", |send| {
        let (id, csw, tar) = parameters(send)?;
        if read(send, 3)? != csw || read(send, 7)? != tar {
            return Err("AP changed".into());
        }
        Ok(json!({"ap_idr":id,"csw":csw,"stable":true}))
    })
}

fn powered(
    send: impl FnMut(&[u8]) -> Result<Vec<u8>>,
    operation: &str,
    action: impl FnOnce(&mut Transfer<'_>) -> Result<Value>,
) -> Result<Value> {
    connected(send, |send| {
        let (id, ctrl) = target(send, operation != "r2-system-reset")?;
        super::check(&send(&[4, 2, 150, 0, 0, 0])?, 4, 0)?;
        let result = power(send, 0x50000000).and_then(|_| action(send));
        let cleanup = if result.is_err() {
            dp_word(send).and_then(|v| clear_fault(send, v))
        } else {
            Ok(())
        };
        let system = power(send, 0x10000000);
        let debug = power(send, 0);
        if cleanup.is_err() || system.is_err() || debug.is_err() {
            return Err(format!(
                "power release uncertain {cleanup:?} {system:?} {debug:?}, prior error {:?}",
                result.err()
            )
            .into());
        }
        let final_ctrl = dp_word(send)?;
        if final_ctrl & 0xfc0000b3 != 0 {
            return Err(format!("DP exit not idle {final_ctrl:#010x}").into());
        }
        let mut data = result?;
        data["initial_ctrl"] = json!(ctrl);
        data["final_ctrl"] = json!(final_ctrl);
        data["power_released"] = json!(true);
        data["disconnected"] = json!(true);
        data["dpidr"] = json!(DPIDR);
        data["targetid"] = json!(id);
        data["operation"] = json!(operation);
        Ok(data)
    })
}

fn clear_fault(send: &mut Transfer<'_>, status: u32) -> Result<()> {
    if status & 0xb2 != 0 {
        write(send, 0, 0x1e)?;
        if dp_word(send)? & 0xb2 != 0 {
            return Err("DP fault persists".into());
        }
    }
    Ok(())
}

pub(in crate::hardware) fn release_debug(
    send: impl FnMut(&[u8]) -> Result<Vec<u8>>,
) -> Result<Value> {
    connected(send, |send| {
        let initial = dp_word(send)?;
        if initial & 0x0c000001 != 0 {
            return Err(format!("unexpected recovery CTRL/STAT {initial:#x}").into());
        }
        clear_fault(send, initial)?;
        let id = super::target_id(send)?;
        if id != 0x289 && !(id == 0x201c0289 && initial & 0x10000000 != 0) {
            return Err(format!(
                "unexpected recovery TARGETID {id:#010x}, CTRL/STAT {initial:#010x}"
            )
            .into());
        }
        let current = dp_word(send)?;
        if current & 0x5c0000b3 != initial & 0x5c000001 {
            return Err("DP changed before release".into());
        }
        match current & 0x50000000 {
            0x50000000 => {
                power(send, 0x10000000)?;
                power(send, 0)?;
            }
            0x10000000 => power(send, 0)?,
            0 => (),
            _ => return Err("unsupported power state".into()),
        }
        let final_ctrl = dp_word(send)?;
        if final_ctrl & 0xfc0000b3 != 0 {
            return Err(format!("unconfirmed release {final_ctrl:#x}").into());
        }
        Ok(
            json!({"operation":"r2-release","targetid":id,"dpidr":DPIDR,"initial_ctrl":initial,"final_ctrl":final_ctrl,"power_released":true,"disconnected":true}),
        )
    })
}

mod core;
pub(in crate::hardware) use core::session;

pub(in crate::hardware) fn reset(send: impl FnMut(&[u8]) -> Result<Vec<u8>>) -> Result<Value> {
    powered(send, "r2-reset", |bus| ap(bus, |bus| observe(bus, true)))
}
mod rram;
pub(in crate::hardware) use rram::{digest, program};
