use crate::hex;
use serde_json::Value;

pub(super) fn valid(s: &Value, core: u8, steps: u32) -> bool {
    core <= 1
        && s["target"] == "esp32s3"
        && s["sp"]
            .as_u64()
            .is_some_and(|n| n >= 16 && n.is_multiple_of(16))
        && s["spill"].as_array().is_some_and(|r| {
            (4..=64).contains(&r.len()) && r.len().is_multiple_of(4) && r.iter().all(word)
        })
        && s["core"] == core
        && s["steps"] == steps
        && s["prid"] == if core == 0 { 0xcdcd } else { 0xabab }
        && s["windowbase"].as_u64().is_some_and(|v| v < 16)
        && s["windowstart"].as_u64().is_some_and(|v| v <= 65535)
        && s["registers"]
            .as_array()
            .is_some_and(|r| r.len() == 16 && r[1] == s["sp"] && r.iter().all(word))
        && word(&s["pc"])
        && word(&s["ps"])
        && s["cause"] == if s["stop"] == 1 { 32 } else { 1 }
}

fn word(v: &Value) -> bool {
    v.as_u64().is_some_and(|v| v <= u32::MAX as u64)
}

fn register(s: &Value, n: usize) -> Option<u32> {
    let v = match n {
        0 | 144 => &s["pc"],
        1..=64 => {
            let base = s["windowbase"].as_u64()? as usize * 4;
            &s["registers"][(n - 1 + 64 - base) % 64]
        }
        69 => &s["windowbase"],
        70 => &s["windowstart"],
        73 | 151 => &s["ps"],
        167 => &s["cause"],
        169 => &s["prid"],
        212..=227 => &s["registers"][n - 212],
        _ => return None,
    };
    v.as_u64()?.try_into().ok()
}

pub(super) fn packet(s: &Value, number: Option<usize>) -> String {
    // Zephyr ESP32-S3 GDB has 228 raw registers. Q0 through Q7 are 128 bits.
    let mut data = String::new();
    let range = match number {
        Some(n) if n < 228 => n..=n,
        Some(_) => return "E01".into(),
        None => 0..=227,
    };
    for n in range {
        match register(s, n) {
            Some(value) => data.push_str(&hex(&value.to_le_bytes())),
            None => data.push_str(if (120..128).contains(&n) {
                "xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx"
            } else {
                "xxxxxxxx"
            }),
        }
    }
    data
}
