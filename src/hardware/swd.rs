pub(super) mod target;
use crate::Result;
use serde_json::{Value, json};
use std::time::{Duration, Instant};
pub(super) use target::{inspect_ap, inspect_target, release_debug};

const DPIDR: u32 = 0x6ba02477;
const SELECT_SWD: [u8; 19] = [
    0x12, 136, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x9e, 0xe7, 0xff, 0xff, 0xff, 0xff, 0xff,
    0xff, 0xff, 0,
];
const ONE: [u8; 4] = [5, 0, 1, 2];
const EIGHT: [u8; 11] = [5, 0, 8, 2, 2, 2, 2, 2, 2, 2, 2];

fn check(reply: &[u8], cmd: u8, status: u8) -> Result<()> {
    if !reply.starts_with(&[cmd, status]) {
        return Err("CMSIS-DAP command failed".into());
    }
    Ok(())
}

fn ids(reply: &[u8], n: u8) -> Result<()> {
    let bytes = reply
        .get(3..3 + usize::from(n) * 4)
        .ok_or("short SWD response")?;
    if !reply.starts_with(&[5, n, 1])
        || bytes
            .as_chunks::<4>()
            .0
            .iter()
            .any(|v| u32::from_le_bytes(*v) != DPIDR)
    {
        return Err("SWD transfer failed or unexpected DPIDR".into());
    }
    Ok(())
}

