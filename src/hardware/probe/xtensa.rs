pub(in crate::hardware) mod dual;

use super::jtag::Link;
use crate::Result;
use crate::debug::xtensa::{Command, progress, qualified, valid_pair, valid_snapshot};
use crate::hardware::{
    binding::{Binding, ensure},
    esp::cdc,
};
use probe_rs::architecture::xtensa::{
    communication_interface::DebugLevel,
    instruction::{
        CpuRegister, CpuRegister::A3, Instruction, InstructionEncoding, SpecialRegister as Sr,
    },
    xdm::{
        DebugControlBits, DebugStatus, NARADR_DCRCLR as DCR_CLEAR, NARADR_DCRSET as DCR_SET,
        NARADR_DDR as DDR, NARADR_DIR0EXEC as EXEC, NARADR_DSR as DSR, PowerControl,
    },
};
use serde_json::{Value, json};
use std::time::{Duration, Instant};

fn isolation(dcr: u32, status: u32) -> Result<u32> {
    let control = DebugControlBits(dcr);
    let state = DebugStatus(status);
    let owned = control.enable_ocd()
        || control.debug_interrupt()
        || control.interrupt_all_conds()
        || control.break_in_en()
        || control.break_out_en()
        || control.debug_sw_active();
    let pending = state.stopped()
        || state.debug_pend_break()
        || state.debug_pend_host()
        || state.debug_pend_trax();
    ensure(!owned && !pending, "S3 debug busy")?;
    let mut links = DebugControlBits(0);
    links.set_run_stall_in_en(control.run_stall_in_en());
    links.set_debug_mode_out_en(control.debug_mode_out_en());
    Ok(links.0)
}
#[test]
fn one_core_one_instruction_and_no_replay() {
    let mut events = vec![];
    let result = advance(|op| {
        events.push(op);
        if op == Op::Resume {
            Err("unknown".into())
        } else {
            Ok(())
        }
    });
    assert!(result.is_err());
    assert_eq!(events.iter().filter(|op| **op == Op::Resume).count(), 1);
    assert_eq!(events.last(), Some(&Op::Resume));
}

#[derive(Debug, PartialEq, Copy, Clone)]
enum Op {
    Arm,
    Resume,
    Wait,
    Restore,
}
fn advance(mut issue: impl FnMut(Op) -> Result<()>) -> Result<()> {
    for op in [Op::Arm, Op::Resume, Op::Wait, Op::Restore] {
        issue(op)?;
    }
    Ok(())
}

const DEBUG_LEVEL: DebugLevel = DebugLevel::L6;
const WATCH: [u32; 4] = [0x6001f048, 0x60020048, 0x60008098, 0x600080b4];

