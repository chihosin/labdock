use super::*;
use crate::riscv::{Access, Op};
use serde_json::{Value, json};

fn read(h: &mut impl Hart, address: u32, length: u32) -> Result<Vec<u8>> {
    let bytes = h.words(address & !3, ((address % 4) + length).div_ceil(4))?;
    let start = (address % 4) as usize;
    Ok(bytes[start..start + length as usize].to_vec())
}

fn write(h: &mut impl Hart, address: u32, bytes: &[u8]) -> Result<()> {
    let end = address + bytes.len() as u32;
    for at in (address & !3..end).step_by(4) {
        let first = address.max(at);
        let last = end.min(at + 4);
        let mut word = h.word(at)?.to_le_bytes();
        word[(first - at) as usize..(last - at) as usize]
            .copy_from_slice(&bytes[(first - address) as usize..(last - address) as usize]);
        let value = u32::from_le_bytes(word);
        h.store(at, value)?;
        if h.word(at)? != value {
            return Err("RAM write unconfirmed".into());
        }
    }
    Ok(())
}

fn advance(h: &mut impl Hart) -> Result<()> {
    let dcsr = h.read_reg(DCSR)?;
    if dcsr & 4 != 0 {
        return Err("pending step".into());
    }
    let outcome = (|| {
        h.put(DCSR, (dcsr | 4) & !(1 << 11))?;
        if h.read_reg(DCSR)? & 0x804 != 4 {
            return Err("cannot arm step".into());
        }
        h.resume()?;
        wait(h)
    })();
    if !h.stopped()? {
        h.halt()?;
    }
    let cause = outcome.and_then(|_| h.read_reg(DCSR));
    restore_step(h, dcsr)?;
    if cause? >> 6 & 7 != 4 {
        return Err("unexpected step stop".into());
    }
    Ok(())
}

fn stopped(h: &mut impl Hart, reason: &str) -> Result<Value> {
    let pc = h.read_reg(PC)?;
    let a0 = h.read_reg(A0)?;
    let mut v = snapshot(h, pc, a0, &[])?;
    v["event"] = json!("stopped");
    v["reason"] = json!(reason);
    Ok(v)
}

struct Triggers {
    selected: u32,
    saved: Vec<(u32, u32)>,
    points: Vec<u32>,
}

fn select(h: &mut impl Hart, index: u32) -> Result<()> {
    h.put(TSELECT, index)?;
    if h.read_reg(TSELECT)? != index {
        return Err("trigger selection failed".into());
    }
    Ok(())
}

impl Triggers {
    fn inspect(h: &mut impl Hart) -> Result<Self> {
        let selected = h.read_reg(TSELECT)?;
        let mut saved = vec![];
        let available = (|| -> Result<bool> {
            for i in 0..=32 {
                h.put(TSELECT, i)?;
                if h.read_reg(TSELECT)? != i {
                    break;
                }
                let ctrl = h.read_reg(TDATA1)?;
                if ctrl >> 28 == 0 {
                    break;
                }
                if !matches!(ctrl >> 28, 2 | 6) || ctrl & 7 != 0 || i == 32 {
                    return Ok(false);
                }
                saved.push((ctrl, h.read_reg(TDATA2)?));
            }
            Ok(true)
        })();
        if available.is_ok() || h.stopped()? {
            select(h, selected)?;
        }
        if !available? {
            h.resume()?;
            return Err("unsupported or occupied trigger bank".into());
        }
        Ok(Self {
            selected,
            saved,
            points: Vec::new(),
        })
    }
    fn set(&mut self, at: u32, enabled: bool) -> bool {
        match (self.points.iter().position(|&a| a == at), enabled) {
            (Some(_), true) => true,
            (Some(i), false) => {
                self.points.remove(i);
                true
            }
            (None, true) if self.points.len() < self.saved.len() => {
                self.points.push(at);
                true
            }
            _ => false,
        }
    }
    fn arm_and_resume(&self, h: &mut impl Hart) -> Result<()> {
        let mut touched = 0;
        let result = (|| {
            for (i, &at) in self.points.iter().enumerate() {
                select(h, i as u32)?;
                let (ctrl, addr) = self.saved[i];
                if h.read_reg(TDATA1)? != ctrl || h.read_reg(TDATA2)? != addr {
                    return Err("trigger changed".into());
                }
                // A write may have reached the target even if its ACK was lost.
                touched += 1;
                h.put(TDATA2, at)?;
                h.put(TDATA1, (ctrl & 0xf0000000) | 0x0800104c)?;
                if h.read_reg(TDATA1)? & 0x0800f047 != 0x08001044 || h.read_reg(TDATA2)? != at {
                    return Err("trigger not armed".into());
                }
            }
            select(h, self.selected)?;
            h.resume()
        })();
        if result.is_err() && h.stopped()? {
            self.restore(h, touched)?;
        }
        result
    }
    fn restore(&self, h: &mut impl Hart, count: usize) -> Result<()> {
        for (i, &(ctrl, addr)) in self.saved.iter().take(count).enumerate() {
            select(h, i as u32)?;
            restore_trigger(h, ctrl, addr)?;
        }
        select(h, self.selected)
    }
}

