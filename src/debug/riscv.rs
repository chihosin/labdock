use crate::Result;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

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

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct C6Fixture {
    pub count: u32,
    pub(crate) watch: [u32; 4],
    pub samples: u8,
    pub step: bool,
    #[serde(default)]
    pub compare_reads: bool,
}

pub(crate) fn validate_c6(data: &Value, stepped: bool) -> Result<()> {
    let operation = &data["operation"];
    let before = &operation["before"];
    let policy = C6Fixture {
        count: serde_json::from_value(before["count"].clone())?,
        watch: serde_json::from_value(before["watch"].clone())?,
        samples: 1,
        step: stepped,
        compare_reads: false,
    };
    if data["abandoned"] != false {
        return Err("unconfirmed C6 release".into());
    }
    policy.check(&data["exit"])?;
    if stepped {
        policy.validate_reply("step", operation)
    } else {
        policy.check(before)?;
        policy.check(&operation["after"])?;
        let step = &operation["step"];
        if step["detached"] != true
            || step["held"] != before["watch"]
            || step["stepped"] != before["watch"]
        {
            return Err("unconfirmed C6 detach".into());
        }
        Ok(())
    }
}

impl C6Fixture {
    pub fn valid(&self) -> bool {
        (1..=100).contains(&self.samples)
            && (!self.compare_reads || (!self.step && self.samples.is_multiple_of(2)))
    }
    pub(crate) fn validate_reply(&self, op: &str, data: &Value) -> Result<()> {
        match op {
            "open" | "exit" => self.check(data),
            "ping" => Ok(()),
            "read" | "packed"
                if data["count"] == self.count
                    && data["errors"] == 0
                    && data["heartbeat"].is_u64() =>
            {
                Ok(())
            }
            "step" => {
                self.check(&data["before"])?;
                self.check(&data["after"])?;
                let step = &data["step"];
                let [a, b]: [u32; 2] = serde_json::from_value(step["a0"].clone())?;
                let sp: u32 = serde_json::from_value(step["sp"].clone())?;
                let ram = step["ram"].as_array().ok_or("missing RAM")?;
                if step["pc"] != json!([0x42002d48, 0x42002d4c])
                    || step["cause"] != 4
                    || step["ra"] != 0x42000018
                    || !(0x4080ad60..0x4080bd60).contains(&sp)
                    || b != a.wrapping_add(1)
                    || step["held"] != json!(self.watch)
                    || step["stepped"] != json!(self.watch)
                    || ram.len() != 64
                    || ram
                        .iter()
                        .enumerate()
                        .any(|(i, v)| v != (0xc6000000u32 ^ (i as u32).wrapping_mul(0x9e3779b9)))
                {
                    return Err("unverified instruction".into());
                }
                Ok(())
            }
            _ => Err("invalid fixture result".into()),
        }
    }

    pub fn check(&self, state: &Value) -> Result<()> {
        if state["count"] != self.count
            || state["watch"] != json!(self.watch)
            || state["reset_status"] != 0
            || state["reset"] != 0
            || state["errors"] != 0
            || !matches!((state["heartbeat"][0].as_u64(),state["heartbeat"][1].as_u64()),(Some(a),Some(b)) if a<b)
        {
            return Err("fixture state changed".into());
        }
        Ok(())
    }
}

#[test]
fn stale_counter_watchdog_or_error_blocks_fixture() {
    let policy = C6Fixture {
        count: 17,
        watch: [0, 0, 0, 1 << 18],
        samples: 2,
        step: true,
        compare_reads: false,
    };
    let state = json!({"watch":policy.watch,"count":17,"errors":0,"reset":0,"reset_status":0,"heartbeat":[20,21]});
    assert!(policy.check(&state).is_ok());
    assert!(policy.valid());
    for (k, v) in [
        ("count", json!(1)),
        ("watch", json!([1, 0, 0, 1 << 18])),
        ("errors", json!(1)),
        ("reset", json!(3)),
        ("reset_status", json!(1)),
        ("heartbeat", json!([20, 20])),
    ] {
        let mut bad = state.clone();
        bad[k] = v;
        assert!(policy.check(&bad).is_err());
    }
}