type Control<'a> = dyn FnMut(Value) -> Option<bool> + 'a;
struct Core<'a> {
    link: &'a mut Link,
    id: u8,
}
impl Core<'_> {
    fn check_power(&mut self) -> Result<()> {
        let status = self.link.power_status(self.id)?;
        ensure(
            status.core_domain_on() && status.mem_domain_on() && status.debug_domain_on(),
            "inactive Xtensa core",
        )
    }
    fn power_up(&mut self) -> Result<()> {
        let mut power = PowerControl(0);
        power.set_core_wakeup(true);
        power.set_mem_wakeup(true);
        power.set_debug_wakeup(true);
        self.link.power_control(self.id, power)?;
        power.set_jtag_debug_use(true);
        self.link.power_control(self.id, power)
    }
    fn power_down(&mut self) -> Result<()> {
        self.link.power_control(self.id, PowerControl(0))
    }
    fn request_halt(&mut self) -> Result<()> {
        let mut control = DebugControlBits(0);
        control.set_enable_ocd(true);
        control.set_debug_interrupt(true);
        self.write(DCR_SET, control.0)
    }
    fn read(&mut self, reg: u8) -> Result<u32> {
        self.link.nexus(self.id, reg, None)
    }
    fn write(&mut self, reg: u8, v: u32) -> Result<()> {
        self.link.nexus(self.id, reg, Some(v)).map(|_| ())
    }
    fn status(&mut self) -> Result<u32> {
        let s = self.read(DSR)?;
        let status = DebugStatus(s);
        ensure(
            status.dbgmod_power_on() && !status.exec_exception() && !status.exec_overrun(),
            "XDM power or execution fault",
        )?;
        Ok(s)
    }
    fn stopped(&mut self) -> Result<bool> {
        Ok(DebugStatus(self.status()?).stopped())
    }
    fn wait(&mut self) -> Result<()> {
        let end = Instant::now() + Duration::from_millis(150);
        while !self.stopped()? {
            ensure(Instant::now() < end, "S3 halt timeout")?;
        }
        Ok(())
    }
    fn exec(&mut self, instruction: Instruction) -> Result<()> {
        let InstructionEncoding::Narrow(instr) = instruction.encode();
        self.write(DSR, 1)?;
        self.write(EXEC, instr)?;
        let state = DebugStatus(self.status()?);
        ensure(
            state.exec_done() && !state.exec_busy() && state.stopped(),
            "incomplete XDM instruction",
        )
    }
    fn reg(&mut self, reg: CpuRegister) -> Result<u32> {
        self.exec(Instruction::Wsr(Sr::Ddr, reg))?;
        self.read(DDR)
    }
    fn set_scratch(&mut self, v: u32) -> Result<()> {
        self.write(DDR, v)?;
        self.exec(Instruction::Rsr(Sr::Ddr, A3))
    }
    fn special(&mut self, reg: Sr) -> Result<u32> {
        self.exec(Instruction::Rsr(reg, A3))?;
        self.reg(A3)
    }
    fn set_special(&mut self, reg: Sr, value: u32) -> Result<()> {
        self.set_scratch(value)?;
        self.exec(Instruction::Wsr(reg, A3))?;
        self.exec(Instruction::Esync)?;
        ensure(self.special(reg)? == value, "S3 register readback")
    }
    fn scratch<T>(&mut self, f: impl FnOnce(&mut Self) -> Result<T>) -> Result<T> {
        let saved = self.reg(A3)?;
        let result = f(self);
        self.set_scratch(saved)?;
        ensure(self.reg(A3)? == saved, "scratch restore failed")?;
        result
    }
    fn memory(&mut self, address: u32) -> Result<u32> {
        self.set_scratch(address)?;
        self.exec(Instruction::Lddr32P(A3))?;
        self.read(DDR)
    }
    // Called with A3 saved. Both immediate and interactive stops use the same debug level.
    fn stop_registers(&mut self) -> Result<Value> {
        let pc = self.special(DEBUG_LEVEL.pc())?;
        let ps = self.special(DEBUG_LEVEL.ps())?;
        let cause = self.special(Sr::DebugCause)?;
        let prid = self.special(Sr::Prid)?;
        let windowbase = self.special(Sr::Windowbase)?;
        let windowstart = self.special(Sr::Windowstart)?;
        Ok(json!({"core":self.id, "pc":pc, "ps":ps, "prid":prid,
            "windowbase":windowbase,"windowstart":windowstart,"cause":cause}))
    }
    fn snapshot(&mut self) -> Result<Value> {
        let mut registers = [0u32; 16];
        for (i, value) in registers.iter_mut().enumerate() {
            *value = self.reg(CpuRegister::try_from(i as u8)?)?;
        }
        self.scratch(|cpu| {
            let mut state = cpu.stop_registers()?;
            let mut watch = [0u32; 4];
            for (out, address) in watch.iter_mut().zip(WATCH) {
                *out = cpu.memory(address)?;
            }
            state["sp"] = json!(registers[1]);
            state["registers"] = json!(registers);
            state["watch"] = json!(watch);
            Ok(state)
        })
    }
    fn spill(&mut self, current: &Value) -> Result<Value> {
        ensure(qualified(current, self.id), "unqualified S3 stack")?;
        // Xtensa windowed ABI spill area. qualified() bounds SP against
        // the selected fixture stack before any indirect memory read.
        let sp = current["sp"].as_u64().ok_or("missing SP")? as u32;
        let spill = self.scratch(|cpu| {
            let top = if cpu.id == 0 { 0x3fc90580 } else { 0x3fc925d0 };
            let len = ((top - (sp - 16)) / 4).min(64);
            let mut words = vec![0u32; len as usize];
            for (i, word) in words.iter_mut().enumerate() {
                *word = cpu.memory(sp - 16 + i as u32 * 4)?;
            }
            Ok(words)
        })?;
        Ok(json!(spill))
    }
    fn resume(&mut self) -> Result<()> {
        self.write(DSR, 3 << 16)?;
        let InstructionEncoding::Narrow(resume) = Instruction::Rfdo(0).encode();
        self.write(EXEC, resume)
    }
    fn step(&mut self) -> Result<()> {
        let level = Sr::ICountLevel;
        let counter = Sr::ICount;
        let count = self.scratch(|c| {
            ensure(c.special(level)? == 0, "ICOUNT pending")?;
            c.special(counter)
        })?;
        advance(|op| match op {
            Op::Arm => self.scratch(|c| {
                c.set_special(counter, 0xffff_fffe)?;
                c.set_special(level, DEBUG_LEVEL as u32)
            }),
            Op::Resume => self.resume(),
            Op::Wait => self.wait(),
            Op::Restore => self.scratch(|c| {
                c.set_special(level, 0)?;
                c.set_special(counter, count)
            }),
        })
    }
    fn capture(&mut self, limit: u8, mut control: Option<&mut Control<'_>>) -> Result<Value> {
        self.check_power()?;
        self.power_up()?;
        let dcr = self.read(DCR_SET)?;
        let status = self.status()?;
        eprintln!("S3 core {} DCR {dcr:08x} DSR {status:08x}", self.id);
        let link = match isolation(dcr, status) {
            Ok(bits) => bits,
            Err(e) => {
                self.power_down()?;
                return Err(e);
            }
        };
        if link != 0 {
            self.write(DCR_CLEAR, link)?;
            ensure(
                self.read(DCR_SET)? == dcr & !link && !self.stopped()?,
                "S3 isolation unconfirmed",
            )?;
        }
        self.request_halt()?;
        self.wait()?;
        let before = self.snapshot()?;
        let mut valid = qualified(&before, self.id) && before["cause"] == 32;
        let mut steps = 0;
        let mut after = Value::Null;
        while valid {
            let current = if steps == 0 { &before } else { &after };
            if let Some(prompt) = control.as_mut() {
                let mut frame = current.clone();
                frame["spill"] = self.spill(current)?;
                frame["target"] = json!("esp32s3");
                frame["event"] = json!("stopped");
                frame["stop"] = json!(steps + 1);
                frame["steps"] = json!(limit);
                match prompt(frame) {
                    Some(false) => break,
                    Some(true) if steps < limit => {}
                    _ => return Err("S3 stopped, explicit reconciliation required".into()),
                }
            } else if steps == limit {
                break;
            }
            ensure(self.stopped()?, "core changed during stop")?;
            let pc = current["pc"].clone();
            self.step()?;
            steps += 1;
            after = self.snapshot()?;
            valid = qualified(&after, self.id)
                && after["cause"] == 1
                && before["watch"] == after["watch"]
                && pc != after["pc"];
            if !valid && control.is_some() {
                return Err("unconfirmed S3 stop, reconcile".into());
            }
        }
        self.resume()?;
        ensure(!self.stopped()?, "S3 exit still halted")?;
        self.write(DCR_CLEAR, 1)?;
        if link != 0 {
            self.write(DCR_SET, link)?;
        }
        ensure(
            self.read(DCR_SET)? == dcr && !self.stopped()?,
            "XDM not released",
        )?;
        self.power_down()?;
        if !valid {
            eprintln!(
                "S3 rejected PC={} PRID={} SP={} PS={} WATCH={}",
                before["pc"], before["prid"], before["sp"], before["ps"], before["watch"]
            );
        }
        ensure(valid, "unexpected S3 fixture state")?;
        Ok(
            json!({"before":before,"after":after,"restored_dcr":dcr,"running":true,
            "core":self.id,"step":steps>0,"steps":steps,"abandoned":false}),
        )
    }
}

