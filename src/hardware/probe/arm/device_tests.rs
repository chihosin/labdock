use super::*;

struct Probe {
    bank: u8,
    power: u32,
    csw: u32,
    tar: u32,
    part: u32,
    reset: bool,
    calls: usize,
    lose: usize,
    closed: bool,
    writes: usize,
    core: u32,
    pc: u32,
    selected: u32,
    r3: u32,
    dcrdr: u32,
    scratch: u32,
    ram_writes: usize,
    lost_write: bool,
    steps: usize,
    lost_step: bool,
    watchdog: u32,
    fp: u32,
    cmp: [u32; 6],
    ignore_clear: bool,
    rram: [u8; 16],
    wen: u32,
    lines: usize,
    lose_line: bool,
    slot: Vec<u8>,
    corrupt: bool,
}

impl Probe {
    fn new() -> Self {
        Self {
            bank: 0,
            power: 0,
            csw: 0x23800052,
            tar: 0x20001234,
            part: 0x54b15,
            reset: false,
            calls: 0,
            lose: 0,
            closed: false,
            writes: 0,
            core: 0,
            pc: 0x1234,
            selected: 0,
            r3: 3,
            dcrdr: 0,
            scratch: 0x12345678,
            ram_writes: 0,
            lost_write: false,
            steps: 0,
            lost_step: false,
            watchdog: 0,
            fp: 0x10000060,
            cmp: [0; 6],
            ignore_clear: false,
            rram: [255; 16],
            wen: 0x2000,
            lines: 0,
            lose_line: false,
            slot: vec![],
            corrupt: false,
        }
    }
    fn exchange(&mut self, cmd: &[u8]) -> Result<Vec<u8>> {
        self.calls += 1;
        let mut r = vec![5, 1, 1];
        match cmd {
            [5, 0, 8, body @ ..] => {
                r[1] = 8;
                let mut i = 0;
                while i < body.len() {
                    assert_eq!(body[i], 5);
                    let a = u32::from_le_bytes(body[i + 1..i + 5].try_into()?);
                    if (0x20000100..0x20010100).contains(&a) {
                        assert_eq!(body[i + 5], 15);
                        r.extend(a.to_le_bytes());
                        i += 6;
                        continue;
                    }
                    if a < 0xec000 && self.slot.is_empty() {
                        assert_eq!(body[i + 5], 15);
                        let v = match a {
                            0x20000 => 0x96f3b83du32,
                            0x20008 => 0x800,
                            0x2000c => 16,
                            0x20810 => 0x286907,
                            0x20814 => 0x200010,
                            _ => 0,
                        };
                        r.extend(v.to_le_bytes());
                        i += 6;
                        continue;
                    }
                    let bytes = if a >= 0xec000 && self.slot.is_empty() {
                        let i = (a - 0xec000) as usize;
                        &mut self.rram[i..i + 4]
                    } else {
                        let i = if a < 0x10000 { a } else { a - 0x20000 } as usize;
                        &mut self.slot[i..i + 4]
                    };
                    match body[i + 5] {
                        15 => {
                            r.extend_from_slice(bytes);
                            i += 6
                        }
                        13 => {
                            assert_eq!(self.wen, 1);
                            bytes.copy_from_slice(&body[i + 6..i + 10]);
                            i += 10;
                            if i == 40 {
                                self.lines += 1;
                                if self.corrupt {
                                    bytes[3] ^= 1;
                                }
                                if self.lose_line {
                                    return Err("lost ack".into());
                                }
                            }
                        }
                        _ => panic!(),
                    }
                }
            }
            [4, 2, 150, 0, 0, 0] => r = vec![4, 0],
            [3] => {
                self.closed = true;
                r = vec![3, 0]
            }
            [5, 0, 1, 8, b @ (0 | 2 | 240), 0, 0, 0] => self.bank = *b,
            [5, 0, 1, 6] => {
                r.extend(if self.bank == 2 { 0x289u32 } else { self.power }.to_le_bytes())
            }
            [5, 0, 1, 4, 0, 0, 0, v @ (0 | 16 | 80)] => {
                assert_eq!(self.bank, 0);
                self.power = (u32::from(*v) * 3) << 24;
            }
            [5, 0, 1, 15] if self.bank == 240 => r.extend(0x84770001u32.to_le_bytes()),
            [5, 0, 1, req @ (1 | 5 | 13), data @ ..] => {
                assert_eq!((self.power, self.bank), (0xf0000000, 0));
                let v = u32::from_le_bytes(data.try_into()?);
                match req {
                    1 => self.csw = v,
                    5 => self.tar = v,
                    13 if self.tar == 0xe000edf0 => {
                        assert_eq!(v >> 16, 0xa05f);
                        self.core = match v & 15 {
                            0 => 0,
                            1 => 1,
                            3 => 0x30003,
                            11 => 0x3000b,
                            13 => {
                                assert_eq!(self.core, 0x3000b);
                                self.steps += 1;
                                self.pc += 2;
                                0x3000b
                            }
                            _ => panic!(),
                        };
                        if v & 4 != 0 && self.lost_step {
                            return Err("lost step".into());
                        }
                    }
                    13 if self.tar == 0x5004b500 => self.wen = v,
                    13 if self.tar == 0xe000edf8 => self.dcrdr = v,
                    13 if self.tar == 0xe000edf4 && v == 0x10003 => {
                        assert_ne!(self.core & 0x20000, 0);
                        self.r3 = self.dcrdr;
                    }
                    13 if self.tar == 0x20000100 => {
                        assert_ne!(self.core & 0x20000, 0);
                        self.ram_writes += 1;
                        self.scratch = v;
                        if self.lost_write {
                            return Err("lost write".into());
                        }
                    }
                    13 if self.tar == 0xe000edf4 => self.selected = v,
                    13 if self.tar == 0xe0002000 => self.fp = 0x10000060 | (v & 1),
                    13 if (0xe0002008..=0xe000201c).contains(&self.tar) => {
                        if v == 0 && self.ignore_clear {
                            self.ignore_clear = false;
                        } else {
                            self.cmp[((self.tar - 0xe0002008) / 4) as usize] = v;
                        }
                    }
                    _ => {
                        assert_eq!((self.tar, v), (0xe000ed0c, 0x05fa0004));
                        self.writes += 1;
                        self.reset = true;
                    }
                }
            }
            [5, 0, 1, req @ (3 | 7 | 15)] => {
                assert_eq!((self.power, self.bank), (0xf0000000, 0));
                let v = match req {
                    3 => self.csw,
                    7 => self.tar,
                    _ => {
                        assert_eq!(self.csw & 0x37, 2);
                        match self.tar {
                            0xffd080 => u32::MAX,
                            0xffc31c => self.part,
                            0xffc320 => 0x41414330,
                            0xffc328 => 256,
                            0xffc32c => 1524,
                            0xe000ed00 => 0x411fd210,
                            0xe000edf0 => {
                                if std::mem::take(&mut self.reset) {
                                    1 << 25
                                } else {
                                    self.core
                                }
                            }
                            0xe000edf8 => match self.selected {
                                3 => self.r3,
                                15 => self.pc,
                                16 => 0x01000000,
                                13 => 0x20010000,
                                r => r,
                            },
                            0x5004b500 => self.wen,
                            0x5004b400 => 1,
                            0x5004b10c => 0,
                            0x20000100 => self.scratch,
                            0xe0002000 => self.fp,
                            0xe0002008..=0xe000201c => {
                                self.cmp[((self.tar - 0xe0002008) / 4) as usize]
                            }
                            0x50108400 => self.watchdog,
                            0x50109400 | 0x5010850c | 0x5010950c | 0x5010e600 | 0xe000edfc => 0,
                            _ => panic!("unexpected read {:08x}", self.tar),
                        }
                    }
                };
                r.extend(v.to_le_bytes());
            }
            _ => r = super::tests::answer(cmd)?,
        }
        if self.calls == self.lose {
            Err("lost".into())
        } else {
            Ok(r)
        }
    }
}

