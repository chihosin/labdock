use crate::Result;
use probe_rs::{
    MemoryInterface, MemoryMappedRegister,
    architecture::arm::{
        ap::{AddressIncrement, ApAccess, CSW, DataSize, IDR, TAR},
        armv8m::{Aircr, Demcr, Dhcsr},
        dp::{Abort, Ctrl, DPIDR as IdRegister, DpAccess, DpAddress, DpRegister, TARGETID},
    },
    probe::cmsisdap::swd_packet::SwdPacket,
};
use probe_rs_target::{ApAddress, CoreAccessOptions, CoreType, MemoryRegion};
use serde_json::{Value, json};
use std::time::{Duration, Instant};
mod memory;
use memory::{Ap0, Memory};

const DPIDR: u32 = 0x6ba02477;
const SELECT_SWD: [u8; 17] = [
    0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x9e, 0xe7, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
    0,
];

fn ids(send: &mut Transfer<'_>, count: usize) -> Result<()> {
    let mut words = [0; 8];
    let words = &mut words[..count];
    let reads = [(IdRegister::ADDRESS.into(), None); 8];
    SwdPacket(send).transfer(&reads[..count], words)?;
    if words.iter().any(|v| *v != DPIDR) {
        return Err("SWD transfer failed or unexpected DPIDR".into());
    }
    Ok(())
}