pub(in crate::hardware) fn run(
    binding: &Binding,
    intf: &nusb::Interface,
    id: u8,
    limit: u8,
    control: Option<&mut Control<'_>>,
) -> Result<Value> {
    let mut bus = Link::connect(intf, "esp32s3")?;
    ensure(id < 2 && bus.chain()? == [bus.idcode; 2], "not dual S3")?;
    cdc::run(binding, |port| {
        port.clear_input()?;
        let first = cdc::heartbeat(port)?;
        let next = cdc::heartbeat(port)?;
        progress(first, next)?;
        let mut result = Core { link: &mut bus, id }.capture(limit, control)?;
        ensure(bus.chain()? == [bus.idcode; 2], "S3 chain changed")?;
        let last = cdc::heartbeat(port)?;
        progress(next, last)?;
        result["heartbeats"] = json!([first, next, last]);
        Ok(result)
    })
}
#[test]
fn isolate_only_the_linked_running_fixture() {
    for coupling in [0, 0x200000, 0x400000, 0x600000] {
        assert_eq!(isolation(coupling, 0x80000000).unwrap(), coupling);
    }
    for owner in [1, 2, 4, 0x10000, 0x20000, 0x100000] {
        assert!(isolation(0x600000 | owner, 0x80000000).is_err());
    }
    for pending in [0x10, 0x10000, 0x20000, 0x40000] {
        assert!(isolation(0x600000, 0x80000000 | pending).is_err());
    }
}

#[test]
fn lx7_debug_register_selection_matches_the_wire() {
    assert_eq!(DEBUG_LEVEL.pc() as u32, 182);
    assert_eq!(DEBUG_LEVEL.ps() as u32, 198);
    assert_eq!(Sr::DebugCause as u32, 233);
    assert_eq!(Sr::ICount as u32, 236);
    assert_eq!(Sr::ICountLevel as u32, 237);
    assert!(CpuRegister::try_from(16).is_err());
}
