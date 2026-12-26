#[path = "interactive.rs"]
mod interactive;
use crate::Result;
pub use interactive::interactive;
use std::time::{Duration, Instant};
const TSELECT: u32 = 0x7a0;
const TDATA1: u32 = 0x7a1;
const TDATA2: u32 = 0x7a2;
const DCSR: u32 = 0x7b0;
const PC: u32 = 0x7b1;
const A0: u32 = 0x100a;
const RA: u32 = 0x1001;
const SP: u32 = 0x1002;
const MARKER: u32 = 0x42002d48;

#[derive(Clone, Copy, PartialEq, Default)]
pub enum Fixture {
    C3,
    #[default]
    C6,
}
pub trait Hart {
    fn words(&mut self, start: u32, count: u32) -> Result<Vec<u8>> {
        let mut bytes = Vec::with_capacity(count as usize * 4);
        for i in 0..count {
            bytes.extend(self.word(start + 4 * i)?.to_le_bytes());
        }
        Ok(bytes)
    }
    fn store(&mut self, address: u32, value: u32) -> Result<()>;
    fn word(&mut self, address: u32) -> Result<u32>;
    fn ram(&mut self) -> Result<Vec<u32>>;
    fn halt(&mut self) -> Result<()>;
    fn watchdogs(&mut self) -> Result<[u32; 4]>;
    fn stopped(&mut self) -> Result<bool>;
    fn resume(&mut self) -> Result<()>;
    fn read_reg(&mut self, r: u32) -> Result<u32>;
    fn put(&mut self, r: u32, v: u32) -> Result<()>;
}

fn wait(h: &mut impl Hart) -> Result<()> {
    let until = Instant::now() + Duration::from_millis(200);
    while !h.stopped()? {
        if Instant::now() > until {
            return Err("halt timeout".into());
        }
    }
    Ok(())
}

fn restore_trigger(h: &mut impl Hart, ctrl: u32, addr: u32) -> Result<()> {
    if h.read_reg(TDATA1)? != ctrl {
        h.put(TDATA1, ctrl)?;
    }
    if h.read_reg(TDATA2)? != addr {
        h.put(TDATA2, addr)?;
    }
    if h.read_reg(TDATA1)? != ctrl || h.read_reg(TDATA2)? != addr {
        return Err("trigger cleanup unconfirmed".into());
    }
    Ok(())
}

fn restore_step(h: &mut impl Hart, original: u32) -> Result<()> {
    h.put(DCSR, original)?;
    if (h.read_reg(DCSR)? ^ original) & 0x804 != 0 {
        return Err("step cleanup unconfirmed".into());
    }
    Ok(())
}

pub fn step(h: &mut impl Hart) -> Result<serde_json::Value> {
    controlled(h, None)
}

pub type Control<'a> = dyn FnMut(&serde_json::Value) -> Result<bool> + 'a;

fn snapshot(h: &mut impl Hart, pc: u32, a0: u32, ram: &[u32]) -> Result<serde_json::Value> {
    let mut registers = [0u32; 33];
    for (index, reg) in registers.iter_mut().enumerate().take(32).skip(1) {
        *reg = h.read_reg(0x1000 + index as u32)?;
    }
    registers[32] = h.read_reg(PC)?;
    if registers[32] != pc || registers[10] != a0 || !h.stopped()? {
        return Err("stale registers".into());
    }
    Ok(serde_json::json!({"registers":registers.as_slice(),"ram":ram,"pc":pc,"core":0}))
}

