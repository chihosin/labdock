use crate::hex;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::fmt::Write;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Artifact {
    pub format: String,
    pub address: Option<u64>,
    pub size: u64,
    pub sha256: String,
}

pub struct Manifest {
    pub files: Vec<Artifact>,
    pub total: u64,
    pub options: Value,
    pub fingerprint: String,
}

fn canonical(value: &Value, bytes: &mut String) {
    match value {
        Value::Object(obj) => {
            bytes.push('{');
            let mut keys: Vec<_> = obj.keys().collect();
            keys.sort_unstable();
            for (n, key) in keys.into_iter().enumerate() {
                if n > 0 {
                    bytes.push_str(", ")
                }
                canonical(&json!(key), bytes);
                bytes.push_str(": ");
                canonical(&obj[key], bytes);
            }
            bytes.push('}');
        }
        Value::Array(items) => {
            bytes.push('[');
            for (n, item) in items.iter().enumerate() {
                if n > 0 {
                    bytes.push_str(", ")
                }
                canonical(item, bytes);
            }
            bytes.push(']');
        }
        other => {
            for unit in other.to_string().encode_utf16() {
                if unit >= 127 {
                    write!(bytes, "\\u{unit:04x}").unwrap()
                } else {
                    bytes.push(unit as u8 as char)
                }
            }
        }
    }
}

pub(super) fn fingerprint(
    interface: &str,
    files: &Value,
    options: &Value,
) -> Result<String, &'static str> {
    if !files.is_array()
        || !options.is_object()
        || options.get("interface").is_some()
        || options.get("files").is_some()
    {
        return Err("invalid fingerprint fields");
    }
    let mut payload = options.clone();
    payload["interface"] = json!(interface);
    payload["files"] = files.clone();
    let mut text = String::new();
    canonical(&payload, &mut text);
    Ok(hex(&Sha256::digest(text.as_bytes())))
}

impl Manifest {
    pub fn parse(msg: &Value) -> Result<Self, &'static str> {
        let interface = msg["interface"].as_str().ok_or("invalid")?;
        let probe = interface == "probe-fixture";
        let target = msg["target"].as_str().ok_or("invalid")?;
        if if msg["purpose"] == "managed_r2" {
            target != "nrf54l15" || !interface.starts_with("serial-")
        } else if msg["purpose"] == "managed_esp" {
            !matches!(target, "esp32s3" | "esp32c3") || !interface.starts_with("serial-")
        } else if probe {
            target != "nrf54l"
        } else {
            !matches!(
                target,
                "esp32" | "esp32s2" | "esp32s3" | "esp32c3" | "esp32c6" | "esp32h2"
            )
        } {
            return Err("unsupported");
        }
        let mut options = json!({"target":target});
        for (name, default, max) in [
            ("frequency", 4_000_000, 50_000_000),
            ("baudrate", 460800, 4_000_000),
        ] {
            let n = msg
                .get(name)
                .map_or(Some(default), Value::as_u64)
                .filter(|n| (50..=max).contains(n))
                .ok_or("invalid")?;
            options[name] = json!(n);
        }
        for key in ["halt", "erase_all", "cmsis_dap_limit_packets"] {
            if key == "cmsis_dap_limit_packets" && msg.get(key).is_none() {
                continue;
            }
            let enabled = msg
                .get(key)
                .map_or(Some(false), Value::as_bool)
                .ok_or("invalid")?;
            if enabled {
                return Err("unsupported");
            }
            options[key] = json!(enabled);
        }
        if let Some(md5) = msg.get("previous_md5") {
            if !matches!(msg["purpose"].as_str(), Some("managed_c6" | "managed_esp"))
                || msg.get("rewrite_matching").is_some()
                || !md5.as_str().is_some_and(|v| {
                    v.len() == 32
                        && v.bytes()
                            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
                })
            {
                return Err("invalid");
            }
            options["previous_md5"] = md5.clone();
        }
        if let Some(rewrite) = msg.get("rewrite_matching") {
            if msg["purpose"] != "managed_c6" || rewrite != true {
                return Err("unsupported");
            }
            options["rewrite_matching"] = json!(true)
        }
        let array = msg["files"]
            .as_array()
            .filter(|f| (1..=16).contains(&f.len()))
            .ok_or("invalid")?;
        let mut files = Vec::new();
        let mut ranges = Vec::new();
        let mut total = 0u64;
        for item in array {
            let file: Artifact = serde_json::from_value(item.clone()).map_err(|_| "invalid")?;
            if file.size == 0
                || file.size > (128 << 20) - total
                || file.sha256.len() != 64
                || !file
                    .sha256
                    .bytes()
                    .all(|c| c.is_ascii_digit() || matches!(c, b'a'..=b'f'))
            {
                return Err("invalid");
            }
            match (file.format.as_str(), file.address) {
                ("bin", Some(addr)) if addr <= (1u64 << 32) - file.size => {
                    ranges.push((addr, addr + file.size))
                }
                ("hex" | "elf", None) if probe => return Err("unsupported"),
                _ => return Err("invalid"),
            }
            total += file.size;
            files.push(file);
        }
        ranges.sort_unstable();
        if ranges.windows(2).any(|w| w[0].1 > w[1].0) {
            return Err("invalid");
        }
        let fingerprint = fingerprint(interface, &json!(files), &options)?;
        Ok(Self {
            files,
            total,
            options,
            fingerprint,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn matches_python_even_for_surrogate_pairs() {
        let vectors: Value =
            serde_json::from_str(include_str!("../../tests/vectors/v1/contracts.json")).unwrap();
        for task in vectors["tasks"].as_array().unwrap() {
            let mut bytes = String::new();
            canonical(&task["payload"], &mut bytes);
            assert_eq!(bytes, task["canonical"]);
            assert_eq!(hex(&Sha256::digest(bytes.as_bytes())), task["fingerprint"]);
        }
    }
    #[test]
    fn rejects_range_overlap_and_overflow() {
        let mut msg = json!({"interface":"probe-fixture","target":"nrf54l","files":[
            {"format":"bin","address":0,"size":128<<20,"sha256":"a".repeat(64)}]});
        assert!(Manifest::parse(&msg).is_ok());
        msg["files"][0]["size"] = json!((128 << 20) + 1);
        assert!(Manifest::parse(&msg).is_err());
        msg["files"][0]["size"] = json!(1);
        msg["files"][0]["address"] = json!(1u64 << 32);
        assert!(Manifest::parse(&msg).is_err());
        msg["files"][0]["address"] = json!(4);
        let item = msg["files"][0].clone();
        msg["files"].as_array_mut().unwrap().push(item);
        assert!(Manifest::parse(&msg).is_err());
    }
}
#[test]
fn r2_upload_scope() {
    let mut msg = json!({"interface":"serial-board","purpose":"managed_r2","target":"nrf54l15","files":[{"address":0x110000,"size":16,"format":"bin","sha256":"a".repeat(64)}]});
    assert!(Manifest::parse(&msg).is_ok());
    msg["purpose"] = json!("managed_c6");
    assert!(Manifest::parse(&msg).is_err());
}
