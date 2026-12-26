use crate::Result;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
};

/// Resolve once, then bind the request and any receipt to the published ID.
pub fn select<'a>(inventory: &'a Value, selector: &str) -> Result<(&'a Value, String)> {
    let rows = inventory["interfaces"]
        .as_array()
        .ok_or("missing inventory")?;
    let exact = rows.iter().any(|row| row["id"] == selector);
    let mut matches = rows
        .iter()
        .filter(|row| row[if exact { "id" } else { "alias" }] == selector);
    let row = matches.next().ok_or("unknown interface")?;
    let id = row["id"]
        .as_str()
        .filter(|id| !id.is_empty())
        .ok_or("missing ID")?;
    if selector.trim().is_empty()
        || matches.next().is_some()
        || (!exact
            && (row["alias_ambiguous"] != false
                || rows.iter().filter(|r| r["id"] == id).count() != 1))
    {
        return Err("ambiguous interface".into());
    }
    Ok((row, id.to_owned()))
}

#[derive(Default, Deserialize, Clone)]
struct Label {
    #[serde(default)]
    alias: String,
    #[serde(default)]
    board: String,
    interfaces: Option<[String; 2]>,
}

#[derive(Default, Clone, PartialEq)]
pub struct LabelEdit {
    pub alias: String,
    // Alias-only clients must preserve the board description.
    pub board: Option<String>,
}

#[derive(Default, Deserialize, Clone)]
pub struct Labels {
    version: u8,
    interfaces: BTreeMap<String, Label>,
    #[serde(default)]
    devices: BTreeMap<String, Label>,
    #[serde(skip)]
    saved: BTreeMap<String, LabelEdit>,
    #[serde(skip)]
    owners: BTreeMap<String, BTreeSet<String>>,
}

impl Labels {
    pub fn load(path: &Path) -> Result<Self> {
        let meta = path.symlink_metadata()?;
        if !meta.is_file() || meta.len() > 1024 * 1024 {
            return Err("invalid labels".into());
        }
        Ok(serde_json::from_slice(&fs::read(path)?)?)
    }

    pub fn records(rows: &[Value]) -> Result<Self> {
        let mut interfaces = BTreeMap::new();
        for row in rows {
            let id = row["id"].as_str().ok_or("missing interface ID")?;
            if interfaces
                .insert(id.to_string(), serde_json::from_value(row.clone())?)
                .is_some()
            {
                return Err("duplicate interface".into());
            }
        }
        Ok(Self {
            version: 1,
            interfaces,
            ..Self::default()
        })
    }

    fn assign(&mut self, id: &str, edit: &LabelEdit) {
        let label = self
            .devices
            .values_mut()
            .find(|l| {
                l.interfaces
                    .as_ref()
                    .is_some_and(|members| members.iter().any(|k| k == id))
            })
            .unwrap_or_else(|| self.interfaces.entry(id.to_owned()).or_default());
        label.alias.clone_from(&edit.alias);
        if let Some(board) = &edit.board {
            label.board.clone_from(board)
        }
    }

    // Save overrides only. Imported configuration and USB identities remain read-only.
    pub fn restore(mut self, dir: Option<&Path>, inventory: &Value) -> Result<Self> {
        if self.version == 0 && self.interfaces.is_empty() && self.devices.is_empty() {
            self.version = 1;
        }
        if let Some(dir) = dir {
            for (id, value) in Self::saved(dir)? {
                self.assign(&id, &value);
                self.saved.insert(id, value);
            }
        }
        self.validate(inventory)
    }

    pub fn saved(dir: &Path) -> Result<BTreeMap<String, LabelEdit>> {
        use std::os::unix::fs::MetadataExt;
        let path = dir.join("aliases.json");
        let meta = match path.symlink_metadata() {
            Ok(meta) => meta,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(BTreeMap::new()),
            Err(e) => return Err(e.into()),
        };
        if !meta.is_file()
            || meta.uid() != unsafe { libc::geteuid() }
            || meta.mode() & 0o077 != 0
            || meta.len() > 1024 * 1024
        {
            return Err("invalid private alias file".into());
        }
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Stored {
            version: u8,
            aliases: BTreeMap<String, String>,
            #[serde(default)]
            boards: BTreeMap<String, String>,
        }
        let mut stored: Stored = serde_json::from_slice(&fs::read(path)?)?;
        if stored.version != 1 {
            return Err("unsupported alias file version".into());
        }
        let saved = stored
            .aliases
            .into_iter()
            .map(|(id, alias)| {
                let board = stored.boards.remove(&id);
                (id, LabelEdit { alias, board })
            })
            .collect();
        if !stored.boards.is_empty() {
            return Err("orphan board label".into());
        }
        Ok(saved)
    }

