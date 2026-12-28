use serde::{Deserialize, Serialize};
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Command {
    Step,
    Register {
        index: u8,
        value: u32,
    },
    Write {
        address: u32,
        bytes: Vec<u8>,
    },
    StepSnapshot {
        request: u64,
        registers: Vec<u8>,
        reads: Vec<Range>,
    },
    Ram {
        request: u64,
        address: u32,
        length: u32,
    },
    Detach,
    Continue,
    Interrupt,
    Poll,
    Read {
        address: u32,
        length: u32,
    },
    Breakpoint {
        address: u32,
        enabled: bool,
    },
    Batch {
        reads: Vec<Range>,
    },
}
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Range {
    pub address: u32,
    pub length: u32,
}

const APP_RAM: std::ops::Range<u32> = 0x20000060..0x20040000;

pub(crate) fn readable(address: u32, length: u32) -> bool {
    (1..=4096).contains(&length)
        && address.checked_add(length).is_some_and(|end| {
            (address >= 0x1000 && end <= 0x180000)
                || (address >= APP_RAM.start && end <= APP_RAM.end)
        })
}
fn ranges(reads: &[Range]) -> bool {
    reads.len() <= 16
        && reads.iter().all(|r| readable(r.address, r.length))
        && reads.iter().map(|r| r.length).sum::<u32>() <= 4096
}
impl Command {
    pub fn request(&self) -> Option<u64> {
        match self {
            Self::Ram { request, .. } | Self::StepSnapshot { request, .. } => Some(*request),
            _ => None,
        }
    }
    pub fn allowed(&self, running: bool) -> bool {
        match self {
            Self::Detach => true,
            Self::Poll | Self::Interrupt => running,
            _ if running => false,
            Self::Read { address, length } => readable(*address, *length),
            Self::Batch { reads } => !reads.is_empty() && ranges(reads),
            Self::Ram {
                request,
                address,
                length,
            } => {
                *request != 0
                    && (1..=65536).contains(length)
                    && *address >= APP_RAM.start
                    && *address <= APP_RAM.end - length
            }
            Self::StepSnapshot {
                request,
                registers,
                reads,
            } => {
                *request != 0
                    && registers.len() <= 17
                    && registers
                        .iter()
                        .enumerate()
                        .all(|(i, n)| *n <= 16 && !registers[..i].contains(n))
                    && ranges(reads)
                    && reads.iter().all(|r| r.address >= APP_RAM.start)
            }
            Self::Breakpoint { address, .. } => address % 2 == 0 && readable(*address, 2),
            _ => true,
        }
    }
}

use serde_json::Value;

pub fn parse(frame: &Value, mut cmd: Value) -> Option<Command> {
    if cmd["core"] != 0 || cmd["stop"] != frame["stop"] {
        return None;
    }
    let fields = cmd.as_object_mut()?;
    fields.remove("core");
    fields.remove("stop");
    let command = Command::deserialize(&cmd).ok()?;
    if serde_json::to_value(&command).ok()? != cmd {
        return None;
    }
    command
        .allowed(frame["event"] == "running")
        .then_some(command)
}

pub fn decision(frame: &Value, cmd: &Value) -> Option<Command> {
    if cmd["v"] != 1 || cmd["grant"] != frame["grant"] || cmd["nonce"] != frame["nonce"] {
        return None;
    }
    let mut cmd = cmd.clone();
    for k in ["v", "grant", "nonce"] {
        cmd.as_object_mut()?.remove(k);
    }
    parse(frame, cmd)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn bound_stop_and_memory() {
        let frame = json!({"stop":2,"grant":"a","nonce":"b","event":"stopped"});
        let cmd = json!({"op":"step","v":1,"core":0,"stop":2,"grant":"a","nonce":"b"});
        assert_eq!(decision(&frame, &cmd), Some(Command::Step));
        for (key, val) in [
            ("nonce", json!("c")),
            ("stop", json!(1)),
            ("core", json!(1)),
            ("extra", json!(true)),
        ] {
            let mut bad = cmd.clone();
            bad[key] = val;
            assert_eq!(decision(&frame, &bad), None);
        }
        for (a, n) in [(0, 1), (0x2003ffff, 2), (0xe000edf0, 4), (u32::MAX, 5)] {
            assert!(!readable(a, n))
        }
        assert!(
            !Command::Batch {
                reads: vec![
                    Range {
                        address: 0x20000100,
                        length: 4096
                    };
                    2
                ]
            }
            .allowed(false)
        );
        assert!(!Command::Step.allowed(true));
    }
}

#[derive(Default, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Edits {
    #[serde(default)]
    pub registers: bool,
    pub write: Option<Range>,
}
impl Edits {
    pub fn valid(self) -> bool {
        self.write.is_none_or(|r| {
            r.address.is_multiple_of(4)
                && r.length.is_multiple_of(4)
                && r.length > 0
                && APP_RAM.contains(&r.address)
                && r.length <= APP_RAM.end - r.address
        })
    }
    pub fn permits(self, cmd: &Command) -> bool {
        match cmd {
            Command::Register { index, .. } => self.registers && *index <= 12,
            Command::Write { address, bytes } => {
                self.valid()
                    && self.write.is_some_and(|r| {
                        (1..=128).contains(&bytes.len())
                            && *address >= r.address
                            && address
                                .checked_add(bytes.len() as u32)
                                .is_some_and(|end| end <= r.address + r.length)
                    })
            }
            _ => true,
        }
    }
}

