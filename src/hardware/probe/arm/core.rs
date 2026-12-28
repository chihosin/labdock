use super::*;
use crate::debug::arm::Command;
use probe_rs::architecture::arm::armv8m::{Dcrdr, FpCompN, FpCtrl};

fn control(bits: u32) -> u32 {
    let mut control = Dhcsr::from(bits);
    control.enable_write();
    control.into()
}
const HALT: u32 = 1 << 17;
const FP_CTRL: u32 = FpCtrl::ADDRESS_OFFSET as u32;
const FP_COMP: u32 = FpCompN::ADDRESS_OFFSET as u32;
pub(super) fn store(bus: &mut Transfer<'_>, address: u32, value: u32) -> Result<()> {
    Ok(Memory(bus).write_word_32(address.into(), value)?)
}
pub(super) fn status(bus: &mut Transfer<'_>) -> Result<u32> {
    let state = load(bus, DHCSR)?;
    if state & (RESET_ST | 1 << 19) != 0 {
        return Err("core reset or locked".into());
    }
    Ok(state)
}
fn wait(bus: &mut Transfer<'_>, mask: u32, value: u32) -> Result<()> {
    let limit = Instant::now() + Duration::from_millis(500);
    loop {
        let s = status(bus)?;
        if s & mask == value {
            return Ok(());
        }
        if Instant::now() >= limit {
            return Err(format!("core state not confirmed {s:#x}").into());
        }
    }
}
pub(super) fn halt(bus: &mut Transfer<'_>) -> Result<()> {
    store(bus, DHCSR, control(3))?;
    wait(bus, HALT | 3, HALT | 3)
}
pub(super) fn resume(bus: &mut Transfer<'_>) -> Result<()> {
    let s = load(bus, DHCSR)?;
    if s & 1 != 0 {
        if s & 8 != 0 {
            if s & HALT == 0 {
                return Err("interrupt mask set while running".into());
            }
            halt(bus)?;
        }
        if s & HALT != 0 {
            store(bus, DHCSR, control(1))?;
        }
        store(bus, DHCSR, control(0))?;
    }
    wait(bus, HALT | 11, 0)
}
fn snapshot(bus: &mut Transfer<'_>, stop: u32) -> Result<Value> {
    let mut regs = [0u32; 17];
    let mut read_core = |index: u32| -> Result<u32> {
        store(bus, DHCSR + 4, index)?;
        wait(bus, HALT | 0x10001, HALT | 0x10001)?;
        load(bus, Dcrdr::ADDRESS_OFFSET as u32)
    };
    for (index, v) in regs.iter_mut().enumerate() {
        *v = read_core(index as u32)?;
    }
    let psp_s = read_core(0x1b)?;
    let psplim_s = read_core(0x1d)?;
    if regs[16] & (1 << 24) == 0 || regs[15] & 1 != 0 {
        return Err("unexpected Thumb state".into());
    }
    Ok(
        json!({"event":"stopped","core":0,"stop":stop,"pc":regs[15],"registers":regs,"psp_s":psp_s,"psplim_s":psplim_s}),
    )
}
fn memory(bus: &mut Transfer<'_>, address: u32, length: u32) -> Result<String> {
    let mut bytes = Vec::new();
    for addr in ((address & !3)..address + length).step_by(4) {
        bytes.extend(load(bus, addr)?.to_le_bytes());
    }
    let start = (address & 3) as usize;
    Ok(crate::hex(&bytes[start..start + length as usize]))
}
#[derive(Default)]
struct Breakpoints {
    slots: Vec<Option<u32>>,
    enabled: bool,
}