    pub fn edited(
        &self,
        edits: &BTreeMap<String, LabelEdit>,
        inventory: &Value,
        dir: Option<&Path>,
    ) -> Result<Self> {
        let mut data = self.clone();
        for (id, value) in edits {
            if !inventory
                .as_array()
                .is_some_and(|rows| rows.iter().any(|r| r["id"] == *id))
            {
                return Err("Unknown published interface".into());
            }
            data.assign(id, value);
            let mut value = value.clone();
            if let Some(pair) = data
                .devices
                .values()
                .filter_map(|d| d.interfaces.as_ref())
                .find(|pair| pair.contains(id))
            {
                for member in pair {
                    if let Some(old) = data.saved.remove(member) {
                        value.board = value.board.or(old.board);
                    }
                }
            }
            if let Some(old) = data.saved.get(id)
                && value.board.is_none()
            {
                value.board.clone_from(&old.board)
            }
            data.saved.insert(id.clone(), value);
        }
        data.owners.clear();
        let next = data.validate(inventory)?;
        if let Some(dir) = dir {
            if Self::saved(dir)? != self.saved {
                return Err("Aliases changed on disk, refresh the service".into());
            }
            let aliases: BTreeMap<_, _> = next.saved.iter().map(|(id, e)| (id, &e.alias)).collect();
            let boards: BTreeMap<_, _> = next
                .saved
                .iter()
                .filter_map(|(id, e)| e.board.as_ref().map(|b| (id, b)))
                .collect();
            let bytes =
                serde_json::to_vec(&json!({"version":1,"aliases":aliases,"boards":boards}))?;
            if bytes.len() > 1024 * 1024 {
                return Err("alias limit exceeded".into());
            }
            write_private(dir, "aliases.json", &bytes)?;
        }
        Ok(next)
    }
    pub fn validate(self, inventory: &Value) -> Result<Self> {
        let mut data = self;
        if data.version != 1 {
            return Err("expected label version 1".into());
        }
        let mut ids: BTreeSet<&str> = inventory
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|i| i["id"].as_str())
            .collect();
        for (id, label) in data.interfaces.iter().chain(data.devices.iter()) {
            if id.is_empty() || id.len() > 4096 || id.chars().any(char::is_control) {
                return Err("invalid label ID".into());
            }
            ids.insert(id);
            for (s, max) in [(&label.alias, 80), (&label.board, 128)] {
                if s.trim() != s || s.chars().count() > max || s.chars().any(char::is_control) {
                    return Err("invalid display label".into());
                }
            }
            let owners = data.owners.entry(label.alias.clone()).or_default();
            match (&label.interfaces, data.devices.contains_key(id)) {
                (Some([probe, serial]), true)
                    if probe.starts_with("probe-") && serial.starts_with("serial-") =>
                {
                    ids.extend([probe.as_str(), serial.as_str()]);
                    owners.extend([probe.clone(), serial.clone()]);
                }
                (None, false) => {
                    owners.insert(id.clone());
                }
                _ => return Err("invalid composite label".into()),
            }
        }
        data.owners.remove("");
        if data.owners.keys().any(|key| ids.contains(key.as_str())) {
            return Err("alias matches an ID".into());
        }
        Ok(data)
    }

    pub fn resolve<'a>(&'a self, selector: &'a str) -> std::result::Result<&'a str, &'static str> {
        match self.owners.get(selector) {
            Some(ids) if ids.len() == 1 => Ok(ids.first().unwrap()),
            Some(_) => Err("ambiguous"),
            None => Ok(selector),
        }
    }

    pub fn apply(&self, row: &mut Value) {
        let Some(id) = row["id"].as_str() else { return };
        let group = row["usb_device_id"]
            .as_str()
            .and_then(|key| self.devices.get(key))
            .filter(|l| {
                l.interfaces
                    .as_ref()
                    .is_some_and(|ids| ids.iter().any(|i| i == id))
            });
        if let Some(label) = group.or_else(|| self.interfaces.get(id)) {
            row["alias"] = json!(label.alias);
            if row["kind"] != "probe" || row.get("grant").is_none() {
                row["board"] = json!(label.board);
            } else if !label.board.is_empty() {
                row["board_label"] = json!(label.board);
            }
            row["alias_ambiguous"] = json!(self.resolve(&label.alias).is_err());
        }
    }
}

#[test]
fn granted_probe_alias_keeps_physical_board_and_rejects_duplicate_ids() {
    let labels: Labels = serde_json::from_value(
        json!({"version":1,"interfaces":{"probe-a":{"alias":"bench","board":"display"}}}),
    )
    .unwrap();
    let labels = labels.validate(&json!([])).unwrap();
    let mut row = json!({"kind":"probe","id":"probe-a","board":"serial-a","grant":"one"});
    labels.apply(&mut row);
    assert_eq!(row["board"], "serial-a");
    let inventory = json!({"interfaces":[row]});
    assert_eq!(select(&inventory, "bench").unwrap().1, "probe-a");
    let repeated = json!({"interfaces":[row,{"id":"probe-a"}]});
    assert!(select(&repeated, "bench").is_err());
    assert!(select(&repeated, "probe-a").is_err());
}

pub(crate) fn write_private(dir: &Path, file: &str, bytes: &[u8]) -> Result<()> {
    use std::{io::Write, os::unix::fs::OpenOptionsExt};
    let tmp = dir.join(format!(".{file}-{}", uuid::Uuid::new_v4()));
    let mut f = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&tmp)?;
    let result = (|| -> std::io::Result<()> {
        f.write_all(bytes)?;
        f.sync_all()?;
        fs::rename(&tmp, dir.join(file))?;
        fs::File::open(dir)?.sync_all()
    })();
    if let Err(e) = result {
        let _ = fs::remove_file(tmp);
        return Err(e.into());
    }
    Ok(())
}
