mod bridge;
mod console;
mod dashboard;
mod debug;
mod hardware;
mod host;
mod image;
mod install;
mod jobs;
mod labels;
mod management;
mod physical;
mod registry;
mod riscv;
mod serial;
mod service;
mod tui;
#[cfg(test)]
mod vector_tests;
mod wire;

use clap::{Parser, Subcommand};
use serde_json::{Value, json};
use std::{io, path::PathBuf, time::Duration};
use tokio::net::TcpStream;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

fn state_root() -> Option<PathBuf> {
    let absolute = |name| {
        std::env::var_os(name)
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
    };
    absolute("XDG_STATE_HOME")
        .or_else(|| absolute("HOME").map(|h| h.join(".local/state")))
        .map(|p| p.join("meshbus-labdock"))
}

fn physical_target(name: &str) -> &str {
    match name {
        "nrf54l" => "nrf54l15",
        _ => name,
    }
}

const VERSION: &str = match option_env!("LABDOCK_RELEASE_VERSION") {
    Some(v) => v,
    None => env!("CARGO_PKG_VERSION"),
};

#[derive(Parser)]
#[command(name = "labdock", version = VERSION, about = "LabDock · Remote hardware access", after_help = "Copyright LabDock contributors. GPL-3.0-or-later, without warranty.
https://github.com/chihosin/labdock/blob/main/LICENSE")]
struct Cli {
    #[arg(long)]
    endpoint: Option<String>,
    #[arg(long)]
    controller: Option<String>,
    #[arg(long)]
    profile: Option<PathBuf>,
    #[arg(long)]
    json: bool,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Check for or install a GitHub release on this machine.
    Update {
        /// Report the selected version without installing it.
        #[arg(long)]
        check: bool,
        #[arg(long)]
        json: bool,
        /// Select an exact release, including a prerelease or an older version.
        #[arg(long)]
        version: Option<String>,
    },
    /// Remove this managed installation and retain private state and receipts.
    Uninstall,
    /// Manage the optional Agent Skill for this user.
    #[command(subcommand)]
    Skill(install::Skill),
    Serve(host::Host),
    /// Request access to a device host.
    Pair(management::Pair),
    /// List paired hosts without exposing credentials.
    Hosts,
    /// Choose the default paired host.
    Use {
        name: String,
    },
    /// Remove a local host credential.
    Unpair {
        name: String,
    },
    /// Review pairing requests and revoke paired clients.
    Clients(management::Clients),
    #[command(hide = true)]
    Rpcd(service::admin::Adapter),
    Discover,
    List,
    #[command(about = "Show devices and recent tasks without opening any device")]
    Dashboard {
        #[arg(long)]
        once: bool,
    },
    Serial(console::Console),
    Flash(jobs::transfer::Flash),
    #[command(about = "Check an image offline and print the exact upload range and SHA-256")]
    Image {
        #[arg(long,value_parser=["nrf54l","nrf54l15","esp32c6","esp32c3","esp32s3"])]
        target: String,
        #[arg(required = true, help = "BIN@ADDRESS, Intel HEX or R2 ARM ELF")]
        image: Vec<String>,
        #[arg(
            long,
            help = "Retain unmodified ESP sector bytes from a trusted BIN@ADDRESS"
        )]
        preserve_from: Option<String>,
        #[arg(
            long,
            help = "Verify an R2 application with a hex-encoded DER public key"
        )]
        public_key_der_hex: Option<String>,
    },
    Job {
        task_id: uuid::Uuid,
        #[arg(long)]
        expected_instance_id: Option<uuid::Uuid>,
        #[arg(long)]
        receipts: Option<PathBuf>,
        #[arg(
            long,
            conflicts_with = "wait",
            help = "Read a trusted terminal result file or private server journal offline"
        )]
        archive: Option<PathBuf>,
        #[arg(long)]
        wait: bool,
    },
    Bridge(bridge::Bridge),
    Debug {
        interface: Option<String>,
        #[arg(long)]
        target: Option<String>,
        #[arg(long,value_parser=["inspect","snapshot","dual-snapshot","step","reset","digest","rom-reset"])]
        once: Option<String>,
        #[arg(long,value_parser=clap::value_parser!(u8).range(0..=1))]
        core: Option<u8>,
        #[arg(
            long,
            conflicts_with = "once",
            help = "Open one approved physical debug session"
        )]
        grant: Option<uuid::Uuid>,
        #[command(flatten)]
        policy: crate::debug::arm::Policy,
    },
    Lab {
        #[command(subcommand)]
        command: Lab,
    },
}

