use crate::{Result, labels::Labels, service};
use clap::Args;
use serde_json::{Value, json};
#[cfg(test)]
use sha2::{Digest, Sha256};
use std::{net::SocketAddr, path::PathBuf};

#[derive(Args)]
pub(crate) struct Host {
    /// Name advertised during pairing (defaults to the system hostname).
    #[arg(long, visible_alias = "name", value_parser = parse_server_name)]
    server_name: Option<String>,
    #[arg(long)]
    fixture_only: bool,
    #[arg(
        long,
        help = "Private service lock and persistent reservation directory"
    )]
    state_dir: Option<PathBuf>,
    #[arg(
        long,
        help = "Existing private scratch directory, separate from durable state"
    )]
    staging_dir: Option<PathBuf>,
    #[arg(long, requires_all=["staging_dir","state_dir","no_tui"],help="Enable the private local management socket for rpcd")]
    local_admin: bool,
    #[arg(long, requires="staging_dir",value_parser=clap::value_parser!(u32).range(1..=256))]
    staging_mib: Option<u32>,
    #[arg(
        long,
        requires = "bind",
        help = "Wait for the selected tailnet address before serving"
    )]
    wait_network: bool,
    #[arg(long, requires = "fixture_only")]
    fixture_jobs: Option<PathBuf>,
    #[arg(long, help = "Loopback or local Tailscale IP, optionally with port")]
    bind: Option<String>,
    #[arg(long)]
    port: Option<u16>,
    #[arg(long)]
    local: bool,
    #[arg(long,value_parser=["manual","auto"],conflicts_with="fixture_only",help="Automatically publish attached USB serial ports (default), or use manual selection")]
    mode: Option<String>,
    #[arg(long,conflicts_with_all=["fixture_only","select","config"])]
    publish: Vec<String>,
    #[arg(
        long,
        requires = "publish",
        value_name = "SERIAL_ID",
        help = "Allow extra R2 UART profiles for this published ID"
    )]
    r2_line_settings: Vec<String>,
    #[arg(long,conflicts_with_all=["fixture_only","config","labels"],help="Select an online ID or terminal path, optionally followed by =alias")]
    select: Vec<String>,
    #[arg(long,conflicts_with_all=["fixture_only","labels"],help="Load a manual inventory snapshot")]
    config: Option<PathBuf>,
    /// Enable paired serial QUIC on the TCP port (headless only).
    #[arg(long,requires_all=["state_dir","no_tui"],conflicts_with="local_admin")]
    serial_quic: bool,
    #[arg(long)]
    /// Require client authentication also on loopback (always on for Tailscale).
    require_pairing: bool,
    #[arg(
        long = "grants",
        alias = "debug-grants",
        conflicts_with = "fixture_only"
    )]
    grants: Option<PathBuf>,
    #[arg(long, help = "Load display labels")]
    labels: Option<PathBuf>,
    #[arg(long)]
    no_tui: bool,
}

fn parse_server_name(value: &str) -> std::result::Result<String, String> {
    crate::management::valid_profile(value)
        .then(|| value.into())
        .ok_or_else(|| "invalid server name".into())
}

fn choose(current: &[Value], selectors: &[String]) -> Result<Vec<Value>> {
    let mut rows = Vec::new();
    for selector in selectors {
        let (name, alias) = selector.split_once('=').unwrap_or((selector, ""));
        let mut candidates = current
            .iter()
            .filter(|r| r["id"] == name || r["path"] == name);
        let mut row = candidates.next().ok_or("missing interface")?.clone();
        if name.is_empty() || candidates.next().is_some() {
            return Err("ambiguous selection".into());
        }
        row["alias"] = json!(alias);
        rows.push(row);
    }
    Ok(rows)
}

fn publication(rows: &[Value]) -> Result<(Vec<String>, Labels)> {
    let mut ids = Vec::new();
    for row in rows {
        let identity = row["identity"]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or("missing identity")?;
        let id = crate::registry::serial_id(identity);
        if row["strong_identity"] != true || row["kind"] != "serial" || row["id"] != id {
            return Err("expected a strong serial discovery record".into());
        }
        ids.push(id);
    }
    Ok((ids, Labels::records(rows)?))
}

impl Host {
    fn address(&self, structured: bool) -> Result<SocketAddr> {
        let ip = self.bind.as_deref().unwrap_or("127.0.0.1");
        let addr = if let Ok(addr) = ip.parse::<SocketAddr>() {
            if self.port.is_some() {
                return Err("specify the port only once".into());
            }
            addr
        } else {
            SocketAddr::new(ip.parse()?, self.port.unwrap_or(48200))
        };
        if self.local && !addr.ip().is_loopback() {
            return Err("--local requires loopback".into());
        }
        if !structured && !self.local && self.bind.is_none() {
            eprintln!("No verified Tailscale address. Using loopback only.")
        }
        Ok(addr)
    }

