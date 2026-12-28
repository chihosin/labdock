use super::{Endpoint, SerialEndpoint};
use crate::debug::{
    arm::{self, Command},
    riscv, xtensa,
};
use crate::hardware::{
    binding, esp,
    grants::{Grant, Grants, Operation},
    probe::{self, arm as cortex, dap},
};
use crate::{
    Result,
    registry::{Lease, Registry},
    service::error,
    wire,
};
use serde_json::{Value, json};
use std::{collections::BTreeMap, sync::Arc};
use uuid::Uuid;

pub(super) async fn run(
    link: &mut wire::DebugLink<'_>,
    req: Value,
    instance: Uuid,
    registry: &Registry,
    grants: Arc<Grants>,
    endpoints: BTreeMap<String, SerialEndpoint>,
) -> Value {
    if req["expected_instance_id"] != instance.to_string()
        || req
            .as_object()
            .is_none_or(|obj| obj.len() != 9 + usize::from(obj.contains_key("core")))
    {
        return error("invalid");
    }
    for (board, item) in endpoints {
        let Some(endpoint) = item.into_board() else {
            continue;
        };
        let Some(grant) = grants.get(&board) else {
            continue;
        };
        let Some(probe) = grant.descriptor(&board, endpoint.esp, &endpoint.selection.serial_sha256)
        else {
            continue;
        };
        if req["interface"] != probe["id"] {
            continue;
        }
        if req["expected_identity"] != probe["identity"]
            || req.get("core") != probe.get("core")
            || req["target"] != probe["target"]
            || req["grant"] != probe["grant"]
            || req["action"] != probe["capabilities"][0]
        {
            return error("identity");
        }
        let lease = match registry.acquire(
            &board,
            req["controller"].as_str().unwrap_or_default(),
            if grant.action.independent_jtag() {
                "jtag"
            } else {
                "debug_once"
            },
        ) {
            Ok(l) => l,
            Err(code) => return error(code),
        };
        let deadline = if matches!(grant.action, Operation::RiscvDebug { .. }) {
            120
        } else {
            12
        };
        let grant = grant.clone();
        let (send, mut stops) = tokio::sync::mpsc::channel(1);
        let worker = tokio::task::spawn_blocking(move || {
            execute_once(lease, req, instance, grants, grant, endpoint, send)
        });
        while let Some((mut snapshot, answer)) = stops.recv().await {
            let decision = async {
                if let Some(Value::Array(chunks))=snapshot.as_object_mut().unwrap().remove("chunks"){
                    for (i,bytes) in chunks.into_iter().enumerate(){
                        let packet=json!({"v":1,"event":"ram_data","grant":snapshot["grant"],"instance_id":instance,
                        "stop":snapshot["stop"],"core":0,"request":snapshot["data"]["request"],"offset":i*4096,"bytes":bytes});
                        link.write(&packet).await?;
                    }
                }
                link.write(&snapshot).await?;
                link.read(deadline).await
            }
            .await;
            match decision {
                Ok(step) => {
                    let _ = answer.send(step);
                }
                Err(_) => {
                    drop(answer);
                    break;
                }
            }
        }
        return worker.await.unwrap_or_else(|_| error("outcome_unknown"));
    }
    error("not_found")
}

type Stop = (Value, std::sync::mpsc::SyncSender<Value>);

