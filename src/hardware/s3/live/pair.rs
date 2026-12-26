use super::*;

pub(in crate::hardware) fn dual(
    binding: &Binding,
    intf: &nusb::Interface,
    limits: [u8; 2],
    control: impl FnMut(Value) -> Option<Command>,
) -> Result<Value> {
    let mut link = Link::connect(intf)?;
    let ids = link.chain()?;
    check(ids == [0x120034e5; 2], "not dual S3")?;
    cdc::run(binding, |port| {
        port.clear_input()?;
        let first = cdc::heartbeat(port)?;
        let second = cdc::heartbeat(port)?;
        progress(first, second)?;
        let mut result = session(&mut Pair::new(&mut link), limits, control)?;
        check(link.chain()? == ids, "S3 chain changed")?;
        let last = cdc::heartbeat(port)?;
        progress(second, last)?;
        result["heartbeats"] = json!([first, second, last]);
        result["idcodes"] = json!(ids);
        Ok(result)
    })
}

// Immediate register capture for other firmware. No stack reads, CDC traffic,
// single stepping or controller round trip while the two cores are halted.
pub(in crate::hardware) fn dual_snapshot(intf: &nusb::Interface) -> Result<Value> {
    let mut link = Link::connect(intf)?;
    let ids = link.chain()?;
    check(ids == [0x120034e5; 2], "not dual S3")?;
    let mut pair = Pair::new(&mut link);
    let capture: Result<_> = (|| {
        pair.halt()?;
        let mut cores = Vec::new();
        for id in 0..2 {
            pair.both_stopped()?;
            pair.states[id].uncertain = true;
            let v = pair.core(id).scratch(|cpu| {
                let pc = cpu.special(182)?;
                let ps = cpu.special(198)?;
                let cause = cpu.special(233)?;
                let prid = cpu.special(235)?;
                let windowbase = cpu.special(72)?;
                let windowstart = cpu.special(73)?;
                let sp = cpu.reg(1)?;
                Ok(json!({"core":id,"pc":pc,"sp":sp,"ps":ps,"prid":prid,
                    "windowbase":windowbase,"windowstart":windowstart,"cause":cause}))
            })?;
            pair.states[id].uncertain = false;
            cores.push(v);
        }
        pair.both_stopped()?;
        Ok(cores)
    })();
    let restored = pair.release()?;
    let cores = capture?;
    check(link.chain()? == ids, "S3 chain changed")?;
    let result = json!({"running":true,"restored_dcr":restored,"idcodes":ids,
        "cores":cores,"steps":[0,0]});
    check(valid_pair(&result), "unexpected S3 stop")?;
    Ok(result)
}

trait Target {
    fn halt(&mut self) -> Result<()>;
    fn snapshot(&mut self, id: usize) -> Result<Value>;
    fn step(&mut self, id: usize) -> Result<()>;
    fn release(&mut self) -> Result<[u32; 2]>;
}

fn session(
    target: &mut impl Target,
    limits: [u8; 2],
    mut control: impl FnMut(Value) -> Option<Command>,
) -> Result<Value> {
    check(limits.iter().all(|v| *v <= 16), "invalid S3 budget")?;
    let mut issued = [0u8; 2];
    let mut previous: Option<(usize, [Value; 2])> = None;
    let capture: Result<bool> = (|| {
        target.halt()?;
        loop {
            let cores = [target.snapshot(0)?, target.snapshot(1)?];
            for i in 0..2 {
                check(valid_snapshot(&cores[i], i, issued[i]), "invalid S3 stop")?;
            }
            check(cores[0]["watch"] == cores[1]["watch"], "watchdog mismatch")?;
            if let Some((selected, saved)) = previous.take() {
                let other = selected ^ 1;
                check(
                    cores[other] == saved[other] && cores[selected]["pc"] != saved[selected]["pc"],
                    "sibling or step changed",
                )?;
            }
            let stop = 1 + issued[0] + issued[1];
            let frame = json!({"target":"esp32s3","event":"stopped","stop":stop,"cores":cores,"steps":limits,"issued":issued});
            match control(frame) {
                Some(Command::Detach) => return Ok(false),
                Some(Command::Step(i)) if i < 2 && issued[i] < limits[i] => {
                    target.step(i)?;
                    issued[i] += 1;
                    previous = Some((i, cores));
                }
                _ => return Ok(true),
            }
        }
    })();
    // On loss, release both known, unmodified stops. Never repeat an
    // uncertain step or resume a core with unconfirmed scratch state.
    let dcr = target.release()?;
    let abandoned = capture?;
    Ok(
        json!({"running":true,"restored_dcr":dcr,"steps":issued,"abandoned":abandoned,
        "stop":1+issued[0]+issued[1]}),
    )
}

