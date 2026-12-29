use crate::{Result, VERSION, hex, state::write_private};
use semver::Version;
use serde::Deserialize;
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

fn home() -> Result<PathBuf> {
    env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .ok_or_else(|| "set an absolute HOME".into())
}

enum Installation {
    User,
    OpenWrt,
}

impl Installation {
    fn current() -> Result<Self> {
        let exe = env::current_exe()?.canonicalize()?;
        if exe == Path::new("/usr/lib/meshbus-labdock/labdock")
            && Path::new("/etc/openwrt_release").is_file()
        {
            return Ok(Self::OpenWrt);
        }
        let home = home()?;
        let root = home.join(".local/share/meshbus-labdock");
        let entry = home.join(".local/bin/labdock");
        if fs::read_link(&entry).ok() == Some(root.join("current/labdock"))
            && entry.canonicalize()? == exe
            && exe.parent().and_then(Path::parent) == Some(&root.join("releases").canonicalize()?)
        {
            return Ok(Self::User);
        }
        Err("unmanaged executable; use the original installer or package manager".into())
    }
}

fn shell(script: &str, arg: &str, json: bool) -> Result<()> {
    let mut cmd = Command::new("sh");
    cmd.args(["-c", script, "install.sh", arg])
        .stdin(Stdio::null());
    if json {
        let result = cmd.output()?;
        if !result.status.success() {
            return Err(format!(
                "installer failed: {}",
                String::from_utf8_lossy(&result.stderr).trim()
            )
            .into());
        }
    } else if !cmd.status()?.success() {
        return Err("installer failed".into());
    }
    Ok(())
}

pub fn uninstall(json: bool) -> Result<()> {
    let script = match Installation::current()? {
        Installation::User => include_str!("../install.sh"),
        Installation::OpenWrt => include_str!("../packaging/openwrt/setup.sh"),
    };
    shell(script, "--uninstall", json)?;
    if json {
        println!("{}", json!({"event":"uninstalled","state_retained":true}));
    }
    Ok(())
}

fn fetch(url: &str) -> Result<Vec<u8>> {
    let result = Command::new("curl")
        .args([
            "-qfsSL",
            "--proto",
            "=https",
            "--proto-redir",
            "=https",
            "--connect-timeout",
            "10",
            "--max-time",
            "60",
            "--max-filesize",
            "1048576",
            url,
        ])
        .output()?;
    if !result.status.success() {
        return Err(format!(
            "cannot download {url}: {}",
            String::from_utf8_lossy(&result.stderr).trim()
        )
        .into());
    }
    Ok(result.stdout)
}

fn version(tag: &str) -> Result<Version> {
    let v = Version::parse(tag.strip_prefix('v').unwrap_or(tag))?;
    if !v.build.is_empty() {
        return Err("release versions cannot contain build metadata".into());
    }
    Ok(v)
}

#[derive(Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum Channel {
    Stable,
    Main,
    Nightly,
}

impl Channel {
    fn name(self) -> &'static str {
        match self {
            Self::Stable => "stable",
            Self::Main => "main",
            Self::Nightly => "nightly",
        }
    }

    // The installed executable carries its channel, including on OpenWrt and rollback.
    fn installed(version: &Version) -> Self {
        let mut fields = version.pre.split('.');
        let channel = match fields.next() {
            Some("main") => Self::Main,
            Some("nightly") => Self::Nightly,
            _ => return Self::Stable,
        };
        for _ in 0..2 {
            if fields.next().and_then(|p| p.parse::<u64>().ok()).is_none() {
                return Self::Stable;
            }
        }
        match (
            fields.next().and_then(|p| p.strip_prefix('g')),
            fields.next(),
        ) {
            (Some(sha), None) if sha.len() == 40 && sha.bytes().all(|b| b.is_ascii_hexdigit()) => {
                channel
            }
            _ => Self::Stable,
        }
    }
}