#[test]
fn fixed_reads_then_optional_single_warm_reset() {
    for reset in [false, true] {
        let mut p = Probe::new();
        let r = inspect_target(|c| p.exchange(c), reset).unwrap();
        assert_eq!(p.writes, usize::from(reset));
        assert_eq!(
            (p.csw, p.tar, p.power, p.closed),
            (0x23800052, 0x20001234, 0, true)
        );
        assert_eq!(r["part"], 0x54b15);
        assert_eq!(r["system_reset"], reset);
        assert_eq!(r["power_released"], true);
    }
}
#[test]
fn mismatch_or_protected_ap_never_writes_target() {
    for protected in [true, false] {
        let mut p = Probe::new();
        if protected {
            p.csw &= !0x40
        } else {
            p.part = 0x54b10
        }
        assert!(inspect_target(|c| p.exchange(c), true).is_err());
        assert_eq!((p.writes, p.power, p.closed), (0, 0, true));
    }
}
#[test]
fn lost_transfer_does_not_replay_aircr() {
    let mut valid = Probe::new();
    inspect_target(|c| valid.exchange(c), true).unwrap();
    for lost in 1..=valid.calls {
        let mut p = Probe::new();
        p.lose = lost;
        assert!(
            inspect_target(|c| p.exchange(c), true).is_err(),
            "loss at {lost}"
        );
        assert!(p.closed && p.writes <= 1);
    }
}

#[test]
fn wrong_ap_type_stops_before_csw_and_releases_power() {
    let mut p = Probe::new();
    let r = inspect_target(
        |cmd| {
            if cmd == [5, 0, 1, 15] && p.bank == 240 {
                return Ok(vec![5, 1, 1, 5, 0, 0x77, 0x14]);
            }
            assert_ne!(cmd, [5, 0, 1, 3]);
            p.exchange(cmd)
        },
        true,
    );
    assert!(r.is_err());
    assert_eq!((p.writes, p.power, p.closed), (0, 0, true));
}

