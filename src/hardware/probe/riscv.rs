mod interactive;
mod step;
use super::jtag::Link;
use crate::Result;
use crate::debug::riscv::Target;
use crate::hardware::{
    binding::{self, ensure},
    esp::cdc,
};
use probe_rs::architecture::riscv::{
    Abstractcs, Data0, Dmcontrol, Dmstatus,
    communication_interface::{AccessRegisterCommand, RiscvBusAccess, Sbaddress0, Sbcs, Sbdata0},
};
use serde_json::{Value, json};
use std::time::{Duration, Instant};

// The 0.32 Sbcs bitfield accessors are private. Share the same policy with packed scans.
const WORD: u32 = (RiscvBusAccess::A32 as u32) << 17;
pub(super) const READ_WORD: u32 = WORD | (1 << 20);
const READ_STREAM: u32 = READ_WORD | (1 << 16) | (1 << 15);
pub(super) const SBA_BUSY_OR_ERROR: u32 = (3 << 21) | (7 << 12);

fn active() -> Dmcontrol {
    let mut control = Dmcontrol::from(0);
    control.set_dmactive(true);
    control
}

fn hart_stopped(state: Dmstatus) -> Result<bool> {
    if state.authenticated()
        && !state.anynonexistent()
        && !state.allnonexistent()
        && !state.allunavail()
        && !state.anyunavail()
    {
        match (
            state.allhalted(),
            state.anyhalted(),
            state.allrunning(),
            state.anyrunning(),
        ) {
            (true, true, false, false) => return Ok(true),
            (false, false, true, true) => return Ok(false),
            _ => {}
        }
    }
    Err("unknown hart state".into())
}

const C3_WATCH: [u32; 4] = [0x6001f048, 0x60020048, 0x60008090, 0x600080ac];
const C3_HEART: u32 = 0x3fc8b798;
const C6_HEART: u32 = 0x4080cdf8;
const C6_RAM: u32 = 0x4080ce80;
const C6_WATCH: [u32; 4] = [0x60008048, 0x60009048, 0x600b1c00, 0x600b1c1c];

const TSELECT: u32 = 0x7a0;
const TDATA1: u32 = 0x7a1;
const TDATA2: u32 = 0x7a2;
const DCSR: u32 = 0x7b0;
const PC: u32 = 0x7b1;
const A0: u32 = 0x100a;
const RA: u32 = 0x1001;
const SP: u32 = 0x1002;
const C6_MARKER: u32 = 0x42002d48;

pub type Control<'a> = dyn FnMut(&serde_json::Value) -> Result<bool> + 'a;