#[derive(Deserialize)]
struct Index {
    schema: u8,
    version: String,
    sha256: String,
}

struct Candidate {
    version: Version,
    url: String,
    digest: String,
}

const RELEASES: &str = concat!(env!("CARGO_PKG_REPOSITORY"), "/releases");

fn select(channel: Channel, requested: Option<&Version>, refresh: bool) -> Result<Candidate> {
    let candidate = if channel == Channel::Stable {
        let route = requested.map_or_else(
            || "latest/download".to_owned(),
            |v| format!("download/v{v}"),
        );
        let sums = String::from_utf8(fetch(&format!("{RELEASES}/{route}/SHA256SUMS"))?)?;
        let mut source = None;
        let mut digest = None;
        for line in sums.lines() {
            let (hash, name) = line.split_once("  ").ok_or("invalid SHA256SUMS")?;
            if name == "install.sh" && digest.replace(hash).is_some() {
                return Err("duplicate installer".into());
            }
            if let Some(value) = name
                .strip_prefix("labdock-")
                .and_then(|n| n.strip_suffix("-source.tar.gz"))
                && source.replace(value).is_some()
            {
                return Err("duplicate source".into());
            }
        }
        let target = version(source.ok_or("missing source release")?)?;
        if requested.map_or(!target.pre.is_empty(), |v| v != &target) {
            return Err("unexpected release version".into());
        }
        Candidate {
            url: format!("{RELEASES}/download/v{target}/install.sh"),
            version: target,
            digest: digest.ok_or("missing installer digest")?.to_owned(),
        }
    } else {
        let name = channel.name();
        let suffix = if refresh {
            format!("?refresh={}", uuid::Uuid::new_v4())
        } else {
            String::new()
        };
        let index: Index = serde_json::from_slice(&fetch(&format!(
            "https://labdock.chihosin.ink/channels/{name}.json{suffix}"
        ))?)?;
        let target = version(&index.version)?;
        if index.schema != 1
            || target.to_string() != index.version
            || Channel::installed(&target) != channel
        {
            return Err("unexpected development build".into());
        }
        Candidate {
            url: format!("{RELEASES}/download/{name}-builds/v{target}-install.sh"),
            version: target,
            digest: index.sha256,
        }
    };
    if candidate.digest.len() != 64 || !candidate.digest.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("invalid installer digest".into());
    }
    Ok(candidate)
}

pub fn update(
    check: bool,
    requested: Option<&str>,
    channel: Option<Channel>,
    json: bool,
) -> Result<()> {
    let current = Version::parse(VERSION)?;
    let requested = requested.map(version).transpose()?;
    let selected = if requested.is_some() {
        Channel::Stable
    } else {
        channel.unwrap_or_else(|| Channel::installed(&current))
    };
    let mut candidate = select(selected, requested.as_ref(), false)?;
    let mut refreshed = false;
    loop {
        let target = &candidate.version;
        let available = if requested.is_some() || channel.is_some() {
            target != &current
        } else {
            target > &current
        };
        if check || !available {
            if json {
                println!(
                    "{}",
                    json!({"event":"update_check","current":VERSION,"target":target.to_string(),"available":available,"channel":selected.name()})
                );
            } else {
                println!(
                    "Installed {current}, selected {target}. {}",
                    if available {
                        "Update available."
                    } else {
                        "No change."
                    }
                );
            }
            return Ok(());
        }
        let arg = match Installation::current()? {
            Installation::User => "--user",
            Installation::OpenWrt => "--openwrt",
        };
        let script = match fetch(&candidate.url) {
            Ok(data) => data,
            Err(error) if selected != Channel::Stable && !refreshed => {
                refreshed = true;
                let next = select(selected, None, true)?;
                if next.version <= candidate.version {
                    return Err(error);
                }
                candidate = next;
                continue;
            }
            Err(error) => return Err(error),
        };
        if candidate.digest != hex(&Sha256::digest(&script)) {
            return Err("installer checksum mismatch".into());
        }
        shell(std::str::from_utf8(&script)?, arg, json)?;
        if json {
            println!(
                "{}",
                json!({"event":"updated","previous":VERSION,"version":target.to_string(),"channel":selected.name()})
            );
        }
        return Ok(());
    }
}

