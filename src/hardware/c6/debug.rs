use super::tap::Link;
use crate::Result;
use serde_json::{Value, json};
const C3_WATCH: [u32; 4] = [0x6001f048, 0x60020048, 0x60008090, 0x600080ac];
const C3_HEART: u32 = 0x3fc8b798;
const HEART: u32 = 0x4080cdf8;
const RAM: u32 = 0x4080ce80;
const WATCH: [u32; 4] = [0x60008048, 0x60009048, 0x600b1c00, 0x600b1c1c];

fn require(ok: bool, msg: &'static str) -> Result<()> {
    if ok { Ok(()) } else { Err(msg.into()) }
}

impl Link {
    fn memory(&mut self, addr: u32) -> Result<u32> {
        require(
            if self.c3 {
                C3_WATCH.contains(&addr) || addr == C3_HEART
            } else {
                WATCH.contains(&addr)
                    || (0x4080cdf0..=0x4080ce00).contains(&addr)
                    || (RAM..RAM + 65536).contains(&addr)
            },
            "unapproved address",
        )?;
        self.read_word(addr)
    }
    fn application_ram(&self) -> std::ops::Range<u32> {
        use crate::riscv::Target;
        if self.c3 {
            Target::Esp32c3
        } else {
            Target::Esp32c6
        }
        .ram()
    }
    pub(super) fn application_word(&mut self, addr: u32) -> Result<u32> {
        require(
            addr.is_multiple_of(4) && self.application_ram().contains(&addr),
            "outside data RAM",
        )?;
        self.read_word(addr)
    }
    pub(super) fn store_word(&mut self, address: u32, value: u32) -> Result<()> {
        require(
            address.is_multiple_of(4) && self.application_ram().contains(&address),
            "invalid RAM address",
        )?;
        self.write(0x38, 0x40000)?;
        require(self.read(0x38)? & 0x7ff000 == 0x40000, "SBA unavailable")?;
        self.write(0x39, address)?;
        self.write(0x3c, value)?;
        require(self.read(0x38)? & 0x607000 == 0, "SBA write failed")
    }
    fn read_word(&mut self, addr: u32) -> Result<u32> {
        self.write(0x38, 0x140000)?;
        self.write(0x39, addr)?;
        let state = self.read(0x38)?;
        require(state & 0x607000 == 0, "SBA error")?;
        self.read(0x3c)
    }
    pub fn c3_heart(&mut self) -> Result<u32> {
        self.memory(C3_HEART)
    }
    pub fn watch(&mut self) -> Result<[u32; 4]> {
        let mut values = [0; 4];
        for (slot, addr) in values
            .iter_mut()
            .zip(if self.c3 { C3_WATCH } else { WATCH })
        {
            *slot = self.memory(addr)?;
        }
        Ok(values)
    }
    fn running(&mut self) -> Result<()> {
        let state = self.read(0x11)?;
        require(state & 0xff80 == 0xc80, "hart not running")
    }
    fn snapshot(&mut self) -> Result<Value> {
        self.running()?;
        let config = self.read(0x38)?;

        require(config & 4 == 4, "no system bus word access")?;
        let heart = self.memory(HEART)?;
        let count = self.memory(HEART + 4)?;
        let errors = self.memory(HEART + 8)?;
        let reset_status = self.memory(HEART - 8)?;
        let reset = self.memory(HEART - 4)?;
        for i in [0u32, 1, 2, 4096, 16383] {
            require(
                self.memory(RAM + 4 * i)? == 0xc6000000 ^ i.wrapping_mul(0x9e3779b9),
                "fixture memory mismatch",
            )?;
        }
        let watch = self.watch()?;
        let until = std::time::Instant::now() + std::time::Duration::from_millis(40);
        let after = loop {
            let sample = self.memory(HEART)?;
            if sample != heart {
                break sample;
            }
            require(std::time::Instant::now() < until, "no heartbeat")?;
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
            require(
                v == 0xc6000000u32 ^ (index as u32).wrapping_mul(0x9e3779b9),
                "RAM word mismatch",
            )
        })
    }
    pub(super) fn transfer_ram(
        &mut self,
        compact: bool,
        words: usize,
        accept: impl FnMut(usize, u32) -> Result<()>,
    ) -> Result<u128> {
        require(matches!(words, 64 | 16384), "RAM extent")?;
        self.transfer_words(RAM, compact, words, accept)
    }
    pub(super) fn application_words(&mut self, address: u32, words: u32) -> Result<Vec<u8>> {
        let ram = self.application_ram();
        require(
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
        self.write(0x38, 0x158000)?;
        require(self.read(0x38)? & 0x1f8000 == 0x158000, "SBA policy")?;
        self.write(0x39, address)?;
        for _ in 0..((words - 1) / 8) {
            for v in self.read_eight(&packet)? {
                verify(v)?;
            }
        }
        for _ in 0..((words - 1) % 8) {
            verify(self.read(0x3c)?)?;
        }
        require(self.read(0x38)? & 0x607000 == 0, "SBA batch status")?;
        self.write(0x38, 0x40000)?;
        verify(self.read(0x3c)?)?;
        require(index == words, "word count")?;
        Ok(now.elapsed().as_nanos())
    }
}
pub fn checked(
    interface: &nusb::Interface,
    mode: &str,
    verify: impl Fn(&Value) -> Result<()>,
) -> Result<Value> {
    session(interface, mode, verify, None)
}