pub fn interactive(
    h: &mut impl Hart,
    access: Access,
    exchange: &mut dyn FnMut(&Value) -> Option<Op>,
) -> Result<Value> {
    if !access.valid() {
        return Err("invalid access".into());
    }
    let watch = h.watchdogs()?;
    h.halt()?;
    if access.halt_only {
        // No trigger programming, register edits or memory accesses for a liveness check.
        let frame = json!({"event":"stopped","reason":"attach","seq":0,"stop":1,"core":0,"target":access.target.name()});
        let detached = matches!(exchange(&frame), Some(Op::Detach));
        h.resume()?;
        return Ok(
            json!({"core":0,"steps":0,"writes":0,"watch":watch,"abandoned":!detached,"seq":0,"stop":1}),
        );
    }
    if h.read_reg(DCSR)? & 4 != 0 {
        return Err("pending step".into());
    }
    let mut bp = Triggers::inspect(h)?;
    let mut running = false;
    let mut stop = 1u64;
    let mut steps = 0u64;
    let mut writes = 0u64;
    let mut seq = 0u64;
    let mut start = Instant::now();
    let mut frame = stopped(h, "attach")?;
    let lost = loop {
        frame["breakpoint_capacity"] = json!(bp.saved.len());
        frame["breakpoints"] = json!(bp.points);
        frame["driver_us"] = json!(start.elapsed().as_micros() as u64);
        frame["seq"] = json!(seq);
        frame["stop"] = json!(stop);
        frame["core"] = json!(0);
        frame["target"] = json!(access.target.name());
        let Some(op) = exchange(&frame) else {
            break true;
        };
        if !access.allows(&op, running) {
            break true;
        }
        if op == Op::Detach {
            break false;
        }
        seq += 1;
        start = Instant::now();
        if !running && (!h.stopped()? || h.watchdogs()? != watch) {
            return Err("stale stop".into());
        }
        frame = match op {
            Op::Detach => unreachable!(),
            Op::Read { address, length } => {
                if length > 4096 {
                    break true;
                }
                json!({"event":"memory","address":address,"bytes":read(h,address,length)?})
            }
            Op::Write { address, bytes } => {
                write(h, address, &bytes)?;
                writes += 1;
                json!({"event":"written","address":address,"length":bytes.len()})
            }
            Op::Register { index, value } => {
                let reg = if index == 32 {
                    PC
                } else {
                    0x1000 + u32::from(index)
                };
                h.put(reg, value)?;
                if h.read_reg(reg)? != value {
                    return Err("register write unconfirmed".into());
                }
                writes += 1;
                stopped(h, "register")?
            }
            Op::Breakpoint { address, enabled } => {
                if bp.set(address, enabled) {
                    json!({"event":"breakpoint","address":address,"enabled":enabled})
                } else {
                    json!({"event":"rejected","reason":if enabled{"breakpoint_capacity"}else{"missing_breakpoint"}})
                }
            }
            Op::Step => {
                advance(h)?;
                steps += 1;
                stop += 1;
                stopped(h, "step")?
            }
            Op::Continue => {
                if !bp.points.is_empty() {
                    if bp.points.contains(&h.read_reg(PC)?) {
                        advance(h)?;
                    }
                    bp.arm_and_resume(h)?;
                } else {
                    h.resume()?;
                }
                running = true;
                json!({"event":"running"})
            }
            Op::Poll | Op::Interrupt => {
                let mut halted = h.stopped()?;
                let hit = halted;
                if !halted && op == Op::Interrupt {
                    h.halt()?;
                    halted = true;
                }
                if !halted {
                    json!({"event":"running"})
                } else {
                    if !bp.points.is_empty() {
                        bp.restore(h, bp.points.len())?;
                        if hit
                            && (!bp.points.contains(&h.read_reg(PC)?)
                                || h.read_reg(DCSR)? >> 6 & 7 != 2)
                        {
                            return Err("unexpected breakpoint".into());
                        }
                    } else if hit {
                        return Err("unexpected halt".into());
                    }
                    running = false;
                    stop += 1;
                    stopped(h, if hit { "breakpoint" } else { "interrupt" })?
                }
            }
        };
    };
    if running && !bp.points.is_empty() {
        if !h.stopped()? {
            h.halt()?;
        }
        bp.restore(h, bp.points.len())?;
    }
    if h.stopped()? {
        if h.read_reg(DCSR)? & 4 != 0 || h.watchdogs()? != watch {
            return Err("exit state changed".into());
        }
        h.resume()?;
    }
    Ok(
        json!({"core":0,"steps":steps,"writes":writes,"watch":watch,"abandoned":lost,"seq":seq,"stop":stop}),
    )
}