#[derive(clap::Subcommand)]
pub enum Skill {
    /// Install or refresh the Skill bundled with this binary.
    Install,
    /// Remove the unmodified, managed Skill.
    Uninstall,
}

impl Skill {
    pub fn run(self, json: bool) -> Result<()> {
        let path = home()?.join(".agents/skills/meshbus-labdock");
        let agents = path.join("agents");
        let files = [
            (
                &path,
                "SKILL.md",
                include_bytes!("../.agents/skills/meshbus-labdock/SKILL.md").as_slice(),
            ),
            (
                &agents,
                "openai.yaml",
                include_bytes!("../.agents/skills/meshbus-labdock/agents/openai.yaml").as_slice(),
            ),
            (
                &path,
                "serial.md",
                include_bytes!("../.agents/skills/meshbus-labdock/serial.md").as_slice(),
            ),
            (
                &path,
                "flash.md",
                include_bytes!("../.agents/skills/meshbus-labdock/flash.md").as_slice(),
            ),
            (
                &path,
                "recovery.md",
                include_bytes!("../.agents/skills/meshbus-labdock/recovery.md").as_slice(),
            ),
            (
                &path,
                "debug.md",
                include_bytes!("../.agents/skills/meshbus-labdock/debug.md").as_slice(),
            ),
            (
                &path,
                "sharing.md",
                include_bytes!("../.agents/skills/meshbus-labdock/sharing.md").as_slice(),
            ),
        ];
        let marker = path.join(".labdock");
        let present = path.try_exists()?;
        let mut managed = files.len();
        if present {
            let mut hashes = String::new();
            if path.is_symlink() || agents.is_symlink() || marker.is_symlink() || !marker.is_file()
            {
                return Err("unmanaged Skill directory; keep it or move it aside first".into());
            }
            let saved = fs::read_to_string(&marker)?;
            if saved.len() == 128 {
                managed = 2;
                if files[managed..].iter().any(|(dir,name,_)|!matches!(dir.join(name).symlink_metadata(),Err(e) if e.kind()==std::io::ErrorKind::NotFound)){
                    return Err("Skill references already exist".into())
                }
            }
            for &(dir, name, _) in &files[..managed] {
                let file = dir.join(name);
                if file.is_symlink() || !file.is_file() {
                    return Err("Skill files changed; refusing to replace them".into());
                }
                hashes.push_str(&hex(&Sha256::digest(fs::read(file)?)));
            }
            if saved != hashes {
                return Err("Skill has local edits; refusing to overwrite them".into());
            }
        }
        let event = match self {
            Self::Install => {
                fs::create_dir_all(&agents)?;
                let mut hashes = String::new();
                for (dir, name, bytes) in files {
                    write_private(dir, name, bytes)?;
                    hashes.push_str(&hex(&Sha256::digest(bytes)));
                }
                write_private(&path, ".labdock", hashes.as_bytes())?;
                "skill_installed"
            }
            Self::Uninstall => {
                if present {
                    for &(dir, name, _) in &files[..managed] {
                        fs::remove_file(dir.join(name))?;
                    }
                    fs::remove_file(marker)?;
                    for dir in [&agents, &path] {
                        if fs::read_dir(dir)?.next().is_none() {
                            fs::remove_dir(dir)?;
                        }
                    }
                }
                "skill_uninstalled"
            }
        };
        if json {
            println!("{}", json!({"event":event,"path":path}));
        } else {
            println!(
                "{} {}",
                if matches!(self, Self::Install) {
                    "Installed"
                } else {
                    "Removed"
                },
                path.display()
            );
        }
        Ok(())
    }
}