#[test]
fn ap_observer_only_reads_registers_after_bounded_wait_configuration() {
    let mut p = Probe::new();
    let mut configured = false;
    let state = inspect_ap(|cmd| {
        if cmd == [4, 2, 150, 0, 0, 0] {
            configured = true;
        }
        if let [5, 0, 1, reg, ..] = cmd
            && reg & 1 == 1
        {
            assert!(configured && reg & 2 == 2);
            assert!(p.bank == 240 || [3, 7].contains(reg));
        }
        p.exchange(cmd)
    })
    .unwrap();
    assert!(configured);
    assert_eq!(state["stable"], true);
    assert_eq!((p.power, p.closed), (0, true));
}
#[test]
fn exhausted_wait_on_reset_never_resubmits() {
    let mut p = Probe::new();
    assert!(
        inspect_target(
            |cmd| {
                let r = p.exchange(cmd)?;
                if cmd.starts_with(&[5, 0, 1, 13]) {
                    return Ok(vec![5, 1, 2]);
                }
                Ok(r)
            },
            true
        )
        .is_err()
    );
    assert_eq!((p.writes, p.power, p.closed), (1, 0, true));
}

#[test]
fn explicit_recovery_only_clears_dp_fault_then_releases_owned_power() {
    for initial in [0xf0000020u32, 0x30000020, 0x20, 0] {
        let mut p = Probe::new();
        p.power = initial;
        let mut cleared = 0;
        let state = release_debug(|cmd| {
            if cmd == [5, 0, 1, 0, 30, 0, 0, 0] {
                cleared += 1;
                p.power &= !0x20;
                return Ok(vec![5, 1, 1]);
            }
            if let [5, 0, 1, reg, ..] = cmd {
                assert_eq!(reg & 1, 0)
            }
            assert!(!cmd.starts_with(&[5, 0, 1, 4, 0, 0, 0, 80]));
            if cmd == [5, 0, 1, 4, 0, 0, 0, 16] {
                assert_eq!(initial, 0xf0000020);
            }
            p.exchange(cmd)
        })
        .unwrap();
        assert_eq!(state["initial_ctrl"], initial);
        assert_eq!(cleared, usize::from(initial != 0));
        assert_eq!((p.power, p.closed), (0, true));
    }
}

#[test]
fn no_release_before_matching_target_or_on_debug_reset() {
    for wrong in [true, false] {
        let mut p = Probe::new();
        p.power = if wrong { 0xf0000000 } else { 0xf4000000 };
        assert!(
            release_debug(|cmd| {
                assert!(!cmd.starts_with(&[5, 0, 1, 4]));
                if wrong && p.bank == 2 && cmd == [5, 0, 1, 6] {
                    return Ok(vec![5, 1, 1, 0, 0, 0, 0]);
                }
                p.exchange(cmd)
            })
            .is_err()
        );
    }
}

#[test]
fn secure_enabled_ahb_matches_pyocd_and_restores_nonsecure_entry() {
    let mut p = Probe::new();
    p.csw = 0x43800042;
    let mut words = 0;
    inspect_target(
        |cmd| {
            if cmd == [5, 0, 1, 15] && p.bank == 0 {
                words += 1;
                assert_eq!(p.csw, 0x03800042);
            }
            p.exchange(cmd)
        },
        false,
    )
    .unwrap();
    assert!(words >= 10);
    assert_eq!(p.csw, 0x43800042);
}

#[test]
fn no_secure_transfer_without_hardware_permission() {
    let mut p = Probe::new();
    p.csw = 0x43000042;
    assert!(
        inspect_target(
            |cmd| {
                if p.bank == 0 {
                    assert!(!cmd.starts_with(&[5, 0, 1, 1]));
                    assert_ne!(cmd, [5, 0, 1, 15]);
                }
                p.exchange(cmd)
            },
            true
        )
        .is_err()
    );
    assert_eq!((p.power, p.closed), (0, true));
}

#[test]
fn ap_fault_only_cleared_for_cleanup_and_never_retried() {
    let mut p = Probe::new();
    let mut attempted = 0;
    let mut cleared = 0;
    let err = inspect_target(
        |cmd| {
            if cmd == [5, 0, 1, 15] && p.bank == 0 {
                attempted += 1;
                p.power |= 0x20;
                return Ok(vec![5, 0, 4]);
            }
            if cmd == [5, 0, 1, 0, 30, 0, 0, 0] {
                cleared += 1;
                p.power &= !0x20;
                return Ok(vec![5, 1, 1]);
            }
            if p.power & 0x20 != 0 && cmd != [5, 0, 1, 6] && cmd != [3] {
                return Ok(vec![5, 0, 4]);
            }
            p.exchange(cmd)
        },
        true,
    )
    .unwrap_err();
    assert!(err.to_string().contains("0xffc31c"));
    assert_eq!(
        (attempted, cleared, p.writes, p.power, p.closed),
        (1, 1, 0, 0, true)
    );
    assert_eq!((p.csw, p.tar), (0x23800052, 0x20001234));
}