    fn selected(&self) -> Result<Vec<Value>> {
        if let Some(path) = &self.config {
            let metadata = path.symlink_metadata()?;
            if !metadata.is_file() || metadata.len() > 1024 * 1024 {
                return Err("invalid configuration".into());
            }
            let mut data: Value = serde_json::from_slice(&std::fs::read(path)?)?;
            let rows = data.get_mut("interfaces").ok_or("missing interfaces")?;
            return Ok(serde_json::from_value(rows.take())?);
        }
        let current = crate::hardware::live::discover()?;
        let rows = current["interfaces"]
            .as_array()
            .ok_or("missing inventory")?;
        choose(rows, &self.select)
    }

    pub(crate) async fn run(self, structured: bool) -> Result<()> {
        if self.fixture_only && self.staging_dir.is_some() && !self.local_admin {
            return Err("fixture staging requires --local-admin".into());
        }
        let mut addr = self.address(structured)?;
        if addr.port() == 0
            && let Ok(port) = std::env::var("LABDOCK_REEXEC_PORT")
        {
            addr.set_port(port.parse()?);
        }
        let tui = !structured && !self.no_tui && crate::tui::interactive();
        let mut state = self.state_dir.clone();
        if (tui || self.require_pairing || !addr.ip().is_loopback())
            && state.is_none()
            && self.grants.is_none()
            && !self.fixture_only
        {
            use std::os::unix::fs::DirBuilderExt;
            let base = crate::state::root().ok_or("specify --state-dir")?;
            std::fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(&base)?;
            state = Some(base.join("host"));
        }
        let mut edits = std::collections::BTreeMap::new();
        let mut labels = self.labels.as_deref().map(Labels::load).transpose()?;
        let fixed = !self.publish.is_empty() || !self.select.is_empty() || self.config.is_some();
        let automatic = !self.fixture_only
            && match self.mode.as_deref() {
                Some("manual") => false,
                Some("auto") => true,
                _ => !fixed,
            };
        if automatic && fixed {
            return Err(
                "--mode auto discovers USB serial ports and cannot use a fixed selection".into(),
            );
        }
        let ids = if automatic {
            Some(Vec::new())
        } else if self.fixture_only {
            None
        } else if !self.publish.is_empty() {
            Some(self.publish)
        } else {
            let selected = if self.config.is_none() && self.select.is_empty() {
                if !tui {
                    return Err(
                        "manual mode requires --publish, --select or --config without a terminal"
                            .into(),
                    );
                }
                let saved = state
                    .as_deref()
                    .or_else(|| self.grants.as_deref().and_then(std::path::Path::parent))
                    .map(Labels::saved)
                    .transpose()?
                    .unwrap_or_default();
                let Some(rows) = crate::tui::select(&addr.to_string(), &saved, &mut edits).await?
                else {
                    return Ok(());
                };
                rows
            } else {
                self.selected()?
            };
            let (ids, imported) = publication(&selected)?;
            if labels.is_none() {
                labels = Some(imported)
            }
            Some(ids)
        };
        if self
            .r2_line_settings
            .iter()
            .any(|id| !ids.as_ref().is_some_and(|ids| ids.contains(id)))
        {
            return Err("R2 line settings require an explicitly published serial ID".into());
        }
        service::serve(
            addr,
            self.fixture_jobs,
            ids.map(|ids| service::Publication {
                automatic,
                ids,
                r2_lines: self.r2_line_settings,
            }),
            self.require_pairing || self.serial_quic,
            self.grants,
            service::Storage {
                server_name: self.server_name.unwrap_or_else(crate::management::hostname),
                resume_picker: !automatic && !fixed && !self.fixture_only,
                state,
                edits,
                scratch: self.staging_dir,
                admin: self.local_admin,
                serial_quic: self.serial_quic,
                limit: self.staging_mib.unwrap_or(128) as usize * (1 << 20),
                wait_network: self.wait_network,
                tui,
            },
            labels,
        )
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn manual_selection_is_bound_to_identity() {
        let identity = "123:example:port";
        let id = format!("serial-{}", &crate::hex(&Sha256::digest(identity))[..20]);
        let row = json!({"id":id,"identity":identity,"kind":"serial","strong_identity":true,"path":"/dev/ttyACM5"});
        let rows = choose(
            std::slice::from_ref(&row),
            &["/dev/ttyACM5=Board".to_string()],
        )
        .unwrap();
        let (ids, labels) = publication(&rows).unwrap();
        assert_eq!(ids, std::slice::from_ref(&id));
        assert_eq!(
            labels.validate(&json!(rows)).unwrap().resolve("Board"),
            Ok(id.as_str())
        );
        assert!(choose(&[row.clone(), row.clone()], &[id]).is_err());
        for (key, value) in [
            ("identity", json!("replacement")),
            ("kind", json!("probe")),
            ("strong_identity", json!(false)),
        ] {
            let mut bad = row.clone();
            bad[key] = value;
            assert!(publication(&[bad]).is_err())
        }
    }
}
