use super::transfer::{Receipt, query_from};
use crate::{
    Result,
    agent::{Run, read_json},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    net::SocketAddr,
    path::{Path, PathBuf},
    rc::Rc,
};
use uuid::Uuid;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    endpoint: SocketAddr,
    instance_id: Uuid,
    task_id: Uuid,
    receipts: Option<PathBuf>,
}

pub async fn batch(path: &Path, run: &mut Run) -> Result<()> {
    let entries: Vec<Entry> = serde_json::from_value(read_json(path, 65536)?)?;
    let mut keys = HashSet::new();
    let mut work = Vec::new();
    for e in entries {
        if e.instance_id.is_nil() || e.task_id.is_nil() {
            return Err("invalid task".into());
        }
        if keys.insert((e.endpoint, e.instance_id, e.task_id)) {
            let receipt = if let Some(dir) = &e.receipts {
                let (r, instance) =
                    Receipt::load(dir, e.task_id, &e.endpoint.to_string(), true).await?;
                if instance != e.instance_id {
                    return Err("instance_changed".into());
                }
                Some(r)
            } else {
                None
            };
            work.push((e, receipt))
        }
    }
    if !(1..=8).contains(&work.len()) {
        return Err("blocked".into());
    }
    run.summary["stage"] = json!("wait");
    run.summary["jobs"]=Value::Array(work.iter().enumerate().map(|(i,(e,_))|
        json!({"index":i,"instance_id":e.instance_id,"task_id":e.task_id,"state":"pending"})).collect());
    run.detail["tasks"] = json!(vec![Value::Null; work.len()]);
    run.detail["hosts"] = json!(
        work.iter()
            .map(|(e, _)| crate::agent::digest(e.endpoint.to_string().as_bytes()))
            .collect::<Vec<_>>()
    );
    run.save()?;
    tokio::task::LocalSet::new()
        .run_until(async {
            let mut waits = tokio::task::JoinSet::new();
            let mut hosts = HashMap::new();
            for (i, (e, mut receipt)) in work.into_iter().enumerate() {
                let cache = Rc::clone(
                    hosts
                        .entry(e.endpoint)
                        .or_insert_with(|| Rc::new(tokio::sync::OnceCell::new())),
                );
                waits.spawn_local(async move {
                    let start = tokio::time::Instant::now();
                    let addr = e.endpoint.to_string();
                    let inventory = cache
                        .get_or_init(|| async {
                            crate::network::request(&addr, json!({"v":1,"op":"list"}))
                                .await
                                .map_err(|e| e.to_string())
                        })
                        .await;
                    let result = match inventory {
                        Err(e) => Err(e.clone().into()),
                        Ok(inv) => {
                            query_from(inv, &addr, e.task_id, e.instance_id, receipt.as_mut(), true)
                                .await
                        }
                    };
                    (i, result, start.elapsed().as_millis())
                });
            }
            let mut success = true;
            while let Some(next) = waits.join_next().await {
                let (i, result, elapsed) = next?;
                let state = match result {
                    Ok(task) => {
                        let state = task["state"].clone();
                        run.detail["tasks"][i] = task;
                        state
                    }
                    Err(e) => {
                        let raw = e.to_string();
                        let code = crate::agent::error_code(&raw);
                        run.detail["tasks"][i] = json!({"error":raw});
                        json!(if code == "busy" || code == "instance_changed" {
                            &code
                        } else {
                            "unknown"
                        })
                    }
                };
                success &= state == "succeeded";
                run.summary["jobs"][i]["state"] = state;
                run.summary["jobs"][i]["elapsed_ms"] = json!(elapsed);
                run.save()?;
            }
            if !success {
                return Err("incomplete".into());
            }
            Ok(())
        })
        .await
}

pub fn verify(receipt: &Value, path: &Path, run: &mut Run) -> Result<()> {
    let proof = read_json(path, 65536)?;
    if receipt["strong_identity"] != true
        || receipt["identity"].as_str().is_none_or(str::is_empty)
        || [
            "instance_id",
            "task_id",
            "identity",
            "fingerprint",
            "interface",
        ]
        .iter()
        .any(|k| receipt[k] != proof[k])
        || proof["source"].as_str().is_none_or(str::is_empty)
    {
        return Err("unattributed".into());
    }
    let expected = receipt["files"].as_array().ok_or("invalid receipt")?;
    let observed = proof["ranges"].as_array().ok_or("invalid proof")?;
    if expected.is_empty() || observed.len() > expected.len() {
        return Err("invalid proof".into());
    }
    let mut covered = HashSet::new();
    let mut covered_bytes = 0u64;
    let mut matches = true;
    let mut changed = 0;
    let mut before = 0;
    let valid = |v: &Value| {
        v.as_str()
            .is_some_and(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
    };
    for range in observed {
        let Some(file) = expected
            .iter()
            .find(|e| e["address"] == range["address"] && e["size"] == range["size"])
        else {
            return Err("unattributed".into());
        };
        if !valid(&range["sha256"])
            || !covered.insert(range["address"].as_u64().ok_or("invalid address")?)
        {
            return Err("invalid proof".into());
        }
        covered_bytes = covered_bytes
            .checked_add(file["size"].as_u64().ok_or("invalid proof")?)
            .ok_or("invalid proof")?;
        matches &= file["sha256"] == range["sha256"];
        if valid(&range["before"]) {
            before += 1;
            changed += usize::from(range["before"] != range["sha256"]);
        }
    }
    let full = covered.len() == expected.len();
    run.summary["task_state"] = receipt["state"].clone();
    run.summary["stage"] = json!("reconcile");
    run.summary["covered_bytes"] = json!(covered_bytes);
    run.summary["coverage"] = json!([covered.len(), expected.len()]);
    run.summary["content"] = json!(if !full {
        "unknown"
    } else if matches {
        "matches"
    } else {
        "differs"
    });
    run.summary["change"] = json!(if before != expected.len() {
        "unknown"
    } else if changed == 0 {
        "unchanged"
    } else if changed == before {
        "changed"
    } else {
        "partial"
    });
    run.summary["boot"] = json!("unknown");
    run.summary["history"] = json!("unknown");
    run.detail["proof"] = proof;
    run.detail["receipt"] = receipt.clone();
    if !full || !matches || receipt["state"] != "succeeded" {
        return Err("incomplete".into());
    }
    Ok(())
}