fn connected(
    mut send: impl FnMut(&[u8]) -> Result<Vec<u8>>,
    action: impl FnOnce(&mut Transfer<'_>) -> Result<Value>,
) -> Result<Value> {
    super::targets::with_target("nRF54L15", validate_target)?;
    let result = (|| {
        let mut swd = SwdPacket(&mut send);
        swd.connect()?;
        swd.clock(4_000_000)?;
        swd.configure(0, 0)?;
        swd.configure_swd()?;
        swd.sequence(&SELECT_SWD)?;
        ids(&mut send, 1)?;
        action(&mut send)
    })();
    if SwdPacket(send).disconnect().is_err() {
        return Err("SWD disconnect uncertain, reconcile before reuse".into());
    }
    result
}

pub(in crate::hardware) fn identify(send: impl FnMut(&[u8]) -> Result<Vec<u8>>) -> Result<Value> {
    connected(send, |send| {
        let until = Instant::now() + Duration::from_secs(2);
        let mut trials = Vec::new();
        for packets in [8, 1, 1, 8].into_iter().cycle().take(32) {
            let start = Instant::now();
            for _ in 0..packets {
                if Instant::now() >= until {
                    return Err("SWD observation deadline".into());
                }
                ids(send, 8 / packets)?;
            }
            let ns = start.elapsed().as_nanos();
            trials.push(json!({"packets":packets,"ns":ns}));
        }
        Ok(
            json!({"operation":"r2-swd-id","dpidr":DPIDR,"requested_hz":4000000,"reads_per_trial":8,"trials":trials,"disconnected":true}),
        )
    })
}

pub(super) type Transfer<'a> = dyn FnMut(&[u8]) -> Result<Vec<u8>> + 'a;

fn dp_word(send: &mut Transfer<'_>) -> Result<u32> {
    Ok(Memory(send)
        .read_dp_register::<Ctrl>(DpAddress::Default)?
        .into())
}
fn target_id(send: &mut Transfer<'_>) -> Result<u32> {
    Ok(Memory(send)
        .read_dp_register::<TARGETID>(DpAddress::Default)?
        .into())
}
fn target(send: &mut Transfer<'_>, operation: &str) -> Result<(u32, u32)> {
    let id = target_id(send)?;
    let ctrl = dp_word(send)?;
    if !crate::debug::arm::accepts_target(id, operation) {
        return Err(format!("unexpected TARGETID {id:#010x}, CTRL/STAT {ctrl:#010x}").into());
    }
    if ctrl & 0xfc0000b3 != 0 {
        return Err(format!("DP not idle, CTRL/STAT {ctrl:#010x}").into());
    }
    Ok((id, ctrl))
}
pub(in crate::hardware) fn observe_pins(
    send: impl FnMut(&[u8]) -> Result<Vec<u8>>,
) -> Result<Value> {
    connected(send, |send| {
        let (id, ctrl) = target(send, "r2-pins")?;
        let mut samples = [0u8; 8];
        for value in &mut samples {
            *value = SwdPacket(&mut *send).pins()?;
        }
        Ok(
            json!({"operation":"r2-pins","dpidr":DPIDR,"targetid":id,"samples":samples,"initial_ctrl":ctrl,"disconnected":true}),
        )
    })
}
fn power(send: &mut Transfer<'_>, req: u32) -> Result<()> {
    Memory(send).write_dp_register(DpAddress::Default, Ctrl(req))?;
    let until = Instant::now() + Duration::from_millis(250);
    loop {
        let status = dp_word(send)?;
        let ctrl = Ctrl(status);
        if ctrl.csyspwrupack() == Ctrl(req).csyspwrupreq()
            && ctrl.cdbgpwrupack() == Ctrl(req).cdbgpwrupreq()
            && status & 0x50000000 == req
        {
            return Ok(());
        }
        if Instant::now() >= until {
            return Err(format!("power {req:#x} unconfirmed, CTRL/STAT {status:#x}").into());
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}
fn load(send: &mut Transfer<'_>, addr: u32) -> Result<u32> {
    Memory(send)
        .read_word_32(addr.into())
        .map_err(|e| format!("read at {addr:#x}: {e}").into())
}
fn system_reset(bus: &mut Transfer<'_>) -> Result<()> {
    let mut request = Aircr::from(0);
    request.vectkey();
    request.set_sysresetreq(true);
    Memory(bus)
        .write_word_32(Aircr::ADDRESS_OFFSET, request.into())
        .map_err(|e| format!("SYSRESETREQ uncertain, do not retry: {e}").into())
}
fn validate_target(
    family: &probe_rs_target::ChipFamily,
    target: &probe_rs_target::Chip,
) -> Result<()> {
    let [core] = target.cores.as_slice() else {
        return Err("expected a single Arm core".into());
    };
    let CoreAccessOptions::Arm(access) = &core.core_access_options else {
        return Err("Arm access required".into());
    };
    if core.core_type != CoreType::Armv8m
        || !matches!(access.ap, ApAddress::V1(0))
        || access.targetsel.is_some()
        || access.jtag_tap.is_some()
        || !matches!(target.memory_map.iter().find(|r|r.contains(0)),Some(MemoryRegion::Nvm(n)) if n.range.end >= 0xf0000)
        || !matches!(target.memory_map.iter().find(|r|r.contains(0x20000000)),Some(MemoryRegion::Ram(r)) if r.range.end >= 0x20040000)
        || !target
            .flash_algorithms
            .iter()
            .filter_map(|name| family.get_algorithm(name))
            .any(|a| {
                a.flash_properties.address_range.start == 0
                    && a.flash_properties.address_range.end >= 0xf0000
            })
    {
        return Err("unapproved Arm topology or memory layout".into());
    }
    Ok(())
}
fn watch(send: &mut Transfer<'_>) -> Result<[u32; 4]> {
    Ok([
        load(send, 0x50108400)?,
        load(send, 0x5010850c)?,
        load(send, 0x50109400)?,
        load(send, 0x5010950c)?,
    ])
}
const DHCSR: u32 = Dhcsr::ADDRESS_OFFSET as u32;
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
    if reset && !crate::debug::arm::measured_r2(variant, cpu) {
        return Err("R2 revision differs, no reset".into());
    }
    let before = watch(send)?;
    let cause = load(send, 0x5010e600)?;
    let entry = load(send, DHCSR)?;
    state(entry)?;
    let mut seen = false;
    if reset {
        if before[0] != 0 || before[2] != 0 || load(send, Demcr::ADDRESS_OFFSET as u32)? & 1 != 0 {
            return Err("active watchdog or vector catch, no reset".into());
        }
        let ready = load(send, DHCSR)?;
        running(ready)?;
        if ready & RESET_ST != 0 {
            return Err("intervening reset".into());
        }
        system_reset(send)?;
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
fn parameters(send: &mut Transfer<'_>) -> Result<(u32, CSW, TAR)> {
    let mut bus = Memory(send);
    let id = u32::from(bus.read_ap_register::<_, IDR>(&Ap0)?);
    if id != 0x84770001 {
        return Err(format!("unexpected AP0 IDR {id:#010x}").into());
    }
    let csw: CSW = bus.read_ap_register(&Ap0)?;
    if !csw.DeviceEn() || csw.TrInProg() {
        return Err(format!("AP0 unavailable, CSW {:#010x}", u32::from(csw)).into());
    }
    Ok((id, csw, bus.read_ap_register(&Ap0)?))
}

fn ap(
    send: &mut Transfer<'_>,
    action: impl FnOnce(&mut Transfer<'_>) -> Result<Value>,
) -> Result<Value> {
    let (id, csw, tar) = parameters(send)?;
    if !csw.SDeviceEn() {
        return Err("secure AP0 access not enabled".into());
    }
    let mut word = csw;
    word.set_Prot((csw.Prot() & !0x40) | 3);
    word.set_AddrInc(AddressIncrement::Off);
    word.set_SIZE(DataSize::U32);
    let configure = if word != csw {
        Memory(send).set_verified(word)
    } else {
        Ok(())
    };
    let accessed = configure.is_ok();
    let result = configure.map_err(Into::into).and_then(|_| action(send));
    if result.is_err() {
        let status = dp_word(send)?;
        clear_fault(send, status)?;
    }
    let t = if accessed {
        Memory(send).set_verified(tar)
    } else {
        Ok(())
    };
    let c = if word != csw {
        Memory(send).set_verified(csw)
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
    powered(send, crate::debug::arm::r2_op(reset), |send| {
        ap(send, |send| observe(send, reset))
    })
}

pub(in crate::hardware) fn inspect_ap(send: impl FnMut(&[u8]) -> Result<Vec<u8>>) -> Result<Value> {
    powered(send, "r2-ap-state", |send| {
        let (id, csw, tar) = parameters(send)?;
        let mut bus = Memory(send);
        if bus.read_ap_register::<_, CSW>(&Ap0)? != csw
            || bus.read_ap_register::<_, TAR>(&Ap0)? != tar
        {
            return Err("AP changed".into());
        }
        Ok(json!({"ap_idr":id,"csw":u32::from(csw),"stable":true}))
    })
}

fn powered(
    send: impl FnMut(&[u8]) -> Result<Vec<u8>>,
    operation: &str,
    action: impl FnOnce(&mut Transfer<'_>) -> Result<Value>,
) -> Result<Value> {
    connected(send, |send| {
        let (id, ctrl) = target(send, operation)?;
        SwdPacket(&mut *send).configure(2, 150)?;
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
        let mut clear = Abort::default();
        clear.set_orunerrclr(true);
        clear.set_wderrclr(true);
        clear.set_stkerrclr(true);
        clear.set_stkcmpclr(true);
        Memory(send).write_dp_register(DpAddress::Default, clear)?;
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
        let id = target_id(send)?;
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

#[cfg(test)]
mod tests {
    use super::*;
    pub(in crate::hardware) fn answer(cmd: &[u8]) -> Result<Vec<u8>> {
        match cmd {
            [2, 1] => Ok(vec![2, 1]),
            [3] | [4, 0, 0, 0, 0, 0] | [0x11, 0, 9, 0x3d, 0] | [0x13, 0] => Ok(vec![cmd[0], 0]),
            [
                0x12,
                136,
                0xff,
                0xff,
                0xff,
                0xff,
                0xff,
                0xff,
                0xff,
                0x9e,
                0xe7,
                0xff,
                0xff,
                0xff,
                0xff,
                0xff,
                0xff,
                0xff,
                0,
            ] => Ok(vec![0x12, 0]),
            [5, 0, n @ (1 | 8), requests @ ..] if requests == vec![2; *n as usize] => {
                let mut response = vec![5, *n, 1];
                response.extend([0x77, 0x24, 0xa0, 0x6b].repeat(*n as usize));
                Ok(response)
            }
            _ => panic!("unexpected SWD operation {cmd:?}"),
        }
    }
    #[test]
    fn equal_work_and_release() {
        let mut calls = vec![];
        let r = identify(|cmd| {
            calls.push(cmd.to_vec());
            answer(cmd)
        })
        .unwrap();
        assert_eq!(calls.first().unwrap(), &[2, 1]);
        assert_eq!(calls.last().unwrap(), &[3]);
        assert_eq!(
            calls.iter().filter(|c| c.starts_with(&[5, 0, 1])).count(),
            129
        );
        assert_eq!(
            calls.iter().filter(|c| c.starts_with(&[5, 0, 8])).count(),
            16
        );
        assert_eq!(r["trials"].as_array().unwrap().len(), 32);
    }
    #[test]
    fn failure_at_any_boundary_never_repeats() {
        let mut normal = vec![];
        identify(|cmd| {
            normal.push(cmd.to_vec());
            answer(cmd)
        })
        .unwrap();
        for lost in 0..normal.len() {
            let mut submitted = vec![];
            let outcome = identify(|cmd| {
                submitted.push(cmd.to_vec());
                if submitted.len() == lost + 1 {
                    return Err("lost reply".into());
                }
                answer(cmd)
            });
            assert!(outcome.is_err());
            let mut expected = normal[..=lost].to_vec();
            if lost + 1 < normal.len() {
                expected.push(vec![3]);
            }
            assert_eq!(submitted, expected);
        }
    }
    #[test]
    fn no_continue_on_busy_short_or_wrong_dpidr() {
        for idx in [0, 1, 2, 3, 34, 35] {
            let mut stopped = false;
            assert!(
                identify(|cmd| {
                    if stopped {
                        assert_eq!(cmd, [3]);
                    }
                    let mut r = answer(cmd)?;
                    if cmd.starts_with(&[5, 0, 8]) {
                        if idx == 35 {
                            r.pop();
                        } else {
                            r[idx] ^= 1;
                        }
                        stopped = true;
                    }
                    Ok(r)
                })
                .is_err()
            );
            assert!(stopped);
        }
    }
    fn pin_answer(cmd: &[u8], pos: usize) -> Result<Vec<u8>> {
        match cmd {
            [5, 0, 1, 8, 0 | 2, 0, 0, 0] => Ok(vec![5, 1, 1]),
            [5, 0, 1, 6] if pos == 10 => Ok(vec![5, 1, 1, 0, 0, 0, 0]),
            [5, 0, 1, 6] => Ok(vec![5, 1, 1, 0x89, 0x02, 0, 0]),
            [0x10, 0, 128, ..] => Ok(vec![0x10, 0]),
            [0x10, ..] => Ok(vec![0x10, 128]),
            _ => answer(cmd),
        }
    }
    #[test]
    fn no_power_on_wrong_identity_or_occupied_dp() {
        for (idx, bad) in [
            (8, vec![5, 1, 1, 0, 0, 0, 0]),
            (8, vec![5, 1, 1, 0x89, 2, 0x1c, 0]),
            (8, vec![5, 1, 1, 0x89, 2, 0, 0x10]),
            (10, vec![5, 1, 1, 0, 0, 0, 0x50]),
        ] {
            let mut pos = 0;
            assert!(
                inspect_target(
                    |cmd| {
                        assert!(!cmd.starts_with(&[5, 0, 1, 4]));
                        pos += 1;
                        if pos == idx {
                            Ok(bad.clone())
                        } else {
                            pin_answer(cmd, pos)
                        }
                    },
                    true
                )
                .is_err()
            );
        }
    }

    #[test]
    fn observation_never_drives_pins_even_when_low() {
        let mut pos = 0;
        let r = observe_pins(|cmd| {
            pos += 1;
            if cmd[0] == 16 {
                assert_eq!(cmd, [16, 0, 0, 0, 0, 0, 0]);
                return Ok(vec![16, if pos % 2 == 1 { 0x81 } else { 1 }]);
            }
            pin_answer(cmd, pos)
        })
        .unwrap();
        assert_eq!(r["samples"], json!([129, 1, 129, 1, 129, 1, 129, 1]));
        assert_eq!(pos, 19);
    }
}

#[cfg(test)]
mod device_tests;