#[test]
fn powered_id_is_only_accepted_during_recovery_with_power_requested() {
    for initial in [0, 0xf0000000] {
        let mut p = Probe::new();
        p.power = initial;
        let result = release_debug(|cmd| {
            if p.bank == 2 && cmd == [5, 0, 1, 6] {
                return Ok(vec![5, 1, 1, 0x89, 2, 0x1c, 0x20]);
            }
            p.exchange(cmd)
        });
        assert_eq!(result.is_ok(), initial != 0);
        assert_eq!(p.power, 0);
    }
}

#[test]
fn reset_requires_the_measured_variant_and_cpu_revision() {
    for addr in [0xffc320, 0xe000ed00, 0x50108400, 0x50109400, 0xe000edfc] {
        let mut p = Probe::new();
        assert!(
            inspect_target(
                |cmd| {
                    if p.bank == 0 && p.tar == addr && cmd == [5, 0, 1, 15] {
                        let v: u32 = match addr {
                            0xffc320 => 0x41414242,
                            0xe000ed00 => 0x410fd214,
                            _ => 1,
                        };
                        let mut r = vec![5, 1, 1];
                        r.extend(v.to_le_bytes());
                        return Ok(r);
                    }
                    p.exchange(cmd)
                },
                true
            )
            .is_err()
        );
        assert_eq!((p.writes, p.power, p.closed), (0, 0, true));
    }
}

#[test]
fn post_reset_observer_checks_actual_power_not_revision() {
    for power in [0, 0xf0000000] {
        let mut p = Probe::new();
        p.power = power;
        let r = inspect_target(
            |cmd| {
                if p.bank == 2 && cmd == [5, 0, 1, 6] {
                    return Ok(vec![5, 1, 1, 0x89, 2, 0x1c, 0x20]);
                }
                if power != 0 {
                    assert!(!cmd.starts_with(&[5, 0, 1, 4]));
                }
                p.exchange(cmd)
            },
            false,
        );
        if power == 0 {
            let data = r.unwrap();
            assert_eq!(data["targetid"], 0x201c0289);
            assert_eq!(data["initial_ctrl"], 0);
            assert_eq!(data["final_ctrl"], 0);
        } else {
            assert!(r.is_err());
        }
        assert_eq!(p.writes, 0);
    }
}

#[test]
fn r2_plain_continue_only_halts_resumes_and_selects_registers_for_read() {
    use crate::debug::arm::Command::{Continue, Detach, Interrupt};
    let mut probe = Probe::new();
    let mut controls = vec![];
    let mut commands = [Continue, Interrupt, Detach].into_iter();
    let result = session(
        |packet| {
            if let [5, 0, 1, 13, bytes @ ..] = packet {
                let value = u32::from_le_bytes(bytes.try_into()?);
                match probe.tar {
                    0xe000edf0 => controls.push(value),
                    0xe000edf4 => assert!(matches!(value, 0..=16 | 0x1b | 0x1d)),
                    address => panic!("unexpected write at {address:#x}"),
                }
            }
            assert!(!packet.starts_with(&[5, 0, 8]));
            probe.exchange(packet)
        },
        Default::default(),
        |frame| {
            let cmd = commands.next().unwrap();
            assert_eq!(frame["event"] == "running", cmd == Interrupt);
            Some(cmd)
        },
    )
    .unwrap();
    assert_eq!(result["stops"], 2);
    assert_eq!(result["writes"], 0);
    assert_eq!(
        controls,
        [0xa05f0003, 0xa05f0001, 0xa05f0003, 0xa05f0001, 0xa05f0000]
    );
}

#[test]
fn interactive_r2_repeated_stops_and_cleanup() {
    use crate::debug::arm::Command::*;
    let mut p = Probe::new();
    let mut calls = 0;
    let data = session(
        |c| p.exchange(c),
        Default::default(),
        |frame| {
            calls += 1;
            assert_eq!(frame["registers"][15], frame["pc"]);
            Some(match calls {
                1 => {
                    assert_eq!(frame["stop"], 1);
                    Read {
                        address: 0x20000101,
                        length: 2,
                    }
                }
                2 => {
                    assert_eq!(frame["data"], "5634");
                    Step
                }
                3 => {
                    assert_eq!(frame["pc"], 0x1236);
                    Step
                }
                4 => {
                    assert_eq!(frame["stop"], 3);
                    Breakpoint {
                        address: 0x1234,
                        enabled: true,
                    }
                }
                _ => Detach,
            })
        },
    )
    .unwrap();
    assert_eq!(data["power_released"], true);
    assert_eq!(
        (p.steps, p.pc, p.power, p.core, p.fp, p.cmp),
        (2, 0x1238, 0, 0, 0x10000060, [0; 6])
    );
}
#[test]
fn interactive_r2_blocks_unsafe_entry_and_never_replays_step() {
    use crate::debug::arm::Command::Step;
    for entry in 0..4 {
        let mut p = Probe::new();
        match entry {
            0 => p.part = 0,
            1 => p.watchdog = 1,
            2 => p.core = 0x30003,
            _ => p.lost_step = true,
        }
        assert!(session(|c| p.exchange(c), Default::default(), |_| Some(Step)).is_err());
        assert_eq!(p.steps, usize::from(entry == 3));
        assert_eq!(p.core, if entry >= 2 { 0x30003 } else { 0 });
        assert!(p.closed && p.power == 0)
    }
}