#[derive(clap::Args, Clone, Copy, Default, PartialEq)]
pub(crate) struct Policy {
    #[arg(skip)]
    pub edits: Edits,
    #[arg(
        long,
        requires = "grant",
        help = "Require a core already held by the R2 probe"
    )]
    pub from_halt: bool,
    #[arg(
        long,
        requires = "grant",
        conflicts_with = "reset_on_detach",
        help = "Keep the R2 core stopped after explicit detach"
    )]
    pub hold_on_detach: bool,
    #[arg(
        long,
        requires = "grant",
        help = "Request one R2 software reset only on explicit detach"
    )]
    pub reset_on_detach: bool,
}
impl Policy {
    pub fn action(self) -> &'static str {
        match (self.from_halt, self.hold_on_detach, self.reset_on_detach) {
            (false, false, false) => "session",
            (false, true, false) => "session_hold",
            (false, false, true) => "session_reset",
            (true, false, false) => "held_resume",
            (true, true, false) => "held_hold",
            (true, false, true) => "held_reset",
            _ => unreachable!(),
        }
    }
}

#[test]
fn framed_reads_may_end_exactly_at_ram_end() {
    for (address, length, valid) in [
        (0x2000005f, 2, false),
        (0x20000061, 65536, true),
        (0x20000061, 65537, false),
        (0x2003ffff, 1, true),
        (0x2003ffff, 2, false),
        (0x2003ffff, 0, false),
        (u32::MAX, 2, false),
    ] {
        let cmd = Command::Ram {
            request: 1,
            address,
            length,
        };
        assert_eq!(cmd.allowed(false), valid);
        assert!(!cmd.allowed(true));
    }
}

#[test]
fn r2_kmu_is_never_application_memory() {
    for address in [0x20000000, 0x20000050, 0x2000005c, 0x20000060, 0x2003fff0] {
        let ok = address >= 0x20000060;
        let r = Range { address, length: 4 };
        assert_eq!(readable(address, 4), ok);
        assert_eq!(Command::Batch { reads: vec![r] }.allowed(false), ok);
        assert_eq!(
            Command::Ram {
                address,
                length: 16,
                request: 1
            }
            .allowed(false),
            ok
        );
        assert_eq!(
            Edits {
                registers: false,
                write: Some(r)
            }
            .valid(),
            ok
        );
    }
}

pub(crate) fn measured_r2(variant: u32, cpuid: u32) -> bool {
    (variant, cpuid) == (0x41414330, 0x411fd210)
}

pub(crate) fn r2_op(reset: bool) -> &'static str {
    if reset { "r2-system-reset" } else { "r2-ficr" }
}

// A populated Nordic part field can also have revision zero. Only
// accept it on paths that verify the actual part through FICR.
pub(crate) fn accepts_target(id: u32, operation: &str) -> bool {
    match id {
        0x289 => true,
        0x201c0289 => operation != "r2-system-reset",
        0x001c0289 => matches!(operation, "r2-ficr" | "r2-digest" | "r2-program"),
        _ => false,
    }
}
pub(crate) fn validate_r2(obs: &Value, op: &str, reset: bool) -> crate::Result<()> {
    let watch: [u32; 4] = serde_json::from_value(obs["watch_before"].clone())?;
    let variant: u32 = serde_json::from_value(obs["variant"].clone())?;
    let cpu: u32 = serde_json::from_value(obs["cpuid"].clone())?;
    let entry: u32 = serde_json::from_value(obs["entry"].clone())?;
    let exit: u32 = serde_json::from_value(obs["exit"].clone())?;
    let cause: u32 = serde_json::from_value(obs["cause_before"].clone())?;
    let after: u32 = serde_json::from_value(obs["cause_after"].clone())?;
    if obs["operation"] != op
        || obs["ap_idr"] != 0x84770001u32
        || cpu & 0xff0ffff0 != 0x410fd210
        || matches!(variant, 0 | 0xffffffff | 0x41414142)
        || (!reset && cause != after)
        || (entry | exit) & 0xa0003 != 0
        || exit & (1 << 25) != 0
        || (reset && (!measured_r2(variant, cpu) || watch[0] != 0 || watch[2] != 0))
        || obs["dpidr"] != 0x6ba02477u32
        || !accepts_target(serde_json::from_value(obs["targetid"].clone())?, op)
        || ["initial_ctrl", "final_ctrl"].iter().any(|key| {
            obs[*key]
                .as_u64()
                .is_none_or(|v| v > u32::MAX as u64 || v & 0xfc0000b3 != 0)
        })
        || obs["part"] != 0x54b15
        || obs["ram_kib"] != 256
        || obs["rram_kib"] != 1524
        || obs["watch_after"] != serde_json::json!(watch)
        || obs["running"] != true
        || obs["system_reset"] != reset
        || obs["reset_seen"] != reset
        || obs["power_released"] != true
        || obs["disconnected"] != true
    {
        return Err("unconfirmed R2 identity, core or exit".into());
    }
    Ok(())
}
