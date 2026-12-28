use super::scan;
use crate::hardware::{
    binding, esp,
    grants::{Grant, Grants, Operation},
    probe::{arm as cortex, dap},
    session_receipt::Reservation,
};
use crate::{Result, hex};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::fs;
use uuid::Uuid;

pub(crate) struct Program {
    board: String,
    expected: String,
    digest: String,
    action: Operation,
    images: Vec<Vec<u8>>,
    receipt: Reservation,
}

pub(crate) struct ApprovedUpload<'a> {
    grants: &'a Grants,
    grant: &'a Grant,
    board: &'a str,
    expected: &'a str,
}

impl<'a> ApprovedUpload<'a> {
    pub fn validate(grants: &'a Grants, req: &'a Value) -> Result<Self> {
        let board = req["interface"].as_str().ok_or("no interface")?;
        let grant = grants.get(board).ok_or("no grant")?;
        let image = grant.action.image().ok_or("programming forbidden")?;
        let rewrite_matching = image.rewrite;
        let previous = req.get("previous_md5");
        let policies = grant.action.images();
        let files = req["files"].as_array().ok_or("missing files")?;
        if policies.len() > 1 && previous.is_some() {
            return Err("range-specific preconditions required".into());
        }
        if previous
            .is_some_and(|v| image.previous_md5.is_none() || v.as_str() != image.previous_md5)
        {
            return Err("wrong sector base".into());
        }
        if req["op"] != "upgrade"
            || grant.grant.to_string() != req["task_id"]
            || req.get("rewrite_matching") != rewrite_matching.then_some(&Value::Bool(true))
            || req["target"] != image.target()
            || req["purpose"] != image.purpose()
            || files.len() != policies.len()
            || files
                .iter()
                .zip(policies)
                .any(|(file, policy)| *file != policy.file())
            || req.as_object().is_none_or(|o| {
                o.len() != 11 + usize::from(rewrite_matching) + usize::from(previous.is_some())
            })
        {
            return Err("unapproved upload".into());
        }
        let expected = req["expected_identity"]
            .as_str()
            .ok_or("identity required")?;
        if crate::registry::serial_id(expected) != board {
            return Err("inconsistent identity".into());
        }
        Ok(Self {
            grants,
            grant,
            board,
            expected,
        })
    }

    pub async fn read(
        &self,
        staged: Vec<fs::File>,
        coordinated: bool,
    ) -> std::result::Result<Vec<Vec<u8>>, &'static str> {
        let grant = self.grant;
        if !self.grants.available(grant) {
            return Err("reconcile_required");
        }
        let selection = if coordinated {
            Some((
                self.board.to_owned(),
                self.expected.to_owned(),
                grant.serial_sha256.clone(),
            ))
        } else {
            None
        };
        let action = grant.action.clone();
        tokio::task::spawn_blocking(move || {
            use std::io::{Read, Seek};
            let policy = action.image().ok_or("unapproved")?;
            let policies = action.images();
            if staged.len() != policies.len() {
                return Err("invalid");
            }
            let mut images = Vec::new();
            for (mut file, policy) in staged.into_iter().zip(policies) {
                let mut image = Vec::new();
                file.rewind().map_err(|_| "io")?;
                file.take(u64::from(policy.size) + 1)
                    .read_to_end(&mut image)
                    .map_err(|_| "io")?;
                if image.len() != policy.size as usize
                    || hex(&Sha256::digest(&image)) != policy.sha256
                {
                    return Err("invalid");
                }
                crate::image::validate(policy.target(), policy.address, &image)
                    .map_err(|_| "invalid")?;
                if !action.authentic(&image) {
                    return Err("invalid");
                }
                images.push(image);
            }
            if let Some((board, identity, digest)) = selection {
                let endpoint = scan()
                    .map_err(|_| "discovery_failed")?
                    .remove(&board)
                    .ok_or("offline")?;
                if endpoint.esp != policy.esp()
                    || endpoint.selection.serial_sha256 != digest
                    || endpoint.record["identity"] != identity
                {
                    return Err("identity");
                }
            }
            Ok(images)
        })
        .await
        .map_err(|_| "io")?
    }

    pub fn reserve(
        self,
        instance: Uuid,
        fingerprint: &str,
        images: Vec<Vec<u8>>,
    ) -> Result<Program> {
        let grant = self.grant;
        Ok(Program {
            board: self.board.to_owned(),
            expected: self.expected.to_owned(),
            digest: grant.serial_sha256.clone(),
            action: grant.action.clone(),
            images,
            receipt: self.grants.reserve_program(grant, instance, fingerprint)?,
        })
    }
}

impl Program {
    pub fn run(self, instance: Uuid, mut task: Value) -> Result<Value> {
        let mut dispatched = false;
        let result = self.execute(&mut task, &mut dispatched);
        finish(self.receipt, instance, task, dispatched, result)
    }

