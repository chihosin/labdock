use super::{ESP_RANGE, NRF54L15_RANGE, Physical, artifact, compose, parse_data};
use crate::{
    Result,
    agent::{digest, read_json},
};
use serde_json::{Value, json};
use std::{
    fs,
    io::{Cursor, Read, Write},
    os::unix::fs::OpenOptionsExt,
    path::Path,
};

pub struct Plan {
    pub record: Value,
    pub parts: Vec<Physical>,
}

fn read(spec: &str) -> Result<(String, Option<u64>, Vec<u8>)> {
    let (name, address) = if let Some((name, n)) = spec.rsplit_once('@') {
        (
            name,
            Some(if let Some(h) = n.strip_prefix("0x") {
                u64::from_str_radix(h, 16)?
            } else {
                n.parse()?
            }),
        )
    } else {
        (spec, None)
    };
    let path = Path::new(name);
    let limit = if address.is_some() {
        4 << 20
    } else {
        128 << 20
    };
    let mut f = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    let meta = f.metadata()?;
    if !meta.is_file() || !(1..=limit).contains(&meta.len()) {
        return Err("invalid_plan".into());
    }
    let mut b = Vec::new();
    Read::by_ref(&mut f).take(limit + 1).read_to_end(&mut b)?;
    if b.len() as u64 != meta.len() {
        return Err("invalid_plan".into());
    }
    let mut absolute = path
        .canonicalize()?
        .to_str()
        .ok_or("invalid path")?
        .to_owned();
    if let Some(n) = address {
        absolute.push_str(&format!("@{n}"));
    }
    Ok((absolute, address, b))
}

