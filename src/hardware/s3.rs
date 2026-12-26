use crate::Result;

use serde_json::Value;
use serde_json::json;
fn check(ok: bool, reason: &'static str) -> Result<()> {
    if ok { Ok(()) } else { Err(reason.into()) }
}
fn isolation(dcr: u32, status: u32) -> Result<u32> {
    const LINK: u32 = (1 << 21) | (1 << 22);
    check(
        dcr & 0x00130007 == 0 && status & 0x70010 == 0,
        "S3 debug busy",
    )?;
    Ok(dcr & LINK)
}
pub(crate) fn progress(a: [u32; 4], b: [u32; 4]) -> Result<()> {
    check(
        a[0] == 0x5333524d
            && a[0] == b[0]
            && a[1].checked_add(1) == Some(b[1])
            && a[2] != b[2]
            && a[3] != b[3],
        "S3 heartbeat or boot sequence changed",
    )
}
#[test]
fn both_cores_must_advance_without_reboot() {
    let a = [0x5333524d, 3, 1, 2];
    for v in [
        [0x5333524d, 1, 5, 6],
        [0x5333524d, 4, 1, 6],
        [0x5333524d, 4, 5, 2],
        [0x4333524d, 4, 5, 6],
    ] {
        assert!(progress(a, v).is_err());
    }
    assert!(progress(a, [0x5333524d, 4, 5, 6]).is_ok());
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

pub(super) use live::{dual, dual_snapshot, run};

#[derive(PartialEq, Debug, Clone, Copy)]
pub(crate) enum Command {
    Step(usize),
    Detach,
}

pub(crate) fn decision(frame: &Value, reply: &Value) -> Option<Command> {
    let command = &reply["command"];
    if *reply
        != json!({"v":1,"instance_id":frame["instance_id"],"grant":frame["grant"],"nonce":frame["nonce"],"command":command})
    {
        return None;
    }
    let stop = &frame["stop"];
    if *command == json!({"op":"detach","stop":stop}) {
        return Some(Command::Detach);
    }
    let i = command["core"].as_u64()? as usize;
    if i < 2
        && *command == json!({"op":"step","stop":stop,"core":i})
        && frame["issued"][i].as_u64()? < frame["steps"][i].as_u64()?
    {
        return Some(Command::Step(i));
    }
    None
}

pub(crate) fn valid_pair(data: &Value) -> bool {
    let word = |v: &Value| v.as_u64().is_some_and(|x| x <= u32::MAX as u64);
    data["running"] == true
        && data["steps"] == json!([0, 0])
        && data["idcodes"] == json!([0x120034e5, 0x120034e5])
        && data["restored_dcr"].as_array().is_some_and(|a| {
            a.len() == 2
                && a.iter()
                    .all(|v| word(v) && v.as_u64().unwrap() & 0x00130007 == 0)
        })
        && data["cores"].as_array().is_some_and(|a| {
            a.len() == 2
                && a.iter().enumerate().all(|(id, v)| {
                    v["core"] == id
                        && v["prid"] == [0xcdcd, 0xabab][id]
                        && v["cause"] == 32
                        && word(&v["pc"])
                        && word(&v["sp"])
                        && word(&v["ps"])
                        && v["windowbase"].as_u64().is_some_and(|x| x < 16)
                        && v["windowstart"].as_u64().is_some_and(|x| x < 65536)
                })
        })
}

pub(crate) fn valid_snapshot(v: &Value, id: usize, count: u8) -> bool {
    let word = |n: &Value| n.as_u64().is_some_and(|n| n <= u32::MAX as u64);
    qualified(v, id as u8)
        && v["core"] == id
        && word(&v["ps"])
        && v["windowbase"].as_u64().is_some_and(|x| x < 16)
        && v["windowstart"].as_u64().is_some_and(|x| x < 65536)
        && v["cause"] == if count == 0 { 32 } else { 1 }
        && v["registers"]
            .as_array()
            .is_some_and(|r| r.len() == 16 && r[1] == v["sp"] && r.iter().all(word))
        && v["watch"].as_array().is_some_and(|r| r.iter().all(word))
        && v["spill"].as_array().is_some_and(|r| {
            (4..=64).contains(&r.len()) && r.len().is_multiple_of(4) && r.iter().all(word)
        })
}

mod live {
    use super::*;
    use crate::hardware::{
        binding::Binding,
        c6::{cdc, tap::Link},
    };
    use std::time::{Duration, Instant};

    mod pair;
    pub(in crate::hardware) use pair::{dual, dual_snapshot};
    const DCR_SET: u8 = 0x43;
    const DCR_CLEAR: u8 = 0x42;
    const DSR: u8 = 0x44;
    const DDR: u8 = 0x45;
    const EXEC: u8 = 0x47;
    const ICOUNT: u32 = 236;
    const LEVEL: u32 = 237;
    const STOPPED: u32 = 16;
    const WATCH: [u32; 4] = [0x6001f048, 0x60020048, 0x60008098, 0x600080b4];

    type Control<'a> = dyn FnMut(Value) -> Option<bool> + 'a;
    struct Core<'a> {
        link: &'a mut Link,
        id: u8,
    }
    impl Core<'_> {
        fn read(&mut self, reg: u8) -> Result<u32> {
            self.link.nexus(self.id, reg, None)
        }
        fn write(&mut self, reg: u8, v: u32) -> Result<()> {
            self.link.nexus(self.id, reg, Some(v)).map(|_| ())
        }
        fn status(&mut self) -> Result<u32> {
            let s = self.read(DSR)?;
            check(s >> 31 == 1 && s & 10 == 0, "XDM power or execution fault")?;
            Ok(s)
        }
        fn stopped(&mut self) -> Result<bool> {
            Ok(self.status()? & STOPPED != 0)
        }
        fn wait(&mut self) -> Result<()> {
            let end = Instant::now() + Duration::from_millis(150);
            while !self.stopped()? {
                check(Instant::now() < end, "S3 halt timeout")?;
            }
            Ok(())
        }
        fn exec(&mut self, instr: u32) -> Result<()> {
            self.write(DSR, 1)?;
            self.write(EXEC, instr)?;
            check(self.status()? & 0x1f == 17, "incomplete XDM instruction")
        }
        fn reg(&mut self, index: u32) -> Result<u32> {
            self.exec(0x136800 | (index << 4))?;
            self.read(DDR)
        }
        fn set_scratch(&mut self, v: u32) -> Result<()> {
            self.write(DDR, v)?;
            self.exec(0x036830)
        }
        fn special(&mut self, reg: u32) -> Result<u32> {
            self.exec(0x030030 | (reg << 8))?;
            self.reg(3)
        }
        fn set_special(&mut self, reg: u32, value: u32) -> Result<()> {
            self.set_scratch(value)?;
            self.exec(0x130030 | (reg << 8))?;
            self.exec(0x002020)?;
            check(self.special(reg)? == value, "S3 register readback")
        }
        fn scratch<T>(&mut self, f: impl FnOnce(&mut Self) -> Result<T>) -> Result<T> {
            let saved = self.reg(3)?;
            let result = f(self);
            self.set_scratch(saved)?;
            check(self.reg(3)? == saved, "scratch restore failed")?;
            result
        }
        fn memory(&mut self, address: u32) -> Result<u32> {
            self.set_scratch(address)?;
            self.exec(0x0073e0)?;
            self.read(DDR)
        }
        fn snapshot(&mut self) -> Result<Value> {
            let mut registers = [0u32; 16];
            for (i, value) in registers.iter_mut().enumerate() {
                *value = self.reg(i as u32)?;
            }
            self.scratch(|cpu| {
                let pc = cpu.special(182)?;
                let ps = cpu.special(198)?;
                let cause = cpu.special(233)?;
                let prid = cpu.special(235)?;
                let window = cpu.special(72)?;
                let start = cpu.special(73)?;
                let sp = registers[1];
                let mut watch = [0u32; 4];
                for (out, address) in watch.iter_mut().zip(WATCH) {
                    *out = cpu.memory(address)?;
                }
                Ok(json!({
                    "core":cpu.id,"pc":pc,"ps":ps,"cause":cause,"prid":prid,
                    "sp":sp,"windowbase":window,"windowstart":start,"registers":registers,"watch":watch
                }))
            })
        }
        fn spill(&mut self, current: &Value) -> Result<Value> {
            check(qualified(current, self.id), "unqualified S3 stack")?;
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
            self.write(EXEC, 0xf1e000)
        }
        fn step(&mut self) -> Result<()> {
            let count = self.scratch(|c| {
                check(c.special(LEVEL)? == 0, "ICOUNT pending")?;
                c.special(ICOUNT)
            })?;
            advance(|op| match op {
                Op::Arm => self.scratch(|c| {
                    c.set_special(ICOUNT, 0xffff_fffe)?;
                    c.set_special(LEVEL, 6)
                }),
                Op::Resume => self.resume(),
                Op::Wait => self.wait(),
                Op::Restore => self.scratch(|c| {
                    c.set_special(LEVEL, 0)?;
                    c.set_special(ICOUNT, count)
                }),
            })
        }
        fn capture(&mut self, limit: u8, mut control: Option<&mut Control<'_>>) -> Result<Value> {
            let power = self.link.xtensa(self.id, 9, 8, 0)?;
            check(power & 7 == 7, "inactive Xtensa core")?;
            self.link.xtensa(self.id, 8, 8, 7)?;
            self.link.xtensa(self.id, 8, 8, 0x87)?;
            let dcr = self.read(DCR_SET)?;
            let status = self.status()?;
            eprintln!("S3 core {} DCR {dcr:08x} DSR {status:08x}", self.id);
            let link = match isolation(dcr, status) {
                Ok(bits) => bits,
                Err(e) => {
                    self.link.xtensa(self.id, 8, 8, 0)?;
                    return Err(e);
                }
            };
            if link != 0 {
                self.write(DCR_CLEAR, link)?;
                check(
                    self.read(DCR_SET)? == dcr & !link && !self.stopped()?,
                    "S3 isolation unconfirmed",
                )?;
            }
            self.write(DCR_SET, 3)?;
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
                check(self.stopped()?, "core changed during stop")?;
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
            check(!self.stopped()?, "S3 exit still halted")?;
            self.write(DCR_CLEAR, 1)?;
            if link != 0 {
                self.write(DCR_SET, link)?;
            }
            check(
                self.read(DCR_SET)? == dcr && !self.stopped()?,
                "XDM not released",
            )?;
            self.link.xtensa(self.id, 8, 8, 0)?;
            if !valid {
                eprintln!(
                    "S3 rejected PC={} PRID={} SP={} PS={} WATCH={}",
                    before["pc"], before["prid"], before["sp"], before["ps"], before["watch"]
                );
            }
            check(valid, "unexpected S3 fixture state")?;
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
        let mut bus = Link::connect(intf)?;
        check(id < 2 && bus.chain()? == [0x120034e5; 2], "not dual S3")?;
        cdc::run(binding, |port| {
            port.clear_input()?;
            let first = cdc::heartbeat(port)?;
            let next = cdc::heartbeat(port)?;
            progress(first, next)?;
            let mut result = Core { link: &mut bus, id }.capture(limit, control)?;
            check(bus.chain()? == [0x120034e5; 2], "S3 chain changed")?;
            let last = cdc::heartbeat(port)?;
            progress(next, last)?;
            result["heartbeats"] = json!([first, next, last]);
            Ok(result)
        })
    }
}