pub fn controlled(
    h: &mut impl Hart,
    control: Option<&mut Control<'_>>,
) -> Result<serde_json::Value> {
    run(h, control, Fixture::C6)
}
pub fn run(
    h: &mut impl Hart,
    mut control: Option<&mut Control<'_>>,
    fixture: Fixture,
) -> Result<serde_json::Value> {
    let (marker, link, stack) = match fixture {
        Fixture::C3 => (0x420031dc, 0x420008be, 0x3fc89720..0x3fc8a720),
        Fixture::C6 => (MARKER, 0x42000018, 0x4080ad60..0x4080bd60),
    };
    at_breakpoint(h, marker, |h, held, saved| {
        let pc = h.read_reg(PC)?;
        let before = h.read_reg(A0)?;
        let ra = h.read_reg(RA)?;
        let sp = h.read_reg(SP)?;
        let dcsr_at_break = h.read_reg(DCSR)?;
        if pc != marker || ra != link || !stack.contains(&sp) || dcsr_at_break >> 6 & 7 != 2 {
            return Err("unexpected breakpoint context".into());
        }
        if let Some(exchange) = control.as_mut() {
            if !exchange(&snapshot(h, pc, before, &[])?)? {
                return Ok(
                    serde_json::json!({"held":held,"detached":true,"stepped":h.watchdogs()?}),
                );
            }
            if !h.stopped()?
                || h.read_reg(PC)? != pc
                || h.read_reg(DCSR)? != dcsr_at_break
                || h.watchdogs()? != held
            {
                return Err("stop changed before step".into());
            }
        }
        *saved = Some(dcsr_at_break);
        let start = Instant::now();
        h.put(DCSR, (dcsr_at_break | 4) & !(1 << 11))?;
        if h.read_reg(DCSR)? & 4 == 0 {
            return Err("step not armed".into());
        }
        h.resume()?;
        wait(h)?;
        let next = h.read_reg(PC)?;
        let after = h.read_reg(A0)?;
        let cause = h.read_reg(DCSR)? >> 6 & 7;
        let elapsed = start.elapsed().as_nanos();
        let stepped = h.watchdogs()?;
        let ram = h.ram()?;
        let valid_ram = match fixture {
            Fixture::C3 => ram == [before],
            Fixture::C6 => {
                ram.len() == 64
                    && ram
                        .iter()
                        .enumerate()
                        .all(|(i, &word)| word == 0xc6000000 ^ (i as u32).wrapping_mul(0x9e3779b9))
            }
        };
        if !valid_ram || h.read_reg(RA)? != ra || h.read_reg(SP)? != sp {
            return Err("post-step memory or register mismatch".into());
        }
        if next != pc + 4 || after != before.wrapping_add(1) || cause != 4 {
            return Err("step mismatch".into());
        }
        if let Some(exchange) = control
            && exchange(&snapshot(h, next, after, &ram)?)?
        {
            return Err("step budget exhausted".into());
        }
        Ok(
            serde_json::json!({"ram":ram.as_slice(),"held":held,"stepped":stepped,"pc":[pc,next],"a0":[before,after],"ra":ra,"sp":sp,"step_ns":elapsed,"cause":cause}),
        )
    })
}

pub fn application(
    h: &mut impl Hart,
    policy: crate::riscv::Policy,
    control: &mut Control<'_>,
) -> Result<serde_json::Value> {
    use serde_json::json;
    if !policy.valid() {
        return Err("invalid RISC-V grant".into());
    }
    at_breakpoint(h, policy.breakpoint, |h, held, saved| {
        let mut steps = 0;
        loop {
            let pc = h.read_reg(PC)?;
            let status = h.read_reg(DCSR)?;
            let cause = (status >> 6) & 7;
            if !pc.is_multiple_of(2)
                || (steps == 0 && pc != policy.breakpoint)
                || cause != if steps == 0 { 2 } else { 4 }
                || h.watchdogs()? != held
            {
                return Err("unexpected application stop".into());
            }
            let ram = (0..u32::from(policy.words))
                .map(|i| h.word(policy.address + 4 * i))
                .collect::<Result<Vec<_>>>()?;
            let a0 = h.read_reg(A0)?;
            let mut frame = snapshot(h, pc, a0, &ram)?;
            frame["target"] = json!(policy.name());
            frame["riscv"] = json!(policy);
            frame["cause"] = json!(cause);
            if !control(&frame)? {
                return Ok(json!({"core":0,"pc":pc,"steps":steps,"watch":held,"riscv":policy}));
            }
            if steps >= policy.steps
                || !h.stopped()?
                || h.read_reg(PC)? != pc
                || h.read_reg(DCSR)? != status
                || h.watchdogs()? != held
            {
                return Err("invalid step or stale stop".into());
            }
            if saved.is_none() {
                *saved = Some(status);
                h.put(DCSR, (status | 4) & !(1 << 11))?;
            }
            if h.read_reg(DCSR)? & 0x804 != 4 {
                return Err("step not armed".into());
            }
            h.resume()?;
            wait(h)?;
            steps += 1;
        }
    })
}

