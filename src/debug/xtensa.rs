use crate::Result;

use serde_json::{Value, json};

pub(crate) fn progress(a: [u32; 4], b: [u32; 4]) -> Result<()> {
    if a[0] == 0x5333524d
        && a[0] == b[0]
        && a[1].checked_add(1) == Some(b[1])
        && a[2] != b[2]
        && a[3] != b[3]
    {
        Ok(())
    } else {
        Err("S3 heartbeat or boot sequence changed".into())
    }
}
#[test]
fn both_cores_must_advance_without_reboot() {
    let a = [0x5333524d, 3, 1, 2];
    for v in [
        [0x5333524d, 1, 5, 6],
        [0x5333524d, 4, 1, 6],
        [0x5333524d, 4, 5, 2],
        [0x4333524d, 4, 5, 6],
    ] {
        assert!(progress(a, v).is_err());
    }
    assert!(progress(a, [0x5333524d, 4, 5, 6]).is_ok());
}
#[derive(PartialEq, Debug, Clone, Copy)]
pub(crate) enum Command {
    Step(usize),
    Detach,
}

pub(crate) fn decision(frame: &Value, reply: &Value) -> Option<Command> {
    let command = &reply["command"];
    if *reply
        != json!({"v":1,"instance_id":frame["instance_id"],"grant":frame["grant"],"nonce":frame["nonce"],"command":command})
    {
        return None;
    }
    let stop = &frame["stop"];
    if *command == json!({"op":"detach","stop":stop}) {
        return Some(Command::Detach);
    }
    let i = command["core"].as_u64()? as usize;
    if i < 2
        && *command == json!({"op":"step","stop":stop,"core":i})
        && frame["issued"][i].as_u64()? < frame["steps"][i].as_u64()?
    {
        return Some(Command::Step(i));
    }
    None
}

pub(crate) fn valid_pair(data: &Value) -> bool {
    data["running"] == true
        && data["steps"] == json!([0, 0])
        && data["idcodes"] == json!([0x120034e5, 0x120034e5])
        && data["restored_dcr"].as_array().is_some_and(|a| {
            a.len() == 2
                && a.iter().all(|v| {
                    v.as_u64()
                        .is_some_and(|n| n <= u32::MAX as u64 && n & 0x00130007 == 0)
                })
        })
        && data["cores"].as_array().is_some_and(|a| {
            a.len() == 2
                && a.iter().enumerate().all(|(id, v)| {
                    v["core"] == id
                        && v["prid"] == [0xcdcd, 0xabab][id]
                        && v["cause"] == 32
                        && word(&v["pc"])
                        && word(&v["sp"])
                        && word(&v["ps"])
                        && v["windowbase"].as_u64().is_some_and(|x| x < 16)
                        && v["windowstart"].as_u64().is_some_and(|x| x < 65536)
                })
        })
}

fn word(v: &Value) -> bool {
    v.as_u64().is_some_and(|v| v <= u32::MAX as u64)
}

fn valid_registers(v: &Value) -> bool {
    word(&v["ps"])
        && v["windowbase"].as_u64().is_some_and(|x| x < 16)
        && v["windowstart"].as_u64().is_some_and(|x| x < 65536)
        && v["registers"]
            .as_array()
            .is_some_and(|r| r.len() == 16 && r[1] == v["sp"] && r.iter().all(word))
        && v["spill"].as_array().is_some_and(|r| {
            (4..=64).contains(&r.len()) && r.len().is_multiple_of(4) && r.iter().all(word)
        })
}

pub(super) fn valid_stop(s: &Value, core: u8, steps: u32) -> bool {
    core <= 1
        && s["target"] == "esp32s3"
        && s["sp"]
            .as_u64()
            .is_some_and(|n| n >= 16 && n.is_multiple_of(16))
        && s["core"] == core
        && s["steps"] == steps
        && s["prid"] == if core == 0 { 0xcdcd } else { 0xabab }
        && valid_registers(s)
        && word(&s["pc"])
        && s["cause"] == if s["stop"] == 1 { 32 } else { 1 }
}

pub(crate) fn valid_snapshot(v: &Value, id: usize, count: u8) -> bool {
    qualified(v, id as u8)
        && v["core"] == id
        && valid_registers(v)
        && v["cause"] == if count == 0 { 32 } else { 1 }
        && v["watch"].as_array().is_some_and(|r| r.iter().all(word))
}

pub(crate) fn qualified(v: &Value, id: u8) -> bool {
    let (Some(pc), Some(sp), Some(prid), Some(ps), Some(w)) = (
        v["pc"].as_u64(),
        v["sp"].as_u64(),
        v["prid"].as_u64(),
        v["ps"].as_u64(),
        v["watch"].as_array(),
    ) else {
        return false;
    };
    let Some(watch) = w.iter().map(Value::as_u64).collect::<Option<Vec<_>>>() else {
        return false;
    };
    watch.len() == 4
        && watch[..3].iter().all(|v| v >> 31 == 0)
        && watch[3] & 0xc0000000 != 0
        && ps & 15 < 6
        && matches!((id, prid), (0, 0xcdcd) | (1, 0xabab))
        && match id {
            0 => {
                (0x3fc8f590..=0x3fc90580).contains(&sp)
                    && sp.is_multiple_of(16)
                    && ((0x42000000..0x42020000).contains(&pc)
                        || (0x40374000..0x40380000).contains(&pc))
            }
            1 => {
                sp == 0x3fc925d0 && matches!(pc, 0x40374aaf | 0x40374ab1 | 0x40374ab3 | 0x40374ab6)
            }
            _ => false,
        }
}
#[test]
fn sibling_or_active_watchdog_blocks_step() {
    let mut v = serde_json::json!({"pc":0x40374aaf,"sp":0x3fc925d0,"prid":0xabab,"ps":5,"watch":[0,0,0,1073741824]});
    assert!(qualified(&v, 1));
    assert!(!qualified(&v, 0));
    v["prid"] = serde_json::json!(0x2000);
    assert!(!qualified(&v, 1));
    v["prid"] = serde_json::json!(0xabab);
    let mut main = v.clone();
    main["prid"] = serde_json::json!(0xcdcd);
    main["sp"] = serde_json::json!(0x3fc90510);
    assert!(qualified(&main, 0));
    for sp in [0x3fc8f580, 0x3fc90511, 0x3fc90590] {
        main["sp"] = serde_json::json!(sp);
        assert!(!qualified(&main, 0));
    }
    v["watch"][1] = serde_json::json!(2147483648u32);
    assert!(!qualified(&v, 1));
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
