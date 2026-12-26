//! Timed operations run at the device host, under the existing serial lease.
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::time::Duration;

#[derive(Clone, Copy, clap::ValueEnum, Deserialize, Serialize, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Action {
    Reset,
    Bootloader,
}

#[derive(Clone, Copy, clap::ValueEnum, Deserialize, Serialize, Debug, Default)]
#[serde(rename_all = "lowercase")]
pub enum Wiring {
    #[default]
    Auto,
    Native,
    Uart,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Control {
    action: Action,
    #[serde(default)]
    wiring: Wiring,
}

pub fn has_lines(v: &Value) -> bool {
    v.get("dtr").is_some() || v.get("rts").is_some()
}

pub fn framing(settings: &Value) -> Value {
    let mut frame = settings.clone();
    if let Some(map) = frame.as_object_mut() {
        map.remove("dtr");
        map.remove("rts");
    }
    frame
}

// DTR and RTS are logical assertions. USB Serial/JTAG interprets a
// different edge sequence from the external two-transistor EN/BOOT circuit.
fn steps(action: Action, native: bool) -> &'static [(bool, bool, u64)] {
    match (action, native) {
        (Action::Reset, true) => &[(false, false, 0), (false, true, 200), (false, false, 200)],
        (Action::Reset, false) => &[(false, true, 100), (false, false, 0)],
        (Action::Bootloader, true) => &[
            (true, false, 0),
            (false, false, 100),
            (true, false, 100),
            (true, true, 0),
            (false, true, 100),
            (false, false, 100),
        ],
        (Action::Bootloader, false) => &[
            (false, false, 0),
            (true, true, 0),
            (false, true, 100),
            (true, false, 50),
            (false, false, 0),
        ],
    }
}

pub async fn run(
    request: &Value,
    native: bool,
    mut apply: impl FnMut(&Value) -> Result<Value, &'static str>,
) -> Result<Value, &'static str> {
    let control: Control = serde_json::from_value(request.clone()).map_err(|_| "invalid")?;
    let native = match control.wiring {
        Wiring::Auto => native,
        Wiring::Native => true,
        Wiring::Uart => false,
    };
    let mut state = Value::Null;
    for &(dtr, rts, delay) in steps(control.action, native) {
        state = apply(&json!({"dtr":dtr,"rts":rts}))?;
        if delay > 0 {
            tokio::time::sleep(Duration::from_millis(delay)).await;
        }
    }
    Ok(
        json!({"action":control.action,"wiring":if native {"native"} else {"uart"},"settings":state}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn control_sequences_are_distinct_and_abort_on_failure() {
        for (action, native, expected) in [
            ("reset", true, vec![0, 1, 0]),
            ("reset", false, vec![1, 0]),
            ("bootloader", false, vec![0, 3, 1, 2, 0]),
            ("bootloader", true, vec![2, 0, 2, 3, 1, 0]),
        ] {
            let mut observed = vec![];
            let report = run(&json!({"action":action}), native, |s| {
                observed.push(u8::from(s["dtr"] == true) * 2 + u8::from(s["rts"] == true));
                Ok(s.clone())
            })
            .await
            .unwrap();
            assert_eq!(observed, expected);
            assert_eq!(report["action"], action);
            assert_eq!(report["settings"], json!({"dtr":false,"rts":false}));
        }
        let mut calls = 0;
        let failed = run(
            &json!({"action":"bootloader","wiring":"native"}),
            false,
            |_| {
                calls += 1;
                Err("identity")
            },
        )
        .await;
        assert_eq!(calls, 1);
        assert_eq!(failed.unwrap_err(), "identity");
        assert!(
            run(&json!({"action":"erase"}), true, |_| panic!())
                .await
                .is_err()
        );
    }
}