fn at_breakpoint<H: Hart>(
    h: &mut H,
    marker: u32,
    stopped: impl FnOnce(&mut H, [u32; 4], &mut Option<u32>) -> Result<serde_json::Value>,
) -> Result<serde_json::Value> {
    h.halt()?;
    let mut trigger = None;
    let mut restoring = false;
    let mut saved = None;
    let result = (|| {
        let held = h.watchdogs()?;
        let dcsr = h.read_reg(DCSR)?;
        let original = h.read_reg(TDATA1)?;
        let target = h.read_reg(TDATA2)?;

        if !matches!(original >> 28, 2 | 6) || original & 7 != 0 || dcsr & 4 != 0 {
            return Err("occupied trigger or pending step".into());
        }
        trigger = Some((original, target));
        h.put(TDATA2, marker)?;
        h.put(TDATA1, (original & 0xf0000000) | 0x0800104c)?;
        if h.read_reg(TDATA1)? & 0x0800f047 != 0x08001044 || h.read_reg(TDATA2)? != marker {
            return Err("trigger not armed".into());
        }
        h.resume()?;
        wait(h)?;
        restoring = true;
        restore_trigger(h, original, target)?;
        restoring = false;
        trigger = None;
        stopped(h, held, &mut saved)
    })();
    if restoring {
        return Err("trigger restoration uncertain, inspect halted target".into());
    }
    if !h.stopped()? {
        if trigger.is_none() && saved.is_none() {
            return Err("unexpected run state".into());
        }
        h.halt()?;
    }
    if let Some((ctrl, addr)) = trigger {
        restore_trigger(h, ctrl, addr)?;
    }
    if let Some(v) = saved {
        restore_step(h, v)?;
    }
    if h.read_reg(DCSR)? & 4 != 0 {
        return Err("pending step, inspect halted target".into());
    }
    h.resume()?;
    if h.stopped()? {
        return Err("exit still halted".into());
    }

    result
}