fn prompt(
    send: &tokio::sync::mpsc::Sender<Stop>,
    mut frame: Value,
    grant: Uuid,
    instance: Uuid,
) -> Option<Command> {
    stamp(&mut frame, grant, instance);
    let cmd = ask(send, &frame, 15)?;
    if frame["target"] == "nrf54l15" {
        arm::decision(&frame, &cmd)
    } else {
        crate::debug::control::decision(&frame, &cmd)
            .map(|step| if step { Command::Step } else { Command::Detach })
    }
}
fn stamp(frame: &mut Value, grant: Uuid, instance: Uuid) {
    frame["v"] = json!(1);
    frame["grant"] = json!(grant);
    frame["instance_id"] = json!(instance);
    frame["nonce"] = json!(Uuid::new_v4());
}
fn ask(send: &tokio::sync::mpsc::Sender<Stop>, frame: &Value, seconds: u64) -> Option<Value> {
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    send.try_send((frame.clone(), tx)).ok()?;
    rx.recv_timeout(std::time::Duration::from_secs(seconds))
        .ok()
}
fn execute_once(
    lease: Lease,
    req: Value,
    instance: Uuid,
    grants: Arc<Grants>,
    grant: Grant,
    endpoint: Endpoint,
    send: tokio::sync::mpsc::Sender<Stop>,
) -> Value {
    if !lease.valid_cdc() {
        return error("identity");
    }
    let Ok(receipt) = grants.reserve(&grant) else {
        return error("reconcile_required");
    };
    let mut dispatched = false;
    let result = binding::session(&endpoint.selection, endpoint.esp, |binding, _, intf| {
        if !lease.valid_cdc() {
            return Err("CDC generation lost".into());
        }
        dispatched = true;
        let mut stop = 0;
        let mut abandoned = false;
        let mut exchange = |snapshot: &Value| -> Result<bool> {
            stop += 1;
            let mut frame = snapshot.clone();
            if matches!(grant.action, Operation::C3Session {}) {
                frame["target"] = json!("esp32c3");
            }
            frame["event"] = json!("stopped");
            frame["stop"] = json!(stop);
            let command = prompt(&send, frame, grant.grant, instance);
            abandoned |= command.is_none();
            Ok(command == Some(Command::Step))
        };
        match grant.action {
            Operation::RiscvDebug { access } => {
                probe::riscv::interactive(intf, access, &mut |state| {
                    let mut frame = state.clone();
                    stamp(&mut frame, grant.grant, instance);
                    let reply = ask(&send, &frame, if access.halt_only { 3 } else { 125 })?;
                    riscv::decision(&frame, &reply)
                })
            }
            Operation::RiscvSession { policy } => {
                let mut record = probe::riscv::application(intf, policy, &mut exchange)?;
                record["abandoned"] = json!(abandoned);
                Ok(record)
            }
            Operation::C3Step {} => probe::riscv::c3_step(binding, intf, None),
            Operation::C3Session {} => {
                let mut record = probe::riscv::c3_step(binding, intf, Some(&mut exchange))?;
                record["abandoned"] = json!(abandoned);
                Ok(record)
            }
            Operation::S3DualSnapshot {} => probe::xtensa::dual::snapshot(intf),
            Operation::S3Dual { steps } => {
                probe::xtensa::dual::run(binding, intf, steps, |mut frame| {
                    stamp(&mut frame, grant.grant, instance);
                    let reply = ask(&send, &frame, 15)?;
                    xtensa::decision(&frame, &reply)
                })
            }
            Operation::S3Session { core, steps } => probe::xtensa::run(
                binding,
                intf,
                core,
                steps,
                Some(
                    &mut |frame| match prompt(&send, frame, grant.grant, instance) {
                        Some(Command::Step) => Some(true),
                        Some(Command::Detach) => Some(false),
                        _ => None,
                    },
                ),
            ),
            Operation::S3Snapshot { core } | Operation::S3Step { core } => probe::xtensa::run(
                binding,
                intf,
                core,
                u8::from(matches!(grant.action, Operation::S3Step { .. })),
                None,
            ),
            Operation::EspJtagInspect { target } => probe::jtag::inspect(intf, target.name()),
            Operation::EspRomReset { address, size, .. } => {
                let expected = grant.action.wake_target();
                esp::rom::session(binding, expected.is_some(), |port| {
                    esp::rom::inspect(port, expected, address, size)
                })
            }
            Operation::R2Digest { size, standalone } => {
                dap::with_probe(intf, false, |bus| cortex::digest(bus, size, standalone))
            }
            Operation::R2Reset {} => dap::with_probe(intf, false, |bus| cortex::reset(bus)),
            Operation::R2Program { .. }
            | Operation::EspRanges { .. }
            | Operation::EspProgram { .. }
            | Operation::C6Program { .. }
            | Operation::C6Program35Sectors { .. } => Err("invalid debug action".into()),
            Operation::R2Session { .. } | Operation::R2SessionReset { .. } => {
                let policy = grant.action.session_policy().ok_or("invalid grant")?;
                dap::with_probe(intf, false, |bus| {
                    cortex::session(bus, policy, |state| {
                        let mut frame = state.clone();
                        frame["target"] = json!("nrf54l15");
                        prompt(&send, frame, grant.grant, instance)
                    })
                })
            }
            Operation::R2Inspect {} => {
                dap::with_probe(intf, false, |bus| cortex::inspect_target(bus, false))
            }
            Operation::C6Session { count, watch } | Operation::C6Step { count, watch } => {
                let policy = riscv::C6Fixture {
                    count,
                    watch,
                    samples: 1,
                    step: true,
                    compare_reads: false,
                };
                let record = probe::riscv::c6_session(
                    intf,
                    "step",
                    |state| policy.check(state),
                    if matches!(grant.action, Operation::C6Session { .. }) {
                        Some(&mut exchange)
                    } else {
                        None
                    },
                )?;
                if record["step"]["detached"] != true {
                    policy.validate_reply("step", &record)?;
                }
                let independent =
                    probe::riscv::c6_session(intf, "observe", |state| policy.check(state), None)?;
                Ok(json!({"operation":record,"exit":independent,"abandoned":abandoned}))
            }
        }
    });
    let reply = result.map(|data| {
        json!({"v":1,"event":"debug_result","grant":grant.grant,"instance_id":instance,
                "interface":req["interface"],"action":req["action"],"released":true,"data":data})
    });
    finish(receipt, dispatched, reply)
}