#[test]
fn recovery_reset_rejects_watchdog_or_foreign_cpu() {
    for scenario in 0..3 {
        let mut p = Probe::new();
        if scenario == 1 {
            p.watchdog = 1;
        }
        if scenario == 2 {
            p.part = 0;
        }
        let result = reset(|cmd| {
            if p.bank == 2 && cmd == [5, 0, 1, 6] {
                return Ok(vec![5, 1, 1, 0x89, 2, 0x1c, 0x20]);
            }
            p.exchange(cmd)
        });
        assert_eq!(p.writes, usize::from(scenario == 0));
        assert_eq!(result.is_ok(), scenario == 0);
        assert!(p.closed && p.power == 0)
    }
}
#[test]
fn rram_bound_preimage_readback_and_lost_ack() {
    use sha2::{Digest, Sha256};
    let blank = crate::hex(&Sha256::digest([255u8; 16]));
    for scenario in 0..4 {
        let mut p = Probe::new();
        if scenario == 1 {
            p.rram[0] = 0;
        }
        if scenario == 2 {
            p.lose_line = true;
        }
        if scenario == 3 {
            p.rram = [9; 16];
        }
        let result = program(|c| p.exchange(c), 0xec000, &[9; 16], &blank);
        assert_eq!(p.lines, usize::from(matches!(scenario, 0 | 2)));
        assert_eq!((p.wen, p.power, p.core, p.closed), (0x2000, 0, 0, true));
        if scenario == 0 || scenario == 3 {
            assert_eq!(result.unwrap()["changed"], scenario == 0);
            assert_eq!(p.rram, [9; 16]);
        } else {
            assert!(result.is_err())
        }
    }
}
#[test]
fn r2_exit_reset_requires_clean_detach_and_grant() {
    for granted in [false, true] {
        for detach in [false, true] {
            let mut p = Probe::new();
            let data = session(
                |c| p.exchange(c),
                crate::debug::arm::Policy {
                    reset_on_detach: granted,
                    ..Default::default()
                },
                |_| detach.then_some(crate::debug::arm::Command::Detach),
            )
            .unwrap();
            assert_eq!(p.writes, usize::from(granted && detach));
            assert_eq!(data["abandoned"], !detach);
            assert_eq!(data["exit"]["reset_seen"], granted && detach);
            assert_eq!(p.core, if detach { 0 } else { 0x30003 });
        }
    }
}

#[test]
fn digest_scope_never_halts_or_exposes_bytes() {
    use sha2::{Digest, Sha256};
    let mut p = Probe::new();
    let result = digest(
        |cmd| {
            assert!(cmd.len() != 8 || cmd[3] != 13);
            p.exchange(cmd)
        },
        16,
        false,
    )
    .unwrap();
    assert_eq!(
        result["sha256"],
        crate::hex(&Sha256::digest([
            0x3du8, 0xb8, 0xf3, 0x96, 0, 0, 0, 0, 0, 8, 0, 0, 16, 0, 0, 0
        ]))
    );
    assert_eq!(result["address"], 0x20000);
    assert_eq!(result["size"], 16);
    assert!(result.get("bytes").is_none() && p.closed && p.power == 0);
    for n in [0, 15, 0xd0010, u32::MAX] {
        assert!(digest(|_| panic!(), n, false).is_err())
    }
}

#[test]
fn r2_hold_loss_and_authorized_reentry() {
    use crate::debug::arm::{Command, Policy};
    let mut p = Probe::new();
    let report = session(|c| p.exchange(c), Policy::default(), |_| None).unwrap();
    assert_eq!(report["exit"]["running"], false);
    assert_eq!(p.core, 0x30003);
    assert!(session(|c| p.exchange(c), Policy::default(), |_| panic!()).is_err());
    let mut policy = Policy {
        from_halt: true,
        hold_on_detach: true,
        ..Default::default()
    };
    let held = session(|c| p.exchange(c), policy, |_| Some(Command::Detach)).unwrap();
    assert_eq!(held["exit"]["running"], false);
    assert_eq!(p.core, 0x30003);
    policy.hold_on_detach = false;
    let resumed = session(|c| p.exchange(c), policy, |_| Some(Command::Detach)).unwrap();
    assert_eq!(resumed["exit"]["running"], true);
    assert_eq!((p.core, p.steps, p.writes), (0, 0, 0));
}