trait Hart {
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

impl Link {
    fn memory(&mut self, addr: u32) -> Result<u32> {
        ensure(
            if self.c3 {
                C3_WATCH.contains(&addr) || addr == C3_HEART
            } else {
                C6_WATCH.contains(&addr)
                    || (0x4080cdf0..=0x4080ce00).contains(&addr)
                    || (C6_RAM..C6_RAM + 65536).contains(&addr)
            },
            "unapproved address",
        )?;
        self.read_word(addr)
    }
    fn application_ram(&self) -> std::ops::Range<u32> {
        if self.c3 {
            Target::Esp32c3
        } else {
            Target::Esp32c6
        }
        .ram()
    }
    fn application_word(&mut self, addr: u32) -> Result<u32> {
        ensure(
            addr.is_multiple_of(4) && self.application_ram().contains(&addr),
            "outside data RAM",
        )?;
        self.read_word(addr)
    }
    fn store_word(&mut self, address: u32, value: u32) -> Result<()> {
        ensure(
            address.is_multiple_of(4) && self.application_ram().contains(&address),
            "invalid RAM address",
        )?;
        self.write_dm(Sbcs::from(WORD))?;
        ensure(
            u32::from(self.read_dm::<Sbcs>()?) & 0x7ff000 == WORD,
            "SBA unavailable",
        )?;
        self.write_dm(Sbaddress0::from(address))?;
        self.write_dm(Sbdata0::from(value))?;
        ensure(
            u32::from(self.read_dm::<Sbcs>()?) & SBA_BUSY_OR_ERROR == 0,
            "SBA write failed",
        )
    }
    fn read_word(&mut self, addr: u32) -> Result<u32> {
        self.write_dm(Sbcs::from(READ_WORD))?;
        self.write_dm(Sbaddress0::from(addr))?;
        let state = u32::from(self.read_dm::<Sbcs>()?);
        ensure(state & SBA_BUSY_OR_ERROR == 0, "SBA error")?;
        Ok(self.read_dm::<Sbdata0>()?.into())
    }
    fn c3_heart(&mut self) -> Result<u32> {
        self.memory(C3_HEART)
    }
    fn watch(&mut self) -> Result<[u32; 4]> {
        let mut values = [0; 4];
        for (slot, addr) in values
            .iter_mut()
            .zip(if self.c3 { C3_WATCH } else { C6_WATCH })
        {
            *slot = self.memory(addr)?;
        }
        Ok(values)
    }
    fn running(&mut self) -> Result<()> {
        ensure(!self.stopped()?, "hart not running")
    }
    fn snapshot(&mut self) -> Result<Value> {
        self.running()?;
        let config = u32::from(self.read_dm::<Sbcs>()?);

        ensure(config & 4 == 4, "no system bus word access")?;
        let heart = self.memory(C6_HEART)?;
        let count = self.memory(C6_HEART + 4)?;
        let errors = self.memory(C6_HEART + 8)?;
        let reset_status = self.memory(C6_HEART - 8)?;
        let reset = self.memory(C6_HEART - 4)?;
        for i in [0u32, 1, 2, 4096, 16383] {
            ensure(
                self.memory(C6_RAM + 4 * i)? == 0xc6000000 ^ i.wrapping_mul(0x9e3779b9),
                "fixture memory mismatch",
            )?;
        }
        let watch = self.watch()?;
        let until = std::time::Instant::now() + std::time::Duration::from_millis(40);
        let after = loop {
            let sample = self.memory(C6_HEART)?;
            if sample != heart {
                break sample;
            }
            ensure(std::time::Instant::now() < until, "no heartbeat")?;
            std::thread::sleep(std::time::Duration::from_millis(2));
        };
        self.running()?;
        Ok(
            json!({"heartbeat":[heart,after],"count":count,"errors":errors,"reset_status":reset_status,"reset":reset,"watch":watch}),
        )
    }
}

impl Link {
    fn read_ram(&mut self, compact: bool) -> Result<u128> {
        self.transfer_ram(compact, 16384, |index, v| {
            ensure(
                v == 0xc6000000u32 ^ (index as u32).wrapping_mul(0x9e3779b9),
                "RAM word mismatch",
            )
        })
    }
    fn transfer_ram(
        &mut self,
        compact: bool,
        words: usize,
        accept: impl FnMut(usize, u32) -> Result<()>,
    ) -> Result<u128> {
        ensure(matches!(words, 64 | 16384), "RAM extent")?;
        self.transfer_words(C6_RAM, compact, words, accept)
    }
    fn application_words(&mut self, address: u32, words: u32) -> Result<Vec<u8>> {
        let ram = self.application_ram();
        ensure(
            address.is_multiple_of(4)
                && ram.contains(&address)
                && (1..=1025).contains(&words)
                && address + 4 * words <= ram.end,
            "RAM extent",
        )?;
        let mut bytes = Vec::with_capacity(words as usize * 4);
        if words < 8 || !self.batch_supported() {
            for i in 0..words {
                bytes.extend(self.read_word(address + i * 4)?.to_le_bytes());
            }
        } else {
            self.transfer_words(address, true, words as usize, |_, v| {
                bytes.extend(v.to_le_bytes());
                Ok(())
            })?;
        }
        Ok(bytes)
    }
    fn transfer_words(
        &mut self,
        address: u32,
        compact: bool,
        words: usize,
        mut accept: impl FnMut(usize, u32) -> Result<()>,
    ) -> Result<u128> {
        let packet = self.ram_batch(compact)?;
        let now = std::time::Instant::now();
        let mut index = 0;
        let mut verify = |v| {
            accept(index, v)?;
            index += 1;
            Ok::<_, Box<dyn std::error::Error>>(())
        };
        self.write_dm(Sbcs::from(READ_STREAM))?;
        ensure(
            u32::from(self.read_dm::<Sbcs>()?) & 0x1f8000 == READ_STREAM,
            "SBA policy",
        )?;
        self.write_dm(Sbaddress0::from(address))?;
        for _ in 0..((words - 1) / 8) {
            for v in self.read_eight(&packet)? {
                verify(v)?;
            }
        }
        for _ in 0..((words - 1) % 8) {
            verify(self.read_dm::<Sbdata0>()?.into())?;
        }
        ensure(
            u32::from(self.read_dm::<Sbcs>()?) & SBA_BUSY_OR_ERROR == 0,
            "SBA batch status",
        )?;
        self.write_dm(Sbcs::from(WORD))?;
        verify(self.read_dm::<Sbdata0>()?.into())?;
        ensure(index == words, "word count")?;
        Ok(now.elapsed().as_nanos())
    }
}
impl Hart for Link {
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
        hart_stopped(self.read_dm()?)
    }
    fn halt(&mut self) -> Result<()> {
        let mut control = active();
        control.set_haltreq(true);
        self.write_dm(control)?;
        let result = wait(self);
        self.write_dm(active())?;
        result
    }
    fn resume(&mut self) -> Result<()> {
        let mut control = active();
        control.set_resumereq(true);
        self.write_dm(control)?;
        let until = Instant::now() + Duration::from_millis(100);
        let result = loop {
            match self.read_dm::<Dmstatus>() {
                Ok(status) if status.allresumeack() => break Ok(()),
                Ok(_) => (),
                Err(e) => break Err(e),
            }
            if Instant::now() > until {
                break Err("resume not acknowledged".into());
            }
        };
        self.write_dm(active())?;
        result
    }
    fn read_reg(&mut self, r: u32) -> Result<u32> {
        self.command(r, false)?;
        Ok(self.read_dm::<Data0>()?.into())
    }
    fn put(&mut self, r: u32, v: u32) -> Result<()> {
        self.write_dm(Data0::from(v))?;
        self.command(r, true)
    }
}
impl Link {
    fn command(&mut self, register: u32, write: bool) -> Result<()> {
        let mut command = AccessRegisterCommand::from(0);
        command.set_aarsize(RiscvBusAccess::A32);
        command.set_regno(register);
        command.set_transfer(true);
        command.set_write(write);
        let cmd: u32 = command.into();
        self.write_dm(command)?;
        for _ in 0..12 {
            let status = u32::from(self.read_dm::<Abstractcs>()?);
            if status & 0x1000 != 0 {
                continue;
            }
            if status & 0x700 == 0 {
                return Ok(());
            }
            self.write_dm(Abstractcs::from(0x700))?;
            return Err(format!("register command {cmd:x} error {}", (status >> 8) & 7).into());
        }
        Err("abstract timeout".into())
    }
}