pub(crate) fn qualified(v: &Value, id: u8) -> bool {
    let (Some(pc), Some(sp), Some(prid), Some(ps), Some(w)) = (
        v["pc"].as_u64(),
        v["sp"].as_u64(),
        v["prid"].as_u64(),
        v["ps"].as_u64(),
        v["watch"].as_array(),
    ) else {
        return false;
    };
    let Some(watch) = w.iter().map(Value::as_u64).collect::<Option<Vec<_>>>() else {
        return false;
    };
    watch.len() == 4
        && watch[..3].iter().all(|v| v >> 31 == 0)
        && watch[3] & 0xc0000000 != 0
        && ps & 15 < 6
        && matches!((id, prid), (0, 0xcdcd) | (1, 0xabab))
        && match id {
            0 => {
                (0x3fc8f590..=0x3fc90580).contains(&sp)
                    && sp.is_multiple_of(16)
                    && ((0x42000000..0x42020000).contains(&pc)
                        || (0x40374000..0x40380000).contains(&pc))
            }
            1 => {
                sp == 0x3fc925d0 && matches!(pc, 0x40374aaf | 0x40374ab1 | 0x40374ab3 | 0x40374ab6)
            }
            _ => false,
        }
}
#[test]
fn sibling_or_active_watchdog_blocks_step() {
    let mut v = serde_json::json!({"pc":0x40374aaf,"sp":0x3fc925d0,"prid":0xabab,"ps":5,"watch":[0,0,0,1073741824]});
    assert!(qualified(&v, 1));
    assert!(!qualified(&v, 0));
    v["prid"] = serde_json::json!(0x2000);
    assert!(!qualified(&v, 1));
    v["prid"] = serde_json::json!(0xabab);
    let mut main = v.clone();
    main["prid"] = serde_json::json!(0xcdcd);
    main["sp"] = serde_json::json!(0x3fc90510);
    assert!(qualified(&main, 0));
    for sp in [0x3fc8f580, 0x3fc90511, 0x3fc90590] {
        main["sp"] = serde_json::json!(sp);
        assert!(!qualified(&main, 0));
    }
    v["watch"][1] = serde_json::json!(2147483648u32);
    assert!(!qualified(&v, 1));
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