    fn execute(&self, task: &mut Value, dispatched: &mut bool) -> Result<()> {
        let policy = self.action.image().ok_or("missing program policy")?;
        let image = self.images.first().ok_or("missing image")?;
        let endpoint = scan()?.remove(&self.board).ok_or("missing board")?;
        if endpoint.esp != policy.esp()
            || endpoint.selection.serial_sha256 != self.digest
            || endpoint.record["identity"] != self.expected
        {
            return Err("board changed".into());
        }
        let changed = binding::session(&endpoint.selection, endpoint.esp, |binding, _, intf| {
            // A failed release or post-operation identity check is also uncertain.
            *dispatched = true;
            if let Operation::R2Program {
                previous_sha256, ..
            } = &self.action
            {
                let outcome = dap::with_probe(intf, false, |bus| {
                    cortex::program(bus, policy.address, image, previous_sha256)
                })?;
                outcome["changed"]
                    .as_bool()
                    .ok_or_else(|| "missing readback".into())
            } else {
                esp::rom::session(binding, self.action.wake_target().is_some(), |port| {
                    if let Operation::EspRanges { ranges, .. } = &self.action {
                        let mut progress = Vec::new();
                        let changed = esp::rom::provision_ranges(
                            policy.target(),
                            port,
                            ranges,
                            &self.images,
                            |index, state| {
                                let item = json!({"index":index,"address":ranges[index].address,"state":state});
                                self.receipt.progress(index, state, &item)?;
                                progress.push(item);
                                Ok(())
                            },
                        )?;
                        task["ranges"] = json!(progress);
                        return Ok(changed);
                    }
                    esp::rom::provision(
                        policy.target(),
                        port,
                        image,
                        policy.rewrite,
                        policy.address,
                        policy.previous_md5,
                    )
                })
            }
        })?;
        task["state"] = json!("succeeded");
        task["programmed"] = json!(changed);
        task["verification"] = json!(if endpoint.esp {
            "rom_md5"
        } else {
            "rram_readback"
        });
        task["message"] = json!(if changed {
            "programmed and verified"
        } else {
            "already present and verified"
        });
        Ok(())
    }
}

fn finish(
    receipt: Reservation,
    instance: Uuid,
    mut task: Value,
    dispatched: bool,
    result: Result<()>,
) -> Result<Value> {
    if let Err(error) = result {
        if dispatched {
            return Err(error);
        }
        eprintln!("program binding failed before dispatch: {error}");
        task["state"] = json!("failed");
        task["programmed"] = json!(false);
        task["message"] = json!("device binding failed before programming");
    }
    task["finished"] = json!(crate::jobs::now());
    receipt.finish(&json!({"v":1,"event":"task","instance_id":instance,"task":task}))?;
    Ok(task)
}

#[test]
fn only_undispatched_programs_can_fail_without_a_pending_board() {
    use crate::hardware::{pending_path, session_receipt::Action};
    use std::os::unix::fs::DirBuilderExt;

    let dir = std::env::temp_dir().join(Uuid::new_v4().to_string());
    fs::DirBuilder::new().mode(0o700).create(&dir).unwrap();
    let serial = "a".repeat(64);
    let instance = Uuid::new_v4();
    for (esp, dispatched, block_report) in [
        (false, false, false),
        (true, false, false),
        (true, true, false),
        (false, false, true),
    ] {
        let id = Uuid::new_v4();
        let begin = || {
            Reservation::begin(
                &dir,
                id,
                &serial,
                "case",
                Action::Program {
                    esp,
                    instance,
                    fingerprint: "b".repeat(64),
                },
            )
        };
        let receipt = begin().unwrap();
        if block_report {
            fs::write(dir.join(format!("{id}.partial")), b"existing").unwrap();
        }
        let task = json!({"id":id,"state":"running"});
        let reply = finish(
            receipt,
            instance,
            task,
            dispatched,
            Err("USB timeout".into()),
        );
        assert!(begin().is_err());
        assert!(dir.join(format!("{id}.request")).is_file());
        let pending = dispatched || block_report;
        assert_eq!(pending_path(&dir, esp, &serial).exists(), pending);
        let report = dir.join(format!("{id}.json"));
        if pending {
            assert!(reply.is_err());
            assert!(!report.exists());
        } else {
            let task = reply.unwrap();
            assert_eq!(task["state"], "failed");
            assert_eq!(task["programmed"], false);
            assert!(task.get("verification").is_none());
            let record: Value = serde_json::from_slice(&fs::read(report).unwrap()).unwrap();
            assert_eq!(record["instance_id"], instance.to_string());
            assert_eq!(record["task"], task);
        }
    }
    fs::remove_dir_all(dir).unwrap();
}