#[derive(Subcommand)]
enum Lab {
    #[command(about = "Measure a staged ESP32-C6 fixture over one SSH connection")]
    C6(hardware::session::Client),
    #[command(about = "Inspect a staged R2 via SWD, optionally request one system reset")]
    R2(hardware::session::R2),
    Run {
        #[arg(long)]
        case_file: PathBuf,
        #[arg(long)]
        case_sha256: Option<String>,
        #[arg(long)]
        out: PathBuf,
    },
}

fn discover() -> Result<Value> {
    hardware::live::discover()
}

async fn connect(addr: &str) -> io::Result<TcpStream> {
    let mut socket = dial(addr).await?;
    management::authenticate(&mut socket).await?;
    Ok(socket)
}
async fn dial(addr: &str) -> io::Result<TcpStream> {
    let socket = tokio::time::timeout(Duration::from_secs(10), TcpStream::connect(addr)).await??;
    socket.set_nodelay(true)?;
    Ok(socket)
}

async fn request(addr: &str, msg: Value) -> Result<Value> {
    let mut stream = connect(addr).await?;
    wire::send(&mut stream, &msg).await?;
    let response = wire::receive(&mut stream, 30).await?;
    if response["event"] == "error" {
        return Err(response.to_string().into());
    }
    Ok(response)
}