#[test]
fn framed_ram_trims_partial_lines_and_preserves_stop() {
    use crate::debug::arm::Command;
    use base64::{Engine, engine::general_purpose::STANDARD};
    let mut p = Probe::new();
    let cases = [(0x20000103, 1), (0x2000010f, 4098), (0x20000101, 65535)];
    let mut i = 0;
    session(
        |c| p.exchange(c),
        Default::default(),
        |state| {
            assert_eq!(state["stop"], 1);
            if i > 0 {
                let (address, length) = cases[i - 1];
                let chunks = state["chunks"].as_array().unwrap();
                let bytes: Vec<u8> = chunks
                    .iter()
                    .flat_map(|s| STANDARD.decode(s.as_str().unwrap()).unwrap())
                    .collect();
                let expected: Vec<_> = (address..address + length)
                    .map(|a: u32| (a & !3).to_le_bytes()[(a % 4) as usize])
                    .collect();
                assert_eq!(bytes, expected);
                assert_eq!(chunks.len(), expected.len().div_ceil(4096));
            }
            let Some(&(address, length)) = cases.get(i) else {
                return Some(Command::Detach);
            };
            i += 1;
            Some(Command::Ram {
                request: i as u64,
                address,
                length,
            })
        },
    )
    .unwrap();
    assert_eq!(p.steps, 0);
}

#[test]
fn snapshot_orders_registers_and_ram_without_a_second_step() {
    use crate::debug::arm::{Command, Range};
    let mut p = Probe::new();
    let mut rounds = 0;
    session(
        |c| p.exchange(c),
        Default::default(),
        |state| {
            rounds += 1;
            Some(match rounds {
                1 => Command::StepSnapshot {
                    request: 1,
                    registers: vec![15, 13],
                    reads: vec![Range {
                        address: 0x20000101,
                        length: 2,
                    }],
                },
                2 => {
                    assert_eq!(
                        state["data"],
                        json!({"request":1,"registers":[0x1236,0x20010000],"reads":["5634"]})
                    );
                    Command::Ram {
                        request: 2,
                        address: 0x20000100,
                        length: 65536,
                    }
                }
                _ => {
                    assert_eq!(state["data"]["size"], 65536);
                    assert_eq!(state["chunks"].as_array().unwrap().len(), 16);
                    assert_eq!(state["stop"], 2);
                    Command::Detach
                }
            })
        },
    )
    .unwrap();
    assert_eq!(p.steps, 1)
}

fn application(v: u8, end: usize) -> Vec<u8> {
    use sha2::{Digest, Sha256};
    let mut app = vec![0u8; end];
    app[..4].copy_from_slice(&0x96f3b83du32.to_le_bytes());
    app[9] = 8;
    app[12..16].copy_from_slice(&((end - 0x800) as u32).to_le_bytes());
    app[0x800..0x804].copy_from_slice(&0x20010000u32.to_le_bytes());
    app[0x804..0x808].copy_from_slice(&0x20809u32.to_le_bytes());
    app[0x80f] = v;
    let hash = Sha256::digest(&app);
    app.extend([7, 0x69, 40, 0, 16, 0, 32, 0]);
    app.extend(hash);
    app.extend([255; 8]);
    app
}

#[test]
fn sparse_writes_reach_the_final_slot_line_in_order() {
    use sha2::{Digest, Sha256};
    let image = application(1, 0xd0000 - 48);
    let mut p = Probe::new();
    p.slot = image.clone();
    let offsets = [0x3f0, 0x400, 0x800, 0xcfff0];
    for offset in offsets {
        p.slot[offset] ^= 1;
    }
    let previous = crate::hex(&Sha256::digest(&p.slot));
    let mut addresses = Vec::new();
    program(
        |packet| {
            if let [5, 0, 8, 5, a, b, c, d, 13, ..] = packet {
                addresses.push(u32::from_le_bytes([*a, *b, *c, *d]));
            }
            p.exchange(packet)
        },
        0x20000,
        &image,
        &previous,
    )
    .unwrap();
    assert_eq!(addresses, offsets.map(|i| 0x20000 + i as u32));
    assert_eq!(p.slot, image);
    assert_eq!(p.lines, offsets.len());
}