fn finish(
    receipt: crate::hardware::session_receipt::Reservation,
    dispatched: bool,
    result: Result<Value>,
) -> Value {
    let reply = match result {
        Ok(v) => v,
        Err(e) if !dispatched => {
            eprintln!("debug binding failed before dispatch: {e}");
            error("identity")
        }
        Err(e) => {
            eprintln!("debug outcome unresolved: {e}");
            return error("outcome_unknown");
        }
    };
    if receipt.finish(&reply).is_err() {
        return error("outcome_unknown");
    }
    reply
}

#[test]
fn binding_timeout_consumes_grant_but_only_dispatched_commands_need_reconciliation() {
    use crate::hardware::{
        pending_path,
        session_receipt::{Action, Reservation},
    };
    use std::{fs, os::unix::fs::DirBuilderExt};
    let dir = std::env::temp_dir().join(Uuid::new_v4().to_string());
    fs::DirBuilder::new().mode(0o700).create(&dir).unwrap();
    let serial = "a".repeat(64);
    for dispatched in [false, true] {
        let id = Uuid::new_v4();
        let begin = || Reservation::begin(&dir, id, &serial, "case", Action::EspJtagInspect);
        let reply = finish(begin().unwrap(), dispatched, Err("USB timeout".into()));
        assert!(begin().is_err());
        assert!(dir.join(format!("{id}.request")).exists());
        assert_eq!(pending_path(&dir, true, &serial).exists(), dispatched);
        let report = dir.join(format!("{id}.json"));
        if dispatched {
            assert_eq!(reply, error("outcome_unknown"));
            assert!(!report.exists());
        } else {
            assert_eq!(reply, error("identity"));
            assert_eq!(
                serde_json::from_slice::<Value>(&fs::read(report).unwrap()).unwrap(),
                reply
            );
        }
    }
    fs::remove_dir_all(dir).unwrap();
}