async fn run(mut cli: Cli) -> Result<()> {
    if matches!(
        cli.command,
        Command::Update { .. } | Command::Uninstall | Command::Skill(_)
    ) && (cli.endpoint.is_some() || cli.controller.is_some() || cli.profile.is_some())
    {
        return Err("local installation commands cannot target a remote host".into());
    }
    let mut profile = console::Profile::default();
    if let Some(path) = &cli.profile {
        if path.components().count() > 1
            || path.extension().is_some_and(|v| v == "json") && path.is_file()
        {
            profile = console::Profile::load(path)?;
        } else {
            profile.endpoint = management::endpoint(Some(path.to_str().ok_or("invalid profile")?))?;
        }
    }
    if cli.endpoint.is_none() {
        cli.endpoint = profile.endpoint.take();
    }
    if cli.endpoint.is_none()
        && matches!(
            cli.command,
            Command::Serial(_)
                | Command::Flash(_)
                | Command::Job { .. }
                | Command::Bridge(_)
                | Command::Debug { .. }
                | Command::Dashboard { .. }
                | Command::List
                | Command::Clients(_)
        )
    {
        cli.endpoint = management::endpoint(None)?;
    }
    match cli.command {
        Command::Update { check, version, .. } => {
            install::update(check, version.as_deref(), cli.json)
        }
        Command::Uninstall => install::uninstall(cli.json),
        Command::Skill(skill) => skill.run(cli.json),
        Command::Pair(pair) => pair.run(cli.json).await,
        Command::Hosts => management::hosts(),
        Command::Use { name } => management::select(name),
        Command::Unpair { name } => management::forget(name),
        Command::Clients(cmd) => cmd.run(cli.endpoint.as_deref()).await,
        Command::Image {
            target,
            image,
            public_key_der_hex,
            preserve_from,
        } => {
            let target = physical_target(&target);
            let image::Physical {
                address,
                bytes,
                previous_md5,
            } = image::physical(target, &image, preserve_from.as_deref())?;
            if let Some(key) = public_key_der_hex
                && (target != "nrf54l15"
                    || address != 0x20000
                    || !image::mcuboot::authenticated(&bytes, &key))
            {
                return Err("application signature verification failed".into());
            }
            let mut result = image::artifact(address, &bytes);
            if let Some(previous) = previous_md5 {
                result["previous_md5"] = json!(previous);
            }
            println!("{result}");
            Ok(())
        }
        Command::Discover => {
            println!("{}", discover()?);
            Ok(())
        }
        Command::Rpcd(adapter) => adapter.run(),
        Command::Serve(args) => args.run(cli.json).await,
        Command::Serial(console) => {
            if console.handoff_grant.is_some() && cli.controller.is_none() {
                return Err("--handoff-grant requires an explicit --controller".into());
            }
            console
                .run(
                    &cli.endpoint.ok_or("explicit --endpoint required")?,
                    bridge::controller(cli.controller),
                    cli.json,
                    profile,
                )
                .await
        }
        Command::Bridge(bridge) => {
            bridge
                .run(
                    &cli.endpoint.ok_or("explicit --endpoint required")?,
                    bridge::controller(cli.controller),
                    profile,
                )
                .await
        }
        Command::Debug {
            interface,
            target,
            once,
            core,
            grant,
            policy,
        } => {
            let interface = interface.or(profile.interface).ok_or("missing interface")?;
            let target = target.or(profile.target).ok_or("missing target")?;
            if let Some(grant) = grant {
                return debug::control::run(
                    &cli.endpoint.ok_or("explicit --endpoint required")?,
                    bridge::controller(cli.controller),
                    interface,
                    (&target, core),
                    grant,
                    policy,
                    None,
                )
                .await;
            }
            if core.is_some() && once.is_none() {
                return Err("core requires --once or --grant".into());
            }
            debug::client(
                &cli.endpoint.ok_or("explicit --endpoint required")?,
                bridge::controller(cli.controller),
                interface,
                target,
                once,
                core,
            )
            .await
        }
        Command::Flash(flash) => {
            flash
                .run(
                    &cli.endpoint.ok_or("explicit --endpoint required")?,
                    bridge::controller(cli.controller),
                    profile,
                )
                .await
        }
        Command::Job {
            task_id,
            expected_instance_id,
            receipts,
            archive,
            wait,
        } => {
            let endpoint = cli.endpoint.ok_or("explicit --endpoint required")?;
            let optional =
                receipts.is_none() && archive.is_none() && expected_instance_id.is_some();
            let dir = receipts.map_or_else(jobs::transfer::default_receipts, Ok)?;
            let mut receipt = None;
            let instance = if optional && !jobs::transfer::Receipt::exists(&dir, task_id)? {
                expected_instance_id.ok_or("missing instance")?
            } else {
                let (r, id) = jobs::transfer::Receipt::load(&dir, task_id, &endpoint)?;
                if expected_instance_id.is_some_and(|e| e != id) {
                    return Err("instance_changed".into());
                }
                receipt = Some(r);
                id
            };
            let task = if let Some(path) = archive {
                receipt
                    .as_mut()
                    .ok_or("missing receipt")?
                    .archive(&path, task_id, instance)?
            } else {
                jobs::transfer::query(&endpoint, task_id, instance, receipt.as_mut(), wait).await?
            };
            jobs::transfer::print_task(&task)
        }
        Command::Dashboard { once } => {
            dashboard::run(
                &cli.endpoint.ok_or("explicit --endpoint required")?,
                once,
                cli.json,
            )
            .await
        }
        Command::List => {
            let response = request(
                &cli.endpoint.ok_or("explicit --endpoint required")?,
                json!({"op":"list","v":1}),
            )
            .await?;
            if response["event"] != "inventory" || !response["interfaces"].is_array() {
                return Err("invalid inventory".into());
            }
            println!("{response}");
            Ok(())
        }
        Command::Lab {
            command: Lab::R2(client),
        } => {
            if cli.endpoint.is_some() || cli.controller.is_some() || cli.profile.is_some() {
                return Err("lab r2 only accepts a dedicated SSH destination".into());
            }
            client.run()
        }
        Command::Lab {
            command: Lab::C6(client),
        } => {
            if cli.endpoint.is_some() || cli.controller.is_some() || cli.profile.is_some() {
                return Err("lab c6 only accepts a dedicated SSH destination".into());
            }
            client.run()
        }
        Command::Lab {
            command:
                Lab::Run {
                    case_file,
                    out,
                    case_sha256,
                },
        } => hardware::lab(&case_file, &out, case_sha256.as_deref()).await,
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> std::process::ExitCode {
    let mut cli = Cli::parse();
    cli.json |= matches!(cli.command, Command::Update { json: true, .. });
    let structured = cli.json;
    match run(cli).await {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(e) => {
            if structured {
                let mut error = json!({"event":"error","message":e.to_string()});
                if let Some(flash) = e.downcast_ref::<jobs::transfer::UnconfirmedFlash>() {
                    error["task_id"] = json!(flash.0);
                    error["recover_with"] = json!("job");
                    error["replay"] = json!(false);
                }
                if let Some(pending) = e.downcast_ref::<jobs::transfer::PendingRanges>() {
                    error["task_id"] = json!(pending.task_id);
                    error["observed_ranges"] = json!(pending.events);
                    error["replay"] = json!(false);
                }
                eprintln!("{error}")
            } else {
                eprintln!("labdock: {e}")
            }
            std::process::ExitCode::FAILURE
        }
    }
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut s = String::with_capacity(2 * bytes.len());
    for b in bytes {
        write!(s, "{b:02x}").unwrap();
    }
    s
}