pub fn prepare(
    target: &str,
    specs: &[String],
    base: Option<&str>,
    layout: Option<&Path>,
    key: Option<&str>,
) -> Result<Plan> {
    let esp = matches!(target, "esp32c3" | "esp32c6" | "esp32s3");
    if !(1..=16).contains(&specs.len())
        || (layout.is_some() && (!esp || base.is_some()))
        || (!esp && target != "nrf54l15")
    {
        return Err("invalid_plan".into());
    }
    let mut inputs = Vec::new();
    let mut segments = Vec::new();
    let mut total = 0;
    for spec in specs {
        let (path, address, bytes) = read(spec)?;
        inputs.push(json!({"spec":path,"sha256":digest(&bytes),"size":bytes.len()}));
        let len = bytes.len() as u64;
        if let Some(a) = address {
            if a > 0x400000 || len > 0x400000 - a {
                return Err("invalid_plan".into());
            }
            total += len;
            segments.push((a, bytes));
        } else {
            let parsed = parse_data(
                Path::new(&path),
                None,
                if esp { ESP_RANGE } else { NRF54L15_RANGE },
                Cursor::new(bytes),
                len,
            )?;
            total += parsed.total;
            segments.extend(parsed.segments);
        }
        if total > 0x400000 || segments.len() > super::MAX_SEGMENTS {
            return Err("invalid_plan".into());
        }
    }
    segments.sort_by_key(|p| p.0);
    let mut source = Value::Null;
    let base = if let Some(spec) = base {
        let (path, addr, b) = read(spec)?;
        source = json!({"spec":path,"sha256":digest(&b)});
        Some((addr.ok_or("invalid_plan")?, b))
    } else {
        None
    };
    let mut layout_source = Value::Null;
    let mut parts = vec![];
    let mut lengths = vec![];
    if esp && base.is_none() {
        let mut groups: Vec<(u64, Vec<u8>)> = vec![];
        for (a, b) in segments {
            if let Some((prev, data)) = groups.last_mut() {
                let end = *prev + data.len() as u64;
                if a < end {
                    return Err("invalid_plan".into());
                }
                if a == end && layout.is_none() {
                    data.extend(b);
                    continue;
                }
            }
            groups.push((a, b));
        }
        if groups.len() > 16 {
            return Err("invalid_plan".into());
        }
        let policy = if let Some(path) = layout {
            let v = read_json(path, 65536)?;
            if v["version"] != 1
                || v["target"] != target
                || v["ranges"].as_array().map(Vec::len) != Some(groups.len())
            {
                return Err("invalid_plan".into());
            }
            layout_source =
                json!({"path":path.canonicalize()?,"sha256":digest(&serde_json::to_vec(&v)?)});
            Some(v)
        } else {
            None
        };
        let mut previous = 0;
        for (i, (a, mut bytes)) in groups.into_iter().enumerate() {
            let size = bytes.len();
            let end = a + size.next_multiple_of(4096) as u64;
            if a < previous
                || end > 0x400000
                || (a == 0
                    && !super::esp::boot(
                        &bytes,
                        match target {
                            "esp32c3" => 5,
                            "esp32s3" => 9,
                            _ => 13,
                        },
                    ))
            {
                return Err("invalid_plan".into());
            }
            if !a.is_multiple_of(4096) {
                return Err("needs_base".into());
            }
            if let Some(v) = &policy {
                if v["ranges"][i]
                    != json!({"address":a,"end":end,"sha256":digest(&bytes),"tail":"erase_ff"})
                {
                    return Err("invalid_plan".into());
                }
                bytes.resize(size.next_multiple_of(4096), 255);
            } else if !size.is_multiple_of(4096)
                && !(target == "esp32c6" && a == 0 && super::esp::is_c6_fixture(&bytes))
            {
                return Err("needs_layout".into());
            }
            previous = end;
            lengths.push(size);
            parts.push(compose(target, vec![(a, bytes)], None)?);
        }
    } else {
        lengths.push(total as usize);
        parts.push(compose(target, segments, base)?);
    }
    if let Some(key) = key
        && (target != "nrf54l15"
            || parts[0].address != 0x20000
            || !super::mcuboot::authenticated(&parts[0].bytes, key))
    {
        return Err("signature verification failed".into());
    }
    let ranges = parts
        .iter()
        .zip(lengths)
        .map(|(p, n)| {
            let mut row = artifact(p.address, &p.bytes);
            row["effective"] = json!(n);
            row["padding"] = json!(p.bytes.len() - n);
            row["end"] = json!(
                p.address as usize
                    + if esp {
                        p.bytes.len().next_multiple_of(4096)
                    } else {
                        p.bytes.len()
                    }
            );
            row["policy"] = json!(if p.previous_md5.is_some() {
                "preserve"
            } else if p.bytes.len() != n {
                "erase_ff"
            } else {
                "exact"
            });
            row["previous_md5"] = json!(p.previous_md5);
            row
        })
        .collect::<Vec<_>>();
    let mut record = json!({"version":1,"target":target,"inputs":inputs,"base":source,"layout":layout_source,"ranges":ranges,"public_key":key});
    record["sha256"] = json!(digest(&serde_json::to_vec(&record)?));
    Ok(Plan { record, parts })
}

impl Plan {
    pub fn write(&self, path: &Path) -> Result<()> {
        let mut out = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(path)?;
        out.write_all(&serde_json::to_vec_pretty(&self.record)?)?;
        out.sync_all()?;
        Ok(())
    }
    pub fn load(path: &Path) -> Result<Self> {
        let v = read_json(path, 1 << 20)?;
        let specs = v["inputs"]
            .as_array()
            .ok_or("invalid_plan")?
            .iter()
            .map(|s| s["spec"].as_str().map(str::to_owned).ok_or("invalid_plan"))
            .collect::<std::result::Result<Vec<_>, _>>()?;
        let plan = prepare(
            v["target"].as_str().ok_or("invalid_plan")?,
            &specs,
            v["base"]["spec"].as_str(),
            v["layout"]["path"].as_str().map(Path::new),
            v["public_key"].as_str(),
        )?;
        if v != plan.record {
            return Err("invalid_plan".into());
        }
        Ok(plan)
    }
}