#[derive(Default, Clone, Copy)]
struct State {
    powered: bool,
    isolated: Option<(u32, u32)>,
    requested: bool,
    uncertain: bool,
}

struct Pair<'a> {
    link: &'a mut Link,
    states: [State; 2],
}
impl<'a> Pair<'a> {
    fn new(link: &'a mut Link) -> Self {
        Self {
            link,
            states: [State::default(); 2],
        }
    }
    fn core(&mut self, id: usize) -> Core<'_> {
        Core {
            link: self.link,
            id: id as u8,
        }
    }
    fn both_stopped(&mut self) -> Result<()> {
        check(
            self.core(0).stopped()? && self.core(1).stopped()?,
            "S3 stop lost",
        )
    }
    fn restore(&mut self, id: usize) -> Result<u32> {
        let state = self.states[id];
        check(!state.uncertain, "unknown core state, reconcile")?;
        let mut cpu = self.core(id);
        if state.requested {
            if cpu.stopped()? {
                cpu.resume()?;
            }
            check(!cpu.stopped()?, "S3 still stopped")?;
            cpu.write(DCR_CLEAR, 1)?;
        }
        if let Some((dcr, links)) = state.isolated {
            if links != 0 {
                cpu.write(DCR_SET, links)?;
            }
            check(
                cpu.read(DCR_SET)? == dcr && !cpu.stopped()?,
                "S3 restore unconfirmed",
            )?;
        }
        if state.powered {
            cpu.link.xtensa(cpu.id, 8, 8, 0)?;
        }
        Ok(state.isolated.map_or(0, |s| s.0))
    }
}
impl Target for Pair<'_> {
    fn halt(&mut self) -> Result<()> {
        let mut configs = [(0, 0); 2];
        // Establish running entry on both before modifying either DCR.
        for (id, config) in configs.iter_mut().enumerate() {
            check(
                self.link.xtensa(id as u8, 9, 8, 0)? & 7 == 7,
                "inactive S3 core",
            )?;
            self.states[id].powered = true;
            self.link.xtensa(id as u8, 8, 8, 7)?;
            self.link.xtensa(id as u8, 8, 8, 0x87)?;
            let mut cpu = self.core(id);
            let dcr = cpu.read(DCR_SET)?;
            *config = (dcr, isolation(dcr, cpu.status()?)?);
        }
        for (id, (dcr, links)) in configs.into_iter().enumerate() {
            self.states[id].isolated = Some((dcr, links));
            let mut cpu = self.core(id);
            if links != 0 {
                cpu.write(DCR_CLEAR, links)?;
            }
            check(
                cpu.read(DCR_SET)? == dcr & !links && !cpu.stopped()?,
                "isolation failed",
            )?;
        }
        for id in [0, 1] {
            self.states[id].requested = true;
            self.core(id).write(DCR_SET, 3)?;
        }
        for id in [0, 1] {
            self.core(id).wait()?;
        }
        Ok(())
    }
    fn snapshot(&mut self, id: usize) -> Result<Value> {
        self.both_stopped()?;
        self.states[id].uncertain = true;
        let mut cpu = self.core(id);
        let mut state = cpu.snapshot()?;
        self.states[id].uncertain = false;
        check(qualified(&state, id as u8), "unexpected S3 fixture")?;
        self.states[id].uncertain = true;
        state["spill"] = self.core(id).spill(&state)?;
        self.states[id].uncertain = false;
        Ok(state)
    }
    fn step(&mut self, id: usize) -> Result<()> {
        self.both_stopped()?;
        self.states[id].uncertain = true;
        self.core(id).step()?;
        self.states[id].uncertain = false;
        self.both_stopped()
    }
    fn release(&mut self) -> Result<[u32; 2]> {
        let second = self.restore(1);
        let first = self.restore(0);
        Ok([first?, second?])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[derive(Default)]
    struct Fake {
        steps: [u8; 2],
        log: Vec<&'static str>,
        fault: &'static str,
    }
    impl Target for Fake {
        fn halt(&mut self) -> Result<()> {
            self.log.push("halt");
            check(self.fault != "halt", "second core unavailable")
        }
        fn snapshot(&mut self, i: usize) -> Result<Value> {
            let n = self.steps[i];
            let sp = [0x3fc90510u32, 0x3fc925d0][i];
            let mut regs = [0u32; 16];
            regs[1] = sp;
            if i == 1 && self.steps[0] != 0 && self.fault == "sibling" {
                regs[4] += 1;
            }
            Ok(
                json!({"core":i,"prid":([0xcdcd,0xabab][i]),"pc":([0x40374a80u32,0x40374aaf][i]+u32::from(n)*2),
                "ps":5,"watch":[0,0,0,0x80000000u32],"cause":if n==0{32}else{1},
                "registers":regs,"sp":sp,"windowbase":0,"windowstart":1,"spill":[0,0,0,0]}),
            )
        }
        fn step(&mut self, i: usize) -> Result<()> {
            self.log.push(["step0", "step1"][i]);
            self.steps[i] += 1;
            check(self.fault != "lost", "step delivery unknown")
        }
        fn release(&mut self) -> Result<[u32; 2]> {
            self.log.push("release");
            check(self.fault != "release", "restore failed")?;
            Ok([0x600000; 2])
        }
    }
    #[test]
    fn paired_stops_and_per_core_limits() {
        for last in [
            Some(Command::Detach),
            None,
            Some(Command::Step(1)),
            Some(Command::Step(2)),
        ] {
            let mut target = Fake::default();
            let mut ops = [Some(Command::Step(1)), Some(Command::Step(0)), last].into_iter();
            let result = session(&mut target, [1, 1], |frame| {
                assert_eq!(
                    frame["issued"],
                    json!(match frame["stop"].as_u64().unwrap() {
                        1 => [0, 0],
                        2 => [0, 1],
                        3 => [1, 1],
                        _ => panic!(),
                    })
                );
                ops.next().unwrap()
            })
            .unwrap();
            assert_eq!(target.log, ["halt", "step1", "step0", "release"]);
            assert_eq!(result["abandoned"], last != Some(Command::Detach));
            assert_eq!(result["running"], true);
        }
    }
    #[test]
    fn incomplete_operation_never_replays_or_claims_success() {
        for fault in ["halt", "lost", "sibling", "release"] {
            let mut target = Fake {
                fault,
                ..Default::default()
            };
            let mut steps = [Command::Step(0), Command::Step(1), Command::Detach].into_iter();
            assert!(session(&mut target, [1, 1], |_| steps.next()).is_err());
            assert_eq!(target.log.last(), Some(&"release"));
            assert_eq!(
                target.steps,
                [u8::from(fault != "halt"), u8::from(fault == "release")]
            );
        }
    }
    #[test]
    fn step_must_bind_both_stop_and_authority() {
        let frame = json!({"instance_id":"service","grant":"grant","nonce":"once","issued":[0,0],"steps":[0,1],"stop":1});
        let msg = json!({"v":1,"instance_id":"service","grant":"grant","nonce":"once","command":{"op":"step","core":1,"stop":1}});
        assert_eq!(decision(&frame, &msg), Some(Command::Step(1)));
        for key in ["grant", "nonce", "instance_id", "extra"] {
            let mut bad = msg.clone();
            bad[key] = json!("different");
            assert!(decision(&frame, &bad).is_none());
        }
        for cmd in [
            json!({"op":"step","core":0,"stop":1}),
            json!({"op":"step","core":1,"stop":2}),
            json!({"op":"detach","core":0,"stop":1}),
        ] {
            let mut bad = msg.clone();
            bad["command"] = cmd;
            assert!(decision(&frame, &bad).is_none());
        }
    }
}