impl Hart for super::tap::Link {
    fn words(&mut self, start: u32, count: u32) -> Result<Vec<u8>> {
        self.application_words(start, count)
    }
    fn store(&mut self, address: u32, value: u32) -> Result<()> {
        self.store_word(address, value)
    }
    fn word(&mut self, address: u32) -> Result<u32> {
        self.application_word(address)
    }
    fn ram(&mut self) -> Result<Vec<u32>> {
        if self.c3 {
            return Ok(vec![self.c3_heart()?]);
        }
        let mut block = vec![0; 64];
        self.transfer_ram(true, 64, |i, v| {
            block[i] = v;
            Ok(())
        })?;
        Ok(block)
    }
    fn watchdogs(&mut self) -> Result<[u32; 4]> {
        self.watch()
    }
    fn stopped(&mut self) -> Result<bool> {
        match self.read(0x11)? & 0xff80 {
            0x380 => Ok(true),
            0xc80 => Ok(false),
            _ => Err("unknown hart state".into()),
        }
    }
    fn halt(&mut self) -> Result<()> {
        self.write(0x10, 0x80000001)?;
        let result = wait(self);
        self.write(0x10, 1)?;
        result
    }
    fn resume(&mut self) -> Result<()> {
        self.write(0x10, 0x40000001)?;
        let until = Instant::now() + Duration::from_millis(100);
        let result = loop {
            match self.read(0x11) {
                Ok(status) if status & (1 << 17) != 0 => break Ok(()),
                Ok(_) => (),
                Err(e) => break Err(e),
            }
            if Instant::now() > until {
                break Err("resume not acknowledged".into());
            }
        };
        self.write(0x10, 1)?;
        result
    }
    fn read_reg(&mut self, r: u32) -> Result<u32> {
        self.command(0x220000 | r)?;
        self.read(4)
    }
    fn put(&mut self, r: u32, v: u32) -> Result<()> {
        self.write(4, v)?;
        self.command(0x230000 | r)
    }
}
impl super::tap::Link {
    fn command(&mut self, cmd: u32) -> Result<()> {
        self.write(0x17, cmd)?;
        for _ in 0..12 {
            let status = self.read(0x16)?;
            if status & 0x1000 != 0 {
                continue;
            }
            if status & 0x700 == 0 {
                return Ok(());
            }
            self.write(0x16, 0x700)?;
            return Err(format!("register command {cmd:x} error {}", (status >> 8) & 7).into());
        }
        Err("abstract timeout".into())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    #[derive(Default)]
    struct Fake {
        fixture: Fixture,
        reg: BTreeMap<u32, u32>,
        halted: bool,
        second: BTreeMap<u32, u32>,
        lost: bool,
        restore_lost: bool,
        lost_write: Option<(u32, u32)>,
        lost_continue: bool,
        restores: usize,
        steps: usize,
        corrupt: bool,
    }
    impl Hart for Fake {
        fn store(&mut self, address: u32, value: u32) -> Result<()> {
            self.put(address, value)
        }
        fn word(&mut self, address: u32) -> Result<u32> {
            assert!(self.halted);
            Ok(*self.reg.get(&address).unwrap_or(&address))
        }
        fn ram(&mut self) -> Result<Vec<u32>> {
            assert!(self.halted);
            assert_eq!(self.steps, 1);
            if self.fixture == Fixture::C3 {
                return Ok(vec![0]);
            }
            let mut block: [u32; 64] =
                std::array::from_fn(|i| 0xc6000000 ^ (i as u32).wrapping_mul(0x9e3779b9));
            if self.corrupt {
                block[63] ^= 1;
            }
            Ok(block.to_vec())
        }
        fn watchdogs(&mut self) -> Result<[u32; 4]> {
            Ok([0; 4])
        }
        fn halt(&mut self) -> Result<()> {
            self.halted = true;
            Ok(())
        }
        fn stopped(&mut self) -> Result<bool> {
            Ok(self.halted)
        }
        fn read_reg(&mut self, r: u32) -> Result<u32> {
            if matches!(r, TDATA1 | TDATA2) && self.reg.get(&TSELECT) == Some(&1) {
                return Ok(self.second.get(&r).copied().unwrap_or(if r == TDATA1 {
                    0x20000000
                } else {
                    91
                }));
            }
            Ok(*self.reg.get(&r).unwrap_or(&0))
        }
        fn put(&mut self, r: u32, v: u32) -> Result<()> {
            if r == TSELECT && v > 1 {
                return Ok(());
            }
            if matches!(r, TDATA1 | TDATA2) && self.reg.get(&TSELECT) == Some(&1) {
                self.second.insert(r, v);
            } else {
                self.reg.insert(r, v);
            }
            if self.lost_write == Some((r, v)) {
                return Err("lost write acknowledgement".into());
            }
            if r == TDATA1 && v == 0x20000000 && self.restore_lost {
                self.restores += 1;
                return Err("lost restoration acknowledgement".into());
            }
            Ok(())
        }
        fn resume(&mut self) -> Result<()> {
            self.halted = false;
            if self.read_reg(TDATA1)? & 4 != 0 && self.read_reg(TDATA2)? != 0 {
                let marker = if self.second.get(&TDATA1).is_some_and(|v| v & 4 != 0)
                    && self.second.get(&TDATA2) == self.reg.get(&PC)
                {
                    self.second[&TDATA2]
                } else {
                    self.read_reg(TDATA2)?
                };
                self.halted = true;
                self.put(PC, marker)?;
                self.put(DCSR, 2 << 6)?;
                if self.lost_continue {
                    return Err("lost continue acknowledgement".into());
                }
            } else if self.read_reg(DCSR)? & 4 != 0 {
                self.steps += 1;
                self.halted = true;
                let next = self.read_reg(PC)? + 4;
                self.put(PC, next)?;
                self.put(A0, 1)?;
                self.put(DCSR, (4 << 6) | 4)?;
                if self.lost {
                    return Err("lost step reply".into());
                }
            }
            Ok(())
        }
    }
    fn interactive_access() -> crate::riscv::Access {
        crate::riscv::Access {
            halt_only: false,
            target: crate::riscv::Target::Esp32c6,
            registers: false,
            write: None,
        }
    }
    #[test]
    fn running_loss_disarms_breakpoint_and_lost_step_is_never_repeated() {
        use crate::riscv::Op;
        let access = interactive_access();
        for lost in [false, true] {
            let mut h = Fake {
                lost,
                ..Default::default()
            };
            h.put(TDATA1, 0x20000000).unwrap();
            h.put(TDATA2, 42).unwrap();
            let mut ops = if lost {
                vec![Op::Step, Op::Step]
            } else {
                vec![
                    Op::Breakpoint {
                        address: 0x42000200,
                        enabled: true,
                    },
                    Op::Continue,
                ]
            }
            .into_iter();
            let r = interactive(&mut h, access, &mut |_| ops.next());
            if lost {
                assert!(r.is_err());
                assert_eq!(h.steps, 1);
            } else {
                assert_eq!(r.unwrap()["abandoned"], true);
                assert!(!h.halted);
            }
            assert_eq!(h.reg[&TDATA1], 0x20000000);
            assert_eq!(h.reg[&TDATA2], 42);
        }
    }
    #[test]
    fn lost_step_setup_never_runs_and_restores_dcsr() {
        use crate::riscv::Op;
        let mut h = Fake {
            lost_write: Some((DCSR, 4)),
            ..Default::default()
        };
        h.put(DCSR, 0x800).unwrap();
        h.put(TDATA1, 0x20000000).unwrap();
        let access = interactive_access();
        let mut commands = [Op::Step].into_iter();
        assert!(interactive(&mut h, access, &mut |_| commands.next()).is_err());
        assert!(h.halted);
        assert_eq!(h.steps, 0);
        assert_eq!(h.reg[&DCSR], 0x800);
    }

    #[test]
    fn lost_trigger_selection_restores_tselect() {
        let mut h = Fake {
            lost_write: Some((TSELECT, 1)),
            ..Default::default()
        };
        h.put(TDATA1, 0x20000000).unwrap();
        let access = interactive_access();
        assert!(interactive(&mut h, access, &mut |_| None).is_err());
        assert!(h.halted);
        assert_eq!(h.reg[&TSELECT], 0);
    }

    #[test]
    fn lost_arm_or_continue_restores_touched_slots_without_resuming() {
        use crate::riscv::Op;
        for lost_continue in [true, false] {
            let mut h = Fake {
                lost_write: (!lost_continue).then_some((TDATA2, 0x42000004)),
                lost_continue,
                ..Default::default()
            };
            h.put(TDATA1, 0x20000000).unwrap();
            let mut commands = [
                Op::Breakpoint {
                    address: 0x42000000,
                    enabled: true,
                },
                Op::Breakpoint {
                    address: 0x42000004,
                    enabled: true,
                },
                Op::Continue,
            ]
            .into_iter();
            let access = interactive_access();
            assert!(interactive(&mut h, access, &mut |_| commands.next()).is_err());
            assert!(h.halted);
            assert_eq!(h.reg[&TSELECT], 0);
            assert_eq!(h.reg[&TDATA1], 0x20000000);
            assert_eq!(h.reg[&TDATA2], 0);
            h.put(TSELECT, 1).unwrap();
            assert_eq!(h.read_reg(TDATA1).unwrap(), 0x20000000);
            assert_eq!(h.second[&TDATA2], 91);
        }
    }
    #[test]
    fn interactive_multiple_triggers_and_capacity() {
        use crate::riscv::{Access, Op, Target};
        let mut h = Fake::default();
        h.put(TDATA1, 0x20000000).unwrap();
        let a = 0x42000000;
        let b = a + 4;
        let bp = |address, enabled| Op::Breakpoint { address, enabled };
        let mut ops = [
            bp(a, true),
            bp(b, true),
            bp(a, true),
            bp(b + 4, true),
            Op::Continue,
            Op::Poll,
            Op::Continue,
            Op::Poll,
            bp(a, false),
            bp(b + 4, true),
            Op::Continue,
        ]
        .into_iter();
        let mut frames = vec![];
        let report = interactive(
            &mut h,
            Access {
                halt_only: false,
                target: Target::Esp32c3,
                registers: false,
                write: None,
            },
            &mut |f| {
                frames.push(f.clone());
                ops.next()
            },
        )
        .unwrap();
        assert_eq!(h.reg[&TSELECT], 0);
        assert_eq!(h.second[&TDATA1], 0x20000000);
        assert_eq!(h.second[&TDATA2], 91);
        assert_eq!(frames[0]["breakpoint_capacity"], 2);
        assert_eq!(frames[3]["breakpoints"], serde_json::json!([a, b]));
        assert_eq!(frames[4]["event"], "rejected");
        assert_eq!(frames[6]["pc"], a);
        assert_eq!(frames[8]["pc"], b);
        assert_eq!(frames[9]["breakpoints"], serde_json::json!([b]));
        assert_eq!(frames[10]["breakpoints"], serde_json::json!([b, b + 4]));
        assert_eq!(report["abandoned"], true);
        assert!(!h.halted);
    }
    #[test]
    fn interactive_break_continue_write_and_release() {
        use crate::riscv::{Access, Op, Region, Target};
        let mut h = Fake::default();
        h.put(TDATA1, 0x20000000).unwrap();
        let address = 0x3fc81000;
        let access = Access {
            halt_only: false,
            target: Target::Esp32c3,
            registers: true,
            write: Some(Region { address, length: 4 }),
        };
        let bp = 0x42000202;
        let mut ops = vec![
            Op::Breakpoint {
                address: bp,
                enabled: true,
            },
            Op::Continue,
            Op::Poll,
            Op::Breakpoint {
                address: bp,
                enabled: false,
            },
            Op::Register {
                index: 10,
                value: 123,
            },
            Op::Write {
                address: address + 1,
                bytes: vec![9, 8],
            },
            Op::Read {
                address,
                length: 1024,
            },
        ];
        ops.extend(std::iter::repeat_n(Op::Step, 20));
        ops.extend([Op::Continue, Op::Interrupt, Op::Detach]);
        let mut events = Vec::new();
        let mut iter = ops.into_iter();
        let report = interactive(&mut h, access, &mut |v| {
            events.push(v.clone());
            iter.next()
        })
        .unwrap();
        assert_eq!(events[3]["pc"], bp);
        assert_eq!(events[5]["registers"][10], 123);
        assert_eq!(events[7]["bytes"].as_array().unwrap().len(), 1024);
        assert_eq!(
            &events[7]["bytes"].as_array().unwrap()[..4],
            &[0, 9, 8, 0x3f]
        );
        assert_eq!(report["steps"], 20);
        assert_eq!(h.steps, 20);
        assert!(!h.halted);
        assert_eq!(h.reg[&TDATA1], 0x20000000);
        assert_eq!(h.reg[&DCSR] & 4, 0);
    }

    #[test]
    fn application_steps_restore_the_original_context_even_after_lost_ack() {
        for lost in [false, true] {
            let mut h = Fake {
                lost,
                ..Default::default()
            };
            h.put(TDATA1, 0x20000000).unwrap();
            h.put(TDATA2, 42).unwrap();
            let p = crate::riscv::Policy {
                target: crate::riscv::Target::Esp32c3,
                breakpoint: 0x42002002,
                steps: 3,
                address: 0x3fc80800,
                words: 2,
            };
            let mut pcs = vec![];
            let res = application(&mut h, p, &mut |v| {
                pcs.push(v["pc"].as_u64().unwrap());
                assert_eq!(v["ram"], serde_json::json!([0x3fc80800, 0x3fc80804]));
                Ok(pcs.len() < 4)
            });
            assert_eq!(res.is_err(), lost);
            if !lost {
                assert_eq!(pcs, [0x42002002, 0x42002006, 0x4200200a, 0x4200200e]);
            }
            assert_eq!(h.steps, if lost { 1 } else { 3 });
            assert!(!h.halted);
            assert_eq!(h.reg[&TDATA1], 0x20000000);
            assert_eq!(h.reg[&TDATA2], 42);
            assert_eq!(h.reg[&DCSR] & 4, 0);
        }
    }

    #[test]
    fn c3_checks_its_own_stack_link_register_and_heartbeat() {
        for bad in [false, true] {
            let mut h = Fake {
                fixture: Fixture::C3,
                ..Default::default()
            };
            h.put(TDATA1, 0x20000000).unwrap();
            h.put(RA, if bad { 0x42000018 } else { 0x420008be })
                .unwrap();
            h.put(SP, 0x3fc8a6e0).unwrap();
            let result = run(&mut h, None, Fixture::C3);
            if bad {
                assert!(result.is_err());
                assert_eq!(h.steps, 0);
            } else {
                assert_eq!(
                    result.unwrap()["pc"],
                    serde_json::json!([0x420031dc, 0x420031e0])
                );
                assert_eq!(h.steps, 1);
            }
            assert!(!h.halted);
        }
    }
    #[test]
    fn cleanup_after_step_or_lost_reply() {
        for (lost, corrupt) in [(false, false), (true, false), (false, true)] {
            let mut f = Fake {
                lost,
                corrupt,
                ..Default::default()
            };
            f.put(TDATA1, 0x20000000).unwrap();
            f.put(TDATA2, 27).unwrap();
            f.put(RA, 0x42000018).unwrap();
            f.put(SP, 0x4080bce0).unwrap();
            let outcome = step(&mut f);
            assert_eq!(outcome.is_err(), lost || corrupt);
            if let Ok(record) = outcome {
                let words = record["ram"].as_array().unwrap();
                assert_eq!(words.len(), 64);
                assert_eq!(words[0], 0xc6000000u32);
                assert_eq!(words[63], 0xc6000000u32 ^ 63u32.wrapping_mul(0x9e3779b9));
            }
            assert!(!f.halted);
            assert_eq!(f.steps, 1);
            assert_eq!(f.reg[&TDATA1], 0x20000000);
            assert_eq!(f.reg[&TDATA2], 27);
            assert_eq!(f.reg[&DCSR] & 4, 0);
        }
    }

    #[test]
    fn halt_only_cannot_step_and_resumes_on_loss() {
        use crate::riscv::{Access, Op};
        let access: Access =
            serde_json::from_str(r#"{"target":"esp32c3","halt_only":true}"#).unwrap();
        for request in [None, Some(Op::Step), Some(Op::Detach)] {
            let mut h = Fake::default();
            let reply = interactive(&mut h, access, &mut |_| request.clone()).unwrap();
            assert_eq!(reply["abandoned"], request != Some(Op::Detach));
            assert!(!h.halted);
            assert_eq!(h.steps, 0);
        }
    }

    #[test]
    fn interactive_detach_or_loss_never_adds_a_step() {
        for (advance, lost) in [(false, false), (false, true), (true, false), (true, true)] {
            let mut h = Fake::default();
            for (key, value) in [
                (TDATA1, 0x20000000),
                (TDATA2, 27),
                (RA, 0x42000018),
                (SP, 0x4080bce0),
            ] {
                h.put(key, value).unwrap()
            }
            let mut events = vec![];
            let result = controlled(
                &mut h,
                Some(&mut |msg| {
                    events.push(msg.clone());
                    if advance && events.len() == 1 {
                        return Ok(true);
                    }
                    if lost {
                        return Err("EOF".into());
                    }
                    Ok(false)
                }),
            );
            assert_eq!(result.is_err(), lost);
            assert_eq!(h.steps, usize::from(advance));
            assert_eq!(events.len(), h.steps + 1);
            assert_eq!(events[0]["registers"][32], MARKER);
            if advance {
                assert_eq!(events[1]["registers"][32], MARKER + 4);
                assert_eq!(events[1]["registers"][10], 1);
                assert_eq!(events[1]["ram"][0], 0xc6000000u32);
            }
            assert!(!h.halted);
            assert_eq!(h.reg[&TDATA1], 0x20000000);
            assert_eq!(h.reg[&TDATA2], 27);
            assert_eq!(h.reg[&DCSR] & 4, 0);
        }
    }

    #[test]
    fn occupied_trigger_is_not_overwritten() {
        let mut f = Fake::default();
        f.put(TDATA1, 0x28001044).unwrap();
        assert!(step(&mut f).is_err());
        assert_eq!(f.steps, 0);
        assert!(!f.halted);
        assert_eq!(f.reg[&TDATA1], 0x28001044);
    }

    #[test]
    fn no_second_write_after_unknown_trigger_restore() {
        let mut f = Fake::default();
        f.put(TDATA1, 0x20000000).unwrap();
        f.restore_lost = true;
        assert!(step(&mut f).is_err());
        assert_eq!(f.restores, 1);
        assert_eq!(f.steps, 0);
    }

    #[test]
    fn pending_step_is_never_fired_by_cleanup() {
        let mut f = Fake::default();
        f.put(DCSR, 4).unwrap();
        assert!(step(&mut f).is_err());
        assert_eq!(f.steps, 0);
        assert!(f.halted);
    }
}