pub fn session(
    interface: &nusb::Interface,
    mode: &str,
    verify: impl Fn(&Value) -> Result<()>,
    control: Option<&mut super::step::Control<'_>>,
) -> Result<Value> {
    let read = matches!(mode, "read" | "packed");
    let mut bus = Link::open(interface, !read)?;
    let initial = bus.read(0x10)?;
    if !read {
        eprintln!("dmcontrol={initial:08x}");
    }
    require(initial == 0, "debug already active")?;
    bus.write(0x10, 1)?;
    let result = (|| {
        if read {
            bus.running()?;
            let [heartbeat, count, errors, sentinel] = if mode == "packed" {
                bus.sample()?
            } else {
                [
                    bus.memory(HEART)?,
                    bus.memory(HEART + 4)?,
                    bus.memory(HEART + 8)?,
                    bus.memory(RAM)?,
                ]
            };
            require(sentinel == 0xc6000000, "wrong fixture")?;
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
            require(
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
            require(
                before["watch"] == after["watch"] && before["reset"] == after["reset"],
                "RAM state changed",
            )?;
            return Ok(json!({"before":before,"after":after,"ram_ns":elapsed,"bytes":65536}));
        }
        if mode != "step" {
            return Ok(before);
        }
        let watch = bus.watch()?;
        require(
            watch[..3].iter().all(|v| v >> 31 == 0) && watch[3] & ((1 << 30) | (1 << 18)) != 0,
            "active watchdog",
        )?;
        let record = match control {
            Some(exchange) => super::step::controlled(&mut bus, Some(exchange))?,
            None => super::step::step(&mut bus)?,
        };
        let after = bus.snapshot()?;
        verify(&after)?;
        require(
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
    bus.write(0x10, 0)?;
    require(bus.read(0x10)? == 0, "dmactive not released")?;
    result.map(|mut record| {
        record["usb"] = json!({"exchanges":bus.exchanges,"ns":bus.usb_ns,"max_ns":bus.max_ns});
        record
    })
}

pub fn inspect(intf: &nusb::Interface, target: &str) -> Result<Value> {
    let mut bus = Link::connect(intf)?;
    let ids = bus.chain()?;
    eprintln!("JTAG chain {ids:08x?}");
    let mut cores = Vec::new();
    match target {
        "esp32s3" if ids == [0x120034e5; 2] => {
            for core in 0..2 {
                let id = bus.xtensa(core, 0x1e, 32, 0)?;
                require(id == ids[core as usize], "incorrect TAP selection")?;
                let power = bus.xtensa(core, 9, 8, 0)?;
                cores.push(json!({"core":core,"idcode":id,"power":power}));
            }
        }
        "esp32c3" if ids == [0x00005c25, 0] => cores.push(json!({"core":0,"idcode":ids[0]})),
        _ => return Err("unexpected ESP TAP chain".into()),
    }
    require(bus.chain()? == ids, "TAP chain changed")?;
    Ok(json!({"target":target,"cores":cores}))
}

pub fn c3_step(
    binding: &super::binding::Binding,
    intf: &nusb::Interface,
    control: Option<&mut super::step::Control<'_>>,
) -> Result<Value> {
    use super::step::Hart;
    let mut bus = Link::riscv(intf, false, true)?;
    require(bus.read(0x10)? == 0, "debug active")?;
    super::cdc::run(binding, |port| {
        port.clear_input()?;
        let first = super::cdc::heartbeat(port)?;
        let next = super::cdc::heartbeat(port)?;
        require(
            first[0] == 0x4333524d
                && next[0] == first[0]
                && first[1].checked_add(1) == Some(next[1])
                && first[2] != next[2]
                && first[3] == 0
                && next[3] == 0,
            "wrong C3 fixture",
        )?;
        bus.write(0x10, 1)?;
        let result = (|| {
            bus.running()?;
            let a = bus.c3_heart()?;
            let watch = bus.watch()?;
            require(
                watch[..3].iter().all(|v| v >> 31 == 0)
                    && watch[3] & 0xc0000000 != 0
                    && a != bus.c3_heart()?,
                "C3 watchdog or heartbeat",
            )?;
            let record = super::step::run(&mut bus, control, super::step::Fixture::C3)?;
            require(
                record["held"] == json!(watch)
                    && record["stepped"] == json!(watch)
                    && watch == bus.watch()?,
                "watchdog changed",
            )?;
            Ok::<_, Box<dyn std::error::Error>>(record)
        })();
        require(!bus.stopped()?, "C3 exit not running")?;
        bus.write(0x10, 0)?;
        require(bus.read(0x10)? == 0, "C3 DM release")?;
        let record = result?;
        let last = super::cdc::heartbeat(port)?;
        require(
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
    policy: crate::riscv::Policy,
    control: &mut super::step::Control<'_>,
) -> Result<Value> {
    with_running(intf, policy.target, |bus| {
        super::step::application(bus, policy, control)
    })
}
pub fn interactive(
    intf: &nusb::Interface,
    access: crate::riscv::Access,
    control: &mut dyn FnMut(&Value) -> Option<crate::riscv::Op>,
) -> Result<Value> {
    with_running(intf, access.target, |bus| {
        let mut report = super::step::interactive(bus, access, control)?;
        report["idcode"] = json!(bus.idcode);
        Ok(report)
    })
}
fn with_running(
    intf: &nusb::Interface,
    target: crate::riscv::Target,
    run: impl FnOnce(&mut Link) -> Result<Value>,
) -> Result<Value> {
    use super::step::Hart;
    let c3 = target == crate::riscv::Target::Esp32c3;
    let mut bus = Link::riscv(intf, false, c3)?;
    require(bus.read(0x10)? == 0, "debug already active")?;
    bus.write(0x10, 1)?;
    let result = (|| {
        bus.running()?;
        let watch = bus.watch()?;
        let mask = if c3 {
            0xc0000000
        } else {
            (1 << 30) | (1 << 18)
        };
        require(
            watch[..3].iter().all(|v| v >> 31 == 0) && watch[3] & mask != 0,
            "active watchdog",
        )?;
        let mut report = run(&mut bus)?;
        require(
            report["watch"] == json!(watch) && bus.watch()? == watch,
            "watchdog changed",
        )?;
        bus.running()?;
        report["running"] = json!(true);
        Ok(report)
    })();
    require(!bus.stopped()?, "inspect halted application")?;
    bus.write(0x10, 0)?;
    require(bus.read(0x10)? == 0, "DM release")?;
    result
}
