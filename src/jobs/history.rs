// Physical receipts are durable. In-memory job ownership always belongs to
// the current instance, including when the same endpoint is reused.
use super::transfer::{observe_full, read_archive};
use crate::Result;
use serde_json::{Value, json};
use std::{collections::BTreeSet, fs, io, path::Path};
use uuid::Uuid;

fn load(dir: &Path, id: Uuid) -> Result<Value> {
    let req = read_archive(&dir.join(format!("{id}.request")))?;
    let instance: Uuid = serde_json::from_value(req["instance_id"].clone())?;
    let serial = req["serial_sha256"].as_str().ok_or("missing identity")?;
    if instance.is_nil()
        || req["run"] != id.to_string()
        || req["operation"] != "program"
        || serial.len() != 64
        || !serial
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    {
        return Err("invalid program request".into());
    }
    let result = read_archive(&dir.join(format!("{id}.json")))?;
    let task = &result["task"];
    if result["v"] != 1
        || result["event"] != "task"
        || result["instance_id"] != req["instance_id"]
        || task["id"] != req["run"]
        || task["fingerprint"] != req["fingerprint"]
        || task["state"] != "succeeded"
        || !task["interface"]
            .as_str()
            .is_some_and(crate::physical::serial_id)
    {
        return Err("unconfirmed physical task".into());
    }
    let family = if task["options"]["target"] == "nrf54l15" {
        "r2"
    } else {
        "c6"
    };
    let marker = dir.join(format!("{family}-{serial}.pending"));
    if !matches!(marker.symlink_metadata(), Err(e) if e.kind() == io::ErrorKind::NotFound) {
        return Err("reconcile the pending board".into());
    }
    observe_full(task, Some(false), None, Some((dir, id)))?;
    Ok(result)
}

pub(crate) fn lookup(dir: &Path, request: &Value) -> Result<Value> {
    let id: Uuid = serde_json::from_value(request["task_id"].clone())?;
    let result = load(dir, id)?;
    if result["instance_id"] != request["prior_instance_id"]
        || result["task"]["fingerprint"] != request["fingerprint"]
        || request["expected_instance_id"] == result["instance_id"]
    {
        return Err("unmatched receipt".into());
    }
    Ok(
        json!({"v":1,"event":"job_history","instance_id":request["expected_instance_id"],
        "prior_instance_id":result["instance_id"],"task":result["task"]}),
    )
}

// Bound startup parsing independently of journal retention. Older jobs
// stay retrievable by exact receipt even when they leave this display.
pub(crate) fn recent(dir: &Path) -> Vec<Value> {
    let mut newest = BTreeSet::new();
    let Ok(entries) = fs::read_dir(dir) else {
        return vec![];
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        if let Some(stem) = name.to_str().and_then(|s| s.strip_suffix(".json"))
            && let Ok(id) = Uuid::parse_str(stem)
            && id.to_string() == stem
            && let Ok(meta) = entry.metadata()
            && meta.is_file()
            && let Ok(time) = meta.modified()
        {
            newest.insert((time, id));
            if newest.len() > 64 {
                newest.pop_first();
            }
        }
    }
    newest
        .into_iter()
        .rev()
        .filter_map(|(_, id)| {
            let value = load(dir, id).ok()?;
            let mut row = super::summary(&value["task"]);
            row["archived"] = json!(true);
            Some(row)
        })
        .take(20)
        .collect()
}
