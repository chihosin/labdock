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

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    draft: bool,
    prerelease: bool,
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    name: String,
    digest: Option<String>,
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

pub fn update(check: bool, requested: Option<&str>, json: bool) -> Result<()> {
    let current = Version::parse(VERSION)?;
    let requested = requested.map(version).transpose()?;
    let route = requested
        .as_ref()
        .map_or_else(|| "latest".to_owned(), |v| format!("tags/v{v}"));
    let repo = env!("CARGO_PKG_REPOSITORY");
    let api = repo
        .strip_prefix("https://github.com/")
        .ok_or("expected GitHub repository")?;
    let release: Release = serde_json::from_slice(&fetch(&format!(
        "https://api.github.com/repos/{api}/releases/{route}"
    ))?)?;
    let target = version(&release.tag_name)?;
    if release.draft
        || release.tag_name != format!("v{target}")
        || match &requested {
            None => release.prerelease || !target.pre.is_empty(),
            Some(v) => *v != target,
        }
    {
        return Err("unexpected GitHub release".into());
    }
    let available = if requested.is_some() {
        target != current
    } else {
        target > current
    };
    if check || !available {
        if json {
            println!(
                "{}",
                json!({"event":"update_check","current":VERSION,"target":target.to_string(),"available":available})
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
    let digest = release
        .assets
        .iter()
        .find(|a| a.name == "install.sh")
        .and_then(|a| a.digest.as_deref())
        .ok_or("missing installer digest")?;
    let script = fetch(&format!("{repo}/releases/download/v{target}/install.sh"))?;
    if digest != format!("sha256:{}", hex(&Sha256::digest(&script))) {
        return Err("installer checksum mismatch".into());
    }
    shell(std::str::from_utf8(&script)?, arg, json)?;
    if json {
        println!(
            "{}",
            json!({"event":"updated","previous":VERSION,"version":target.to_string()})
        );
    }
    Ok(())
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