impl Breakpoints {
    fn inspect(&mut self, bus: &mut Transfer<'_>) -> Result<()> {
        let ctrl = FpCtrl::from(load(bus, FP_CTRL)?);
        let count = ctrl.num_code();
        if ctrl.rev() != 1 || ctrl.enable() || count == 0 {
            return Ok(());
        }
        for n in 0..count {
            if load(bus, FP_COMP + n * 4)? != 0 {
                return Ok(());
            }
        }
        self.slots = vec![None; count as usize];
        Ok(())
    }
    fn enable(&mut self, bus: &mut Transfer<'_>, enabled: bool) -> Result<()> {
        if self.enabled != enabled {
            self.enabled = true;
            let mut ctrl = FpCtrl::from(0);
            ctrl.set_key(true);
            ctrl.set_enable(enabled);
            store(bus, FP_CTRL, ctrl.into())?;
            if FpCtrl::from(load(bus, FP_CTRL)?).enable() != enabled {
                return Err("FPB state uncertain".into());
            }
            self.enabled = enabled;
        }
        Ok(())
    }
    fn clear(&mut self, bus: &mut Transfer<'_>) -> Result<()> {
        self.enable(bus, false)?;
        for (i, slot) in self.slots.iter_mut().enumerate() {
            if slot.is_some() {
                let reg = FP_COMP + 4 * i as u32;
                store(bus, reg, 0)?;
                if load(bus, reg)? != 0 {
                    return Err("FPB cleanup failed".into());
                }
                *slot = None;
            }
        }
        Ok(())
    }
    fn set(&mut self, bus: &mut Transfer<'_>, addr: u32, enable: bool) -> Result<bool> {
        let existing = self.slots.iter().position(|v| *v == Some(addr));
        let i = match (existing, enable) {
            (Some(_), true) => return Ok(true),
            (None, false) => return Ok(false),
            (Some(i), false) => i,
            (None, true) => match self.slots.iter().position(Option::is_none) {
                Some(i) => i,
                None => return Ok(false),
            },
        };
        let reg = FP_COMP + 4 * i as u32;
        let mut comparator = FpCompN::from(0);
        if enable {
            comparator.set_bp_addr(addr >> 1);
            comparator.set_enable(true);
        }
        let value = comparator.into();
        self.slots[i] = Some(addr);
        store(bus, reg, value)?;
        if load(bus, reg)? != value {
            return Err("FPB comparator mismatch".into());
        }
        self.slots[i] = enable.then_some(addr);
        self.enable(bus, self.slots.iter().any(Option::is_some))?;
        Ok(true)
    }
    fn advance(&mut self, bus: &mut Transfer<'_>) -> Result<()> {
        let enabled = self.enabled;
        self.enable(bus, false)?;
        store(bus, DHCSR, control(11))?;
        wait(bus, HALT | 11, HALT | 11)?;
        store(bus, DHCSR, control(13))?;
        wait(bus, HALT | 1, HALT | 1)?;
        halt(bus)?;
        self.enable(bus, enabled)
    }
}