#[test]
fn application_resets_only_after_complete_readback() {
    use sha2::{Digest, Sha256};
    let old = application(1, 0x810);
    let new = application(2, 0x810);
    let preimage = crate::hex(&Sha256::digest(&old));
    // The old trailer ends on the very last byte of the slot. A 16-byte
    // transfer starting at its final 8 bytes would cross the slot boundary.
    let mut p = Probe::new();
    p.slot = vec![0; 0xd0000];
    p.slot[..0x810].copy_from_slice(&old[..0x810]);
    p.slot[12..16].copy_from_slice(&0xcf7d8u32.to_le_bytes());
    p.slot[0xcffd8..].copy_from_slice(&old[0x810..0x838]);
    let prior = crate::hex(&Sha256::digest(&p.slot[..new.len()]));
    program(|cmd| p.exchange(cmd), 0x20000, &new, &prior).unwrap();
    assert_eq!(&p.slot[..new.len()], new);
    for scenario in ["ok", "no_change", "reset", "stale", "lost_ack", "readback"] {
        let mut p = Probe::new();
        p.slot = old.clone();
        match scenario {
            "lost_ack" => p.lose_line = true,
            "readback" => p.corrupt = true,
            "stale" => p.slot[0x80f] = 9,
            "no_change" | "reset" => p.slot = new.clone(),
            _ => (),
        }
        let result = program(
            |cmd| {
                if matches!(scenario, "no_change" | "reset") {
                    assert!(!cmd.starts_with(&[5, 0, 1, 13]), "unexpected target write");
                    if scenario == "reset" && cmd.starts_with(&[5, 0, 8, 5]) {
                        p.reset = true;
                    }
                }
                p.exchange(cmd)
            },
            0x20000,
            &new,
            &preimage,
        );
        assert_eq!((p.power, p.closed, p.wen), (0, true, 0x2000));
        assert_eq!(p.writes, usize::from(scenario == "ok"));
        match scenario {
            "ok" | "no_change" => {
                let result = result.unwrap();
                assert_eq!(result["changed"], scenario == "ok");
                assert_eq!(p.slot, new);
                assert_eq!(p.core, 0);
            }
            "stale" | "reset" => {
                assert!(result.is_err());
                assert_eq!((p.lines, p.core), (0, 0));
            }
            _ => {
                assert!(result.unwrap_err().to_string().contains("keep halted"));
                assert_eq!(p.core, 0x30003);
                assert_eq!(p.lines, if scenario == "lost_ack" { 1 } else { 4 });
            }
        }
    }
}

#[test]
fn r2_edits_preserve_neighbors_and_hold_on_unconfirmed_store() {
    use crate::debug::arm::{Command, Edits, Policy, Range};
    for lost in [false, true] {
        let mut p = Probe::new();
        p.lost_write = lost;
        let policy = Policy {
            edits: Edits {
                registers: true,
                write: Some(Range {
                    address: 0x20000100,
                    length: 4,
                }),
            },
            ..Default::default()
        };
        let mut actions = [
            Command::Register {
                index: 3,
                value: 0x5a7c,
            },
            Command::Write {
                address: 0x20000101,
                bytes: vec![0x67, 0x45],
            },
            Command::Detach,
        ]
        .into_iter();
        let result = session(
            |cmd| p.exchange(cmd),
            policy,
            |frame| {
                assert_eq!(frame["stop"], 1);
                if frame["reason"] == "register" {
                    assert_eq!(frame["registers"][3], 0x5a7c);
                }
                actions.next()
            },
        );
        assert_eq!(
            (p.ram_writes, p.r3, p.scratch, p.writes),
            (1, 0x5a7c, 0x12456778, 0)
        );
        if lost {
            assert!(result.is_err());
            assert_eq!(p.core, 0x30003);
        } else {
            assert_eq!(result.unwrap()["writes"], 2);
            assert_eq!(p.core, 0);
        }
    }
}
#[test]
fn r2_without_edits_refuses_store_before_swd_dispatch() {
    use crate::debug::arm::{Command, Policy};
    let mut p = Probe::new();
    let result = session(
        |cmd| p.exchange(cmd),
        Policy::default(),
        |_| {
            Some(Command::Write {
                address: 0x20000100,
                bytes: vec![0xff],
            })
        },
    );
    assert!(result.is_err());
    assert_eq!((p.scratch, p.ram_writes, p.writes), (0x12345678, 0, 0));
}

#[test]
fn r2_multiple_fpb_slots_are_independent_and_cleaned() {
    use crate::debug::arm::Command::*;
    let mut p = Probe::new();
    let mut replies = vec![];
    let mut ops = vec![];
    for n in [0, 1, 2, 3, 4, 5, 3, 6] {
        ops.push(Breakpoint {
            address: 0x1234 + 2 * n,
            enabled: true,
        });
    }
    ops.push(Breakpoint {
        address: 0x1236,
        enabled: false,
    });
    ops.push(Breakpoint {
        address: 0x1240,
        enabled: true,
    });
    ops.push(Step);
    let mut iter = ops.into_iter();
    let report = session(
        |c| p.exchange(c),
        Default::default(),
        |f| {
            replies.push(f.clone());
            Some(iter.next().unwrap_or(Detach))
        },
    )
    .unwrap();
    assert_eq!(replies[0]["breakpoint_capacity"], 6);
    assert_eq!(
        replies[7]["breakpoints"],
        json!([0x1234, 0x1236, 0x1238, 0x123a, 0x123c, 0x123e])
    );
    assert_eq!(replies[8]["data"], false);
    assert_eq!(replies[9]["breakpoints"].as_array().unwrap().len(), 5);
    assert_eq!(replies[10]["data"], true);
    assert_eq!(replies[11]["pc"], 0x1236);
    assert_eq!(report["stops"], 2);
    assert_eq!(p.fp & 1, 0);
    assert_eq!(p.cmp, [0; 6]);
}

