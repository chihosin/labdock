use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Policy {
    pub target: Target,
    pub breakpoint: u32,
    pub steps: u8,
    pub address: u32,
    pub words: u8,
}

#[derive(Clone, Copy, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Target {
    Esp32c3,
    Esp32c6,
}

impl Policy {
    pub fn name(self) -> &'static str {
        self.target.name()
    }
    pub fn valid(self) -> bool {
        let ram = self.target.ram();
        (0x42000000..0x42400000).contains(&self.breakpoint)
            && self.breakpoint.is_multiple_of(2)
            && (1..=16).contains(&self.steps)
            && (1..=64).contains(&self.words)
            && self.address.is_multiple_of(4)
            && ram.contains(&self.address)
            && self.address + u32::from(self.words) * 4 <= ram.end
    }
}

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Region {
    pub address: u32,
    pub length: u32,
}

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Access {
    pub target: Target,
    #[serde(default)]
    pub registers: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub halt_only: bool,
    pub write: Option<Region>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Op {
    Step,
    Continue,
    Interrupt,
    Poll,
    Detach,
    Breakpoint { address: u32, enabled: bool },
    Read { address: u32, length: u32 },
    Write { address: u32, bytes: Vec<u8> },
    Register { index: u8, value: u32 },
}

impl Target {
    pub fn ram(self) -> std::ops::Range<u32> {
        match self {
            Self::Esp32c3 => 0x3fc80000..0x3fce0000,
            Self::Esp32c6 => 0x40800000..0x40880000,
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Self::Esp32c3 => "esp32c3",
            Self::Esp32c6 => "esp32c6",
        }
    }
}

impl Access {
    pub fn valid(self) -> bool {
        if self.halt_only {
            return !self.registers && self.write.is_none();
        }
        self.write.is_none_or(|r| {
            r.address.is_multiple_of(4)
                && r.length.is_multiple_of(4)
                && self.readable(r.address, r.length)
        })
    }
    pub fn readable(self, address: u32, length: u32) -> bool {
        let ram = self.target.ram();
        length > 0 && ram.contains(&address) && length <= ram.end - address
    }
    pub fn allows(self, op: &Op, running: bool) -> bool {
        if self.halt_only {
            return matches!(op, Op::Detach);
        }
        let code = |pc: u32| pc.is_multiple_of(2) && (0x42000000..0x42400000).contains(&pc);
        match op {
            Op::Detach => true,
            Op::Interrupt | Op::Poll => running,
            _ if running => false,
            Op::Step | Op::Continue => true,
            Op::Breakpoint { address, .. } => code(*address),
            Op::Read { address, length } => self.readable(*address, *length),
            Op::Write { address, bytes } => self.write.is_some_and(|r| {
                !bytes.is_empty()
                    && bytes.len() <= 4096
                    && *address >= r.address
                    && address
                        .checked_add(bytes.len() as u32)
                        .zip(r.address.checked_add(r.length))
                        .is_some_and(|(end, limit)| end <= limit)
            }),
            Op::Register { index, value } => {
                self.registers && ((1..=31).contains(index) || (*index == 32 && code(*value)))
            }
        }
    }
}

pub(crate) fn decision(state: &serde_json::Value, cmd: &serde_json::Value) -> Option<Op> {
    if cmd.as_object()?.len() != 8
        || cmd["v"] != 1
        || ["instance_id", "grant", "nonce", "stop", "seq", "core"]
            .iter()
            .any(|k| state[*k] != cmd[*k])
    {
        return None;
    }
    let op: Op = serde_json::from_value(cmd["command"].clone()).ok()?;
    (serde_json::to_value(&op).ok()? == cmd["command"]).then_some(op)
}

#[test]
fn repeated_instruction_and_extra_fields_are_rejected() {
    use serde_json::json;
    let mut state =
        json!({"instance_id":"i","grant":"g","nonce":"n","stop":2,"seq":4,"core":0,"v":1});
    let mut cmd = state.clone();
    cmd["command"] = json!({"op":"step"});
    assert_eq!(decision(&state, &cmd), Some(Op::Step));
    state["seq"] = json!(5);
    assert_eq!(decision(&state, &cmd), None);
    cmd["seq"] = json!(5);
    cmd["command"]["address"] = json!(1);
    assert_eq!(decision(&state, &cmd), None);
}