pub fn c6_session(
    interface: &nusb::Interface,
    mode: &str,
    verify: impl Fn(&Value) -> Result<()>,
    control: Option<&mut Control<'_>>,
) -> Result<Value> {
    let read = matches!(mode, "read" | "packed");
    let mut bus = Link::riscv(interface, !read, Target::Esp32c6)?;
    let initial = u32::from(bus.read_dm::<Dmcontrol>()?);
    if !read {
        eprintln!("dmcontrol={initial:08x}");
    }
    ensure(initial == 0, "debug already active")?;
    bus.write_dm(active())?;
    let result = (|| {
        if read {
            bus.running()?;
            let [heartbeat, count, errors, sentinel] = if mode == "packed" {
                bus.sample()?
            } else {
                [
                    bus.memory(C6_HEART)?,
                    bus.memory(C6_HEART + 4)?,
                    bus.memory(C6_HEART + 8)?,
                    bus.memory(C6_RAM)?,
                ]
            };
            ensure(sentinel == 0xc6000000, "wrong fixture")?;
            bus.running()?;
            return Ok(json!({"heartbeat":heartbeat,"count":count,"errors":errors}));
        }
        let before = bus.snapshot()?;
        verify(&before)?;
        if mode == "compare" {
            let mut trials = vec![];
            for compact in [false, true, true, false, false, true, true, false] {
                let elapsed = bus.read_ram(compact)?;
                bus.running()?;
                trials.push(json!({"compressed":compact,"ns":elapsed}));
            }
            let after = bus.snapshot()?;
            ensure(
                before["watch"] == after["watch"]
                    && before["reset"] == after["reset"]
                    && before["count"] == after["count"]
                    && before["errors"] == after["errors"],
                "RAM state changed",
            )?;
            return Ok(json!({"before":before,"after":after,"trials":trials}));
        }
        if mode == "ram" {
            let elapsed = bus.read_ram(true)?;
            let after = bus.snapshot()?;
            ensure(
                before["watch"] == after["watch"] && before["reset"] == after["reset"],
                "RAM state changed",
            )?;
            return Ok(json!({"before":before,"after":after,"ram_ns":elapsed,"bytes":65536}));
        }
        if mode != "step" {
            return Ok(before);
        }
        let watch = bus.watch()?;
        ensure(
            watch[..3].iter().all(|v| v >> 31 == 0) && watch[3] & ((1 << 30) | (1 << 18)) != 0,
            "active watchdog",
        )?;
        let record = step::run(&mut bus, control, Target::Esp32c6)?;
        let after = bus.snapshot()?;
        verify(&after)?;
        ensure(
            before["watch"] == record["held"]
                && before["watch"] == record["stepped"]
                && before["watch"] == after["watch"]
                && before["reset"] == after["reset"]
                && before["count"] == after["count"]
                && before["errors"] == after["errors"],
            "state changed",
        )?;
        Ok::<_, Box<dyn std::error::Error>>(json!({"before":before,"step":record,"after":after}))
    })();
    bus.write_dm(Dmcontrol::from(0))?;
    ensure(
        u32::from(bus.read_dm::<Dmcontrol>()?) == 0,
        "dmactive not released",
    )?;
    result.map(|mut record| {
        record["usb"] = bus.usb_stats();
        record
    })
}