#[test]
fn r2_rejects_occupied_comparator_bank_without_modification() {
    use crate::debug::arm::Command;
    let mut p = Probe::new();
    p.cmp[3] = 0x1235;
    let mut ops = [
        Command::Breakpoint {
            address: 0x1100,
            enabled: true,
        },
        Command::Detach,
    ]
    .into_iter();
    session(
        |c| p.exchange(c),
        Default::default(),
        |frame| {
            assert_eq!(frame["breakpoint_capacity"], 0);
            if frame.get("data").is_some() {
                assert_eq!(frame["data"], false);
            }
            ops.next()
        },
    )
    .unwrap();
    assert_eq!(p.cmp, [0, 0, 0, 0x1235, 0, 0]);
    assert_eq!(p.fp & 1, 0);
}

#[test]
fn r2_unconfirmed_removal_still_cleans_owned_comparator() {
    use crate::debug::arm::Command::*;
    let mut p = Probe::new();
    p.ignore_clear = true;
    let mut ops = [true, false].into_iter();
    let result = session(
        |c| p.exchange(c),
        Default::default(),
        |_| {
            ops.next().map(|enabled| Breakpoint {
                address: 0x1234,
                enabled,
            })
        },
    );
    assert!(result.is_err());
    assert!(!p.ignore_clear);
    assert_eq!(p.fp & 1, 0);
    assert_eq!(p.cmp, [0; 6]);
}

#[test]
fn devkit_inspection_requires_exact_id_idle_dp_and_part() {
    for (id, part, power, ok) in [
        (0x001c0289u32, 0x54b15, 0x40, true),
        (0x101c0289, 0x54b15, 0x40, false),
        (0x001c0289, 0x54b15, 0xf0000040, false),
        (0x001c0289, 0x54b10, 0x40, false),
    ] {
        let mut p = Probe::new();
        p.part = part;
        p.power = power;
        let result = inspect_target(
            |cmd| {
                if p.bank == 2 && cmd == [5, 0, 1, 6] {
                    let mut r = vec![5, 1, 1];
                    r.extend(id.to_le_bytes());
                    return Ok(r);
                }
                p.exchange(cmd)
            },
            false,
        );
        assert_eq!(result.is_ok(), ok);
        if ok {
            crate::debug::arm::validate_r2(&result.unwrap(), "r2-ficr", false).unwrap();
        }
        assert!(p.closed);
        assert_eq!(p.writes, 0);
    }
}

#[test]
fn standalone_image_is_bound_to_vector_boot_config_and_preimage() {
    use sha2::{Digest, Sha256};
    let mut image = vec![0; 256];
    image[..4].copy_from_slice(&0x20002000u32.to_le_bytes());
    image[4..8].copy_from_slice(&0x81u32.to_le_bytes());
    for fault in ["none", "protected", "bad_pc", "stale", "readback"] {
        let mut p = Probe::new();
        p.slot = vec![0xff; 256];
        let hash = crate::hex(&Sha256::digest(&p.slot));
        let mut input = image.clone();
        match fault {
            "bad_pc" => input[4] = 0x80,
            "stale" => p.slot[0] = 0,
            "readback" => p.corrupt = true,
            _ => (),
        }
        let mut exchange = |cmd: &[u8]| {
            if fault == "protected" && p.tar == 0xffd080 && cmd == [5, 0, 1, 15] {
                return Ok(vec![5, 1, 1, 0, 0, 0, 0]);
            }
            p.exchange(cmd)
        };
        let digest = digest(&mut exchange, 256, true);
        if fault == "protected" {
            assert!(digest.is_err());
        } else {
            let data = digest.unwrap();
            assert_eq!(data["address"], 0);
            assert_eq!(data["sha256"] == hash, fault != "stale");
        }
        let r = program(exchange, 0, &input, &hash);
        assert_eq!((p.power, p.closed, p.wen), (0, true, 0x2000));
        match fault {
            "none" => {
                assert_eq!(r.unwrap()["reset"], true);
                assert_eq!(p.slot, image);
                assert_eq!(p.core, 0);
            }
            "readback" => {
                assert!(r.unwrap_err().to_string().contains("keep halted"));
                assert_eq!(p.core, 0x30003);
            }
            _ => {
                assert!(r.is_err());
                assert_eq!((p.lines, p.writes, p.core), (0, 0, 0));
            }
        }
    }
}