fn interact(
    bus: &mut Transfer<'_>,
    bp: &mut Breakpoints,
    edits: crate::debug::arm::Edits,
    mut ask: impl FnMut(&Value) -> Command,
) -> Result<Value> {
    bp.inspect(bus)?;
    let mut stop = 1;
    let mut frame = snapshot(bus, stop)?;
    frame["reason"] = json!("attach");
    let mut active = false;
    let mut last_request = 0;
    let mut writes = 0u64;
    let mut started = Instant::now();
    let deadline = Instant::now() + Duration::from_secs(300);
    while Instant::now() < deadline {
        frame["breakpoint_capacity"] = json!(bp.slots.len());
        frame["breakpoints"] = json!(bp.slots.iter().flatten().collect::<Vec<_>>());
        frame["driver_us"] = json!(started.elapsed().as_micros() as u64);
        let cmd = ask(&frame);
        started = Instant::now();
        if started >= deadline {
            break;
        }
        if let Some(id) = cmd.request() {
            if id <= last_request {
                return Err("stale request".into());
            }
            last_request = id;
        }
        if !cmd.allowed(active) || !edits.permits(&cmd) {
            return Err("invalid command".into());
        }
        if cmd == Command::Detach {
            return Ok(json!({"stops":stop,"writes":writes}));
        }
        if !active {
            wait(bus, HALT | 1, HALT | 1)?
        }
        frame.as_object_mut().unwrap().remove("data");
        frame.as_object_mut().unwrap().remove("chunks");
        match cmd {
            Command::Register { index, value } => {
                store(bus, Dcrdr::ADDRESS_OFFSET as u32, value)?;
                store(bus, DHCSR + 4, 0x10000 | u32::from(index))?;
                wait(bus, HALT | 0x10001, HALT | 0x10001)?;
                frame = snapshot(bus, stop)?;
                if frame["registers"][index as usize] != value {
                    return Err("unconfirmed register write".into());
                }
                frame["reason"] = json!("register");
                frame["data"] = json!({"index":index,"value":value});
                writes += 1;
            }
            Command::Write { address, bytes } => {
                let end = address + bytes.len() as u32;
                for at in (address & !3..end).step_by(4) {
                    let first = at.max(address);
                    let last = (at + 4).min(end);
                    let mut word = load(bus, at)?.to_le_bytes();
                    word[(first - at) as usize..(last - at) as usize].copy_from_slice(
                        &bytes[(first - address) as usize..(last - address) as usize],
                    );
                    let value = u32::from_le_bytes(word);
                    store(bus, at, value)?;
                    if load(bus, at)? != value {
                        return Err("unconfirmed RAM write".into());
                    }
                }
                wait(bus, HALT | 1, HALT | 1)?;
                frame["data"] = json!({"address":address,"length":bytes.len()});
                writes += 1;
            }
            Command::Read { address, length } => {
                frame["data"] = json!(memory(bus, address, length)?)
            }
            Command::Batch { reads } => {
                let values = reads
                    .iter()
                    .map(|r| memory(bus, r.address, r.length))
                    .collect::<Result<Vec<_>>>()?;
                frame["data"] = json!(values);
            }
            Command::Breakpoint { address, enabled } => {
                frame["data"] = json!(bp.set(bus, address, enabled)?)
            }
            Command::Ram {
                request,
                address,
                length,
            } => {
                use base64::{Engine, engine::general_purpose::STANDARD};
                use sha2::{Digest, Sha256};
                let mut bytes = Vec::with_capacity(length as usize);
                let end = address + length;
                for at in (address & !15..end).step_by(16) {
                    if Instant::now() >= deadline {
                        return Err("RAM read expired".into());
                    }
                    let block = memory::line(bus, at)?;
                    let first = address.saturating_sub(at) as usize;
                    let last = (end - at).min(16) as usize;
                    bytes.extend_from_slice(&block[first..last]);
                }
                wait(bus, HALT | 1, HALT | 1)?;
                frame["chunks"] = json!(
                    bytes
                        .chunks(4096)
                        .map(|part| STANDARD.encode(part))
                        .collect::<Vec<_>>()
                );
                frame["data"] = json!({"request":request,"address":address,"size":length,"sha256":crate::hex(&Sha256::digest(bytes))});
            }
            Command::Step | Command::StepSnapshot { .. } => {
                bp.advance(bus)?;
                stop += 1;
                frame = snapshot(bus, stop)?;
                frame["reason"] = json!("step");
                if let Command::StepSnapshot {
                    request,
                    registers,
                    reads,
                } = cmd
                {
                    let selected: Vec<_> = registers
                        .iter()
                        .map(|&i| frame["registers"][i as usize].clone())
                        .collect();
                    let values = reads
                        .iter()
                        .map(|r| memory(bus, r.address, r.length))
                        .collect::<Result<Vec<_>>>()?;
                    wait(bus, HALT | 1, HALT | 1)?;
                    frame["data"] = json!({"request":request,"registers":selected,"reads":values});
                }
            }
            Command::Continue | Command::Poll | Command::Interrupt => {
                if cmd == Command::Continue {
                    if bp.slots.iter().flatten().any(|&a| frame["pc"] == a) {
                        bp.advance(bus)?;
                    }
                    store(bus, DHCSR, control(1))?;
                }
                if cmd == Command::Interrupt {
                    halt(bus)?
                }
                let end = Instant::now() + Duration::from_millis(100);
                loop {
                    if status(bus)? & HALT != 0 {
                        active = false;
                        stop += 1;
                        frame = snapshot(bus, stop)?;
                        frame["reason"] = json!(if cmd == Command::Interrupt {
                            "interrupt"
                        } else if bp.slots.iter().flatten().any(|&a| frame["pc"] == a) {
                            "breakpoint"
                        } else {
                            "halt"
                        });
                        break;
                    }
                    if Instant::now() >= end {
                        active = true;
                        frame = json!({"event":"running","core":0,"stop":stop});
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
            }
            Command::Detach => unreachable!(),
        }
    }
    Err("session expired".into())
}

pub(super) fn entry(bus: &mut Transfer<'_>) -> Result<Value> {
    approved(bus, false)
}
fn approved(bus: &mut Transfer<'_>, held: bool) -> Result<Value> {
    let state = observe_state(bus, false, held)?;
    if !crate::debug::arm::measured_r2(
        state["variant"].as_u64().unwrap() as u32,
        state["cpuid"].as_u64().unwrap() as u32,
    ) || state["watch_after"][0] != 0
        || state["watch_after"][2] != 0
        || load(bus, Demcr::ADDRESS_OFFSET as u32)? & 0x7f1 != 0
        || status(bus)? & 11 != if held { 3 } else { 0 }
    {
        return Err("unapproved debug entry".into());
    }
    Ok(state)
}
pub(in crate::hardware) fn session(
    mut send: impl FnMut(&[u8]) -> Result<Vec<u8>>,
    policy: crate::debug::arm::Policy,
    mut ask: impl FnMut(&Value) -> Option<Command>,
) -> Result<Value> {
    let mut report = powered(&mut send, "r2-session", |bus| {
        ap(bus, |bus| {
            let initial = approved(bus, policy.from_halt)?;
            let mut bp = Breakpoints::default();
            let mut abandoned = false;
            let result = (if policy.from_halt { Ok(()) } else { halt(bus) }).and_then(|_| {
                interact(bus, &mut bp, policy.edits, |state| {
                    ask(state).unwrap_or_else(|| {
                        abandoned = true;
                        Command::Detach
                    })
                })
            });
            if result.is_err() {
                let word = dp_word(bus)?;
                clear_fault(bus, word)?;
            }
            let clean = bp.clear(bus);
            let state = load(bus, DHCSR)?;
            let lost = abandoned || result.is_err() || clean.is_err();
            let hold = if lost {
                state & HALT != 0
            } else {
                policy.hold_on_detach
            };
            let restore = if hold {
                if state & HALT == 0 || state & 12 != 0 {
                    halt(bus)
                } else {
                    Ok(())
                }
            } else {
                resume(bus)
            };
            if clean.is_err() || restore.is_err() {
                return Err(format!(
                    "R2 restoration uncertain {clean:?} {restore:?}, prior {:?}",
                    result.err()
                )
                .into());
            }
            let mut info = result?;
            info["abandoned"] = json!(abandoned);
            info["entry_halted"] = json!(policy.from_halt);
            let reset = policy.reset_on_detach && !abandoned;
            let exit = observe_state(bus, reset, hold)?;
            if initial["watch_after"] != exit["watch_after"]
                || (!reset && initial["cause_after"] != exit["cause_after"])
            {
                return Err("unexpected target change".into());
            }
            info["exit"] = exit;
            Ok(info)
        })
    })?;
    if report["exit"]["running"] == false {
        let observer = powered(send, "r2-held-check", |bus| {
            ap(bus, |bus| approved(bus, true))
        })?;
        report["held_verified"] =
            json!(observer["running"] == false && observer["power_released"] == true);
    }
    Ok(report)
}