pub fn c3_step(
    binding: &binding::Binding,
    intf: &nusb::Interface,
    control: Option<&mut Control<'_>>,
) -> Result<Value> {
    let mut bus = Link::riscv(intf, false, Target::Esp32c3)?;
    ensure(u32::from(bus.read_dm::<Dmcontrol>()?) == 0, "debug active")?;
    cdc::run(binding, |port| {
        port.clear_input()?;
        let first = cdc::heartbeat(port)?;
        let next = cdc::heartbeat(port)?;
        ensure(
            first[0] == 0x4333524d
                && next[0] == first[0]
                && first[1].checked_add(1) == Some(next[1])
                && first[2] != next[2]
                && first[3] == 0
                && next[3] == 0,
            "wrong C3 fixture",
        )?;
        bus.write_dm(active())?;
        let result = (|| {
            bus.running()?;
            let a = bus.c3_heart()?;
            let watch = bus.watch()?;
            ensure(
                watch[..3].iter().all(|v| v >> 31 == 0)
                    && watch[3] & 0xc0000000 != 0
                    && a != bus.c3_heart()?,
                "C3 watchdog or heartbeat",
            )?;
            let record = step::run(&mut bus, control, Target::Esp32c3)?;
            ensure(
                record["held"] == json!(watch)
                    && record["stepped"] == json!(watch)
                    && watch == bus.watch()?,
                "watchdog changed",
            )?;
            Ok::<_, Box<dyn std::error::Error>>(record)
        })();
        ensure(!bus.stopped()?, "C3 exit not running")?;
        bus.write_dm(Dmcontrol::from(0))?;
        ensure(u32::from(bus.read_dm::<Dmcontrol>()?) == 0, "C3 DM release")?;
        let record = result?;
        let last = cdc::heartbeat(port)?;
        ensure(
            last[0] == next[0]
                && next[1].checked_add(1) == Some(last[1])
                && last[2] != next[2]
                && last[3] == 0,
            "C3 exit heartbeat",
        )?;
        Ok(json!({"core":0,"running":true,"step":record,"heartbeats":[first,next,last]}))
    })
}

pub fn application(
    intf: &nusb::Interface,
    policy: crate::debug::riscv::Policy,
    control: &mut Control<'_>,
) -> Result<Value> {
    with_running(intf, policy.target, |bus| {
        step::application(bus, policy, control)
    })
}
pub fn interactive(
    intf: &nusb::Interface,
    access: crate::debug::riscv::Access,
    control: &mut dyn FnMut(&Value) -> Option<crate::debug::riscv::Op>,
) -> Result<Value> {
    with_running(intf, access.target, |bus| {
        let mut report = interactive::run(bus, access, control)?;
        report["idcode"] = json!(bus.idcode);
        Ok(report)
    })
}
fn with_running(
    intf: &nusb::Interface,
    target: Target,
    run: impl FnOnce(&mut Link) -> Result<Value>,
) -> Result<Value> {
    let c3 = target == Target::Esp32c3;
    let mut bus = Link::riscv(intf, false, target)?;
    ensure(
        u32::from(bus.read_dm::<Dmcontrol>()?) == 0,
        "debug already active",
    )?;
    bus.write_dm(active())?;
    let result = (|| {
        bus.running()?;
        let watch = bus.watch()?;
        let mask = if c3 {
            0xc0000000
        } else {
            (1 << 30) | (1 << 18)
        };
        ensure(
            watch[..3].iter().all(|v| v >> 31 == 0) && watch[3] & mask != 0,
            "active watchdog",
        )?;
        let mut report = run(&mut bus)?;
        ensure(
            report["watch"] == json!(watch) && bus.watch()? == watch,
            "watchdog changed",
        )?;
        bus.running()?;
        report["running"] = json!(true);
        Ok(report)
    })();
    ensure(!bus.stopped()?, "inspect halted application")?;
    bus.write_dm(Dmcontrol::from(0))?;
    ensure(u32::from(bus.read_dm::<Dmcontrol>()?) == 0, "DM release")?;
    result
}

#[test]
fn hart_status_requires_one_authenticated_consistent_hart() {
    for flags in 0..512 {
        let raw = (flags << 7) | 0x30003;
        let state = hart_stopped(Dmstatus::from(raw));
        match raw & 0xff80 {
            0x380 => assert!(state.unwrap()),
            0xc80 => assert!(!state.unwrap()),
            _ => assert!(state.is_err()),
        }
    }
}