fn connected(
    mut send: impl FnMut(&[u8]) -> Result<Vec<u8>>,
    action: impl FnOnce(&mut Transfer<'_>) -> Result<Value>,
) -> Result<Value> {
    let result = (|| {
        check(&send(&[2, 1])?, 2, 1)?;
        for cmd in [
            &[0x11, 0, 9, 0x3d, 0][..],
            &[4, 0, 0, 0, 0, 0],
            &[0x13, 0],
            &SELECT_SWD,
        ] {
            check(&send(cmd)?, cmd[0], 0)?;
        }
        ids(&send(&ONE)?, 1)?;
        action(&mut send)
    })();
    if !matches!(send(&[3]),Ok(reply) if check(&reply,3,0).is_ok()) {
        return Err("SWD disconnect uncertain, reconcile before reuse".into());
    }
    result
}

pub(super) fn identify(send: impl FnMut(&[u8]) -> Result<Vec<u8>>) -> Result<Value> {
    connected(send, |send| {
        let until = Instant::now() + Duration::from_secs(2);
        let mut trials = Vec::new();
        for packets in [8, 1, 1, 8].into_iter().cycle().take(32) {
            let request = if packets == 1 { &EIGHT[..] } else { &ONE[..] };
            let start = Instant::now();
            for _ in 0..packets {
                if Instant::now() >= until {
                    return Err("SWD observation deadline".into());
                }
                ids(&send(request)?, request[2])?;
            }
            let ns = start.elapsed().as_nanos();
            trials.push(json!({"packets":packets,"ns":ns}));
        }
        Ok(
            json!({"operation":"r2-swd-id","dpidr":DPIDR,"requested_hz":4000000,"reads_per_trial":8,"trials":trials,"disconnected":true}),
        )
    })
}

pub(super) type Transfer<'a> = dyn FnMut(&[u8]) -> Result<Vec<u8>> + 'a;

fn bank(send: &mut Transfer<'_>, select: u8) -> Result<()> {
    let r = send(&[5, 0, 1, 8, select, 0, 0, 0])?;
    if !r.starts_with(&[5, 1, 1]) {
        return Err("DP bank selection failed".into());
    }
    Ok(())
}
fn dp_word(send: &mut Transfer<'_>) -> Result<u32> {
    let r = send(&[5, 0, 1, 6])?;
    if !r.starts_with(&[5, 1, 1]) || r.len() < 7 {
        return Err("DP read failed".into());
    }
    Ok(u32::from_le_bytes(r[3..7].try_into()?))
}
fn target_id(send: &mut Transfer<'_>) -> Result<u32> {
    let word = bank(send, 2).and_then(|_| dp_word(send));
    bank(send, 0).map_err(|_| "unknown DP bank, reconcile")?;
    word
}
fn target(send: &mut Transfer<'_>, observe: bool) -> Result<(u32, u32)> {
    let id = target_id(send)?;
    let ctrl = dp_word(send)?;
    if id != 0x289 && !(observe && id == 0x201c0289) {
        return Err(format!("unexpected TARGETID {id:#010x}, CTRL/STAT {ctrl:#010x}").into());
    }
    if ctrl & 0xfc0000b3 != 0 {
        return Err(format!("DP not idle, CTRL/STAT {ctrl:#010x}").into());
    }
    Ok((id, ctrl))
}
fn read_pins(send: &mut Transfer<'_>) -> Result<u8> {
    match send(&[16, 0, 0, 0, 0, 0, 0])?.as_slice() {
        [16, b, ..] => Ok(*b),
        _ => Err("invalid SWJ pins reply".into()),
    }
}
pub(super) fn observe_pins(send: impl FnMut(&[u8]) -> Result<Vec<u8>>) -> Result<Value> {
    connected(send, |send| {
        let (id, ctrl) = target(send, true)?;
        let mut samples = [0u8; 8];
        for value in &mut samples {
            *value = read_pins(send)?;
        }
        Ok(
            json!({"operation":"r2-pins","dpidr":DPIDR,"targetid":id,"samples":samples,"initial_ctrl":ctrl,"disconnected":true}),
        )
    })
}
#[cfg(test)]
mod tests {
    use super::*;
    pub(super) fn answer(cmd: &[u8]) -> Result<Vec<u8>> {
        match cmd {
            [2, 1] => Ok(vec![2, 1]),
            [3] | [4, 0, 0, 0, 0, 0] | [0x11, 0, 9, 0x3d, 0] | [0x13, 0] => Ok(vec![cmd[0], 0]),
            [
                0x12,
                136,
                0xff,
                0xff,
                0xff,
                0xff,
                0xff,
                0xff,
                0xff,
                0x9e,
                0xe7,
                0xff,
                0xff,
                0xff,
                0xff,
                0xff,
                0xff,
                0xff,
                0,
            ] => Ok(vec![0x12, 0]),
            [5, 0, n @ (1 | 8), requests @ ..] if requests == vec![2; *n as usize] => {
                let mut response = vec![5, *n, 1];
                response.extend([0x77, 0x24, 0xa0, 0x6b].repeat(*n as usize));
                Ok(response)
            }
            _ => panic!("unexpected SWD operation {cmd:?}"),
        }
    }
    #[test]
    fn equal_work_and_release() {
        let mut calls = vec![];
        let r = identify(|cmd| {
            calls.push(cmd.to_vec());
            answer(cmd)
        })
        .unwrap();
        assert_eq!(calls.first().unwrap(), &[2, 1]);
        assert_eq!(calls.last().unwrap(), &[3]);
        assert_eq!(
            calls.iter().filter(|c| c.starts_with(&[5, 0, 1])).count(),
            129
        );
        assert_eq!(
            calls.iter().filter(|c| c.starts_with(&[5, 0, 8])).count(),
            16
        );
        assert_eq!(r["trials"].as_array().unwrap().len(), 32);
    }
    #[test]
    fn failure_at_any_boundary_never_repeats() {
        let mut normal = vec![];
        identify(|cmd| {
            normal.push(cmd.to_vec());
            answer(cmd)
        })
        .unwrap();
        for lost in 0..normal.len() {
            let mut submitted = vec![];
            let outcome = identify(|cmd| {
                submitted.push(cmd.to_vec());
                if submitted.len() == lost + 1 {
                    return Err("lost reply".into());
                }
                answer(cmd)
            });
            assert!(outcome.is_err());
            let mut expected = normal[..=lost].to_vec();
            if lost + 1 < normal.len() {
                expected.push(vec![3]);
            }
            assert_eq!(submitted, expected);
        }
    }
    #[test]
    fn no_continue_on_busy_short_or_wrong_dpidr() {
        for idx in [0, 1, 2, 3, 34, 35] {
            let mut stopped = false;
            assert!(
                identify(|cmd| {
                    if stopped {
                        assert_eq!(cmd, [3]);
                    }
                    let mut r = answer(cmd)?;
                    if cmd.starts_with(&[5, 0, 8]) {
                        if idx == 35 {
                            r.pop();
                        } else {
                            r[idx] ^= 1;
                        }
                        stopped = true;
                    }
                    Ok(r)
                })
                .is_err()
            );
            assert!(stopped);
        }
    }
    fn pin_answer(cmd: &[u8], pos: usize) -> Result<Vec<u8>> {
        match cmd {
            [5, 0, 1, 8, 0 | 2, 0, 0, 0] => Ok(vec![5, 1, 1]),
            [5, 0, 1, 6] if pos == 10 => Ok(vec![5, 1, 1, 0, 0, 0, 0]),
            [5, 0, 1, 6] => Ok(vec![5, 1, 1, 0x89, 0x02, 0, 0]),
            [0x10, 0, 128, ..] => Ok(vec![0x10, 0]),
            [0x10, ..] => Ok(vec![0x10, 128]),
            _ => answer(cmd),
        }
    }
    #[test]
    fn no_power_on_wrong_identity_or_occupied_dp() {
        for (idx, bad) in [
            (8, vec![5, 1, 1, 0, 0, 0, 0]),
            (8, vec![5, 1, 1, 0x89, 2, 0x1c, 0]),
            (8, vec![5, 1, 1, 0x89, 2, 0, 0x10]),
            (10, vec![5, 1, 1, 0, 0, 0, 0x50]),
        ] {
            let mut pos = 0;
            assert!(
                inspect_target(
                    |cmd| {
                        assert!(!cmd.starts_with(&[5, 0, 1, 4]));
                        pos += 1;
                        if pos == idx {
                            Ok(bad.clone())
                        } else {
                            pin_answer(cmd, pos)
                        }
                    },
                    true
                )
                .is_err()
            );
        }
    }

    #[test]
    fn observation_never_drives_pins_even_when_low() {
        let mut pos = 0;
        let r = observe_pins(|cmd| {
            pos += 1;
            if cmd[0] == 16 {
                assert_eq!(cmd, [16, 0, 0, 0, 0, 0, 0]);
                return Ok(vec![16, if pos % 2 == 1 { 0x81 } else { 1 }]);
            }
            pin_answer(cmd, pos)
        })
        .unwrap();
        assert_eq!(r["samples"], json!([129, 1, 129, 1, 129, 1, 129, 1]));
        assert_eq!(pos, 19);
    }
}

#[cfg(test)]
mod target_tests;
