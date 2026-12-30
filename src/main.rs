// SPDX-FileCopyrightText: 2026 Chiho Sin
// SPDX-License-Identifier: GPL-3.0-or-later

mod agent;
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
mod network;
#[cfg(feature = "quic")]
mod quic;
mod registry;
mod serial;
mod service;
mod state;
mod tui;
#[cfg(test)]
mod vector_tests;
mod wire;

use clap::{Parser, Subcommand};
use serde_json::json;
use std::path::PathBuf;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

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
#[command(name = "labdock", version = VERSION, about = "LabDock · Remote hardware access", after_help = "Copyright (C) 2026 Chiho Sin. GPL-3.0-or-later, without warranty.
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
    /// Emit a single private-evidence-backed JSON result.
    #[arg(long, requires = "json")]
    summary: bool,
    #[arg(long, requires = "summary")]
    selection: Option<uuid::Uuid>,
    #[arg(long,requires="summary",value_parser=clap::value_parser!(u64).range(1..=86400000))]
    timeout_ms: Option<u64>,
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
        /// Switch channels. Without a selector, follow the installed build.
        #[arg(long, value_enum, conflicts_with = "version")]
        channel: Option<install::Channel>,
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
    /// Describe local bounded operations as JSON without contacting a host.
    Capabilities,
    List {
        interface: Option<String>,
        #[arg(long)]
        capability: Option<String>,
    },
    Capture(agent::capture::Query),
    /// Read a local evidence record without contacting a host.
    Run {
        id: uuid::Uuid,
        #[arg(long)]
        full: bool,
    },
    #[command(about = "Show devices and recent tasks without opening any device")]
    Dashboard {
        #[arg(long)]
        once: bool,
    },
    Serial(console::Console),
    /// Upload firmware for a verified native programming task on the device host.
    Flash(jobs::transfer::Flash),
    #[command(about = "Check an image offline and print the exact upload range and SHA-256")]
    Image {
        #[arg(long,value_parser=["nrf54l","nrf54l15","esp32c6","esp32c3","esp32s3"])]
        target: String,
        #[arg(required = true, help = "BIN@ADDRESS, Intel HEX or R2 ARM ELF")]
        image: Vec<String>,
        /// Write a private plan for later validation by flash.
        #[arg(long)]
        plan: Option<PathBuf>,
        /// Reviewed ESP sector boundaries and explicit tail policy.
        #[arg(long, requires = "plan")]
        layout: Option<PathBuf>,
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
    /// Wait for up to eight existing tasks from a private manifest.
    Jobs {
        manifest: PathBuf,
    },
    Job {
        #[arg(long,conflicts_with_all=["archive","wait"])]
        verify: Option<PathBuf>,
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
    /// Connect an external tool to a serial port or debugger. For managed writes use flash.
    Bridge(bridge::Bridge),
    Debug {
        #[arg(long, requires = "once")]
        check: bool,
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
    C6(hardware::lab::C6),
    #[command(about = "Inspect a staged R2 via SWD, optionally request one system reset")]
    R2(hardware::lab::R2),
    Run {
        #[arg(long)]
        case_file: PathBuf,
        #[arg(long)]
        case_sha256: Option<String>,
        #[arg(long)]
        out: PathBuf,
    },
}

async fn run(mut cli: Cli, mut report: Option<&mut agent::Run>) -> Result<()> {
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
                | Command::List { .. }
                | Command::Clients(_)
        )
    {
        cli.endpoint = management::endpoint(None)?;
    }
    match cli.command {
        Command::Update {
            check,
            version,
            channel,
            ..
        } => install::update(check, version.as_deref(), channel, cli.json),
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
            plan,
            layout,
            public_key_der_hex,
            preserve_from,
        } => {
            let target = physical_target(&target);
            if plan.is_some() || report.is_some() {
                let prepared = image::plan::prepare(
                    target,
                    &image,
                    preserve_from.as_deref(),
                    layout.as_deref(),
                    public_key_der_hex.as_deref(),
                )?;
                if let Some(path) = plan {
                    prepared.write(&path)?;
                }
                if let Some(run) = report {
                    run.summary["target"] = json!(target);
                    run.summary["stage"] = json!("image");
                    run.summary["plan_sha256"] = prepared.record["sha256"].clone();
                    run.summary["ranges"] = json!(prepared.parts.len());
                    run.detail["plan"] = prepared.record;
                } else {
                    println!("{}", prepared.record);
                }
                return Ok(());
            }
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
            println!("{}", hardware::live::discover()?);
            Ok(())
        }
        Command::Rpcd(adapter) => adapter.run(),
        Command::Serve(args) => args.run(cli.json).await,
        Command::Serial(console) => {
            if let Some(run) = report {
                return console
                    .bounded(
                        &cli.endpoint.ok_or("explicit --endpoint required")?,
                        bridge::controller(cli.controller),
                        profile,
                        run,
                    )
                    .await;
            }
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
            check,
            target,
            once,
            core,
            grant,
            policy,
        } => {
            let interface = interface.or(profile.interface).ok_or("missing interface")?;
            let target = target.or(profile.target).ok_or("missing target")?;
            if check && report.is_none() || report.is_some() && once.is_none() {
                return Err("unsupported".into());
            }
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
                (report, check),
            )
            .await
        }
        Command::Flash(flash) => {
            flash
                .run(
                    &cli.endpoint.ok_or("explicit --endpoint required")?,
                    bridge::controller(cli.controller),
                    profile,
                    report,
                )
                .await
        }
        Command::Jobs { manifest } => {
            jobs::recovery::batch(&manifest, report.ok_or("use --json --summary")?).await
        }
        Command::Job {
            task_id,
            verify,
            expected_instance_id,
            receipts,
            archive,
            wait,
        } => {
            if let Some(run) = report.as_deref_mut() {
                run.summary["task_id"] = json!(task_id);
                run.summary["stage"] = json!("query");
            }
            let endpoint = cli.endpoint.ok_or("explicit --endpoint required")?;
            let optional =
                receipts.is_none() && archive.is_none() && expected_instance_id.is_some();
            let dir = receipts.map_or_else(jobs::transfer::default_receipts, Ok)?;
            let mut receipt = None;
            let instance = if optional && !jobs::transfer::Receipt::exists(&dir, task_id)? {
                expected_instance_id.ok_or("missing instance")?
            } else {
                let (r, id) =
                    jobs::transfer::Receipt::load(&dir, task_id, &endpoint, report.is_some())
                        .await?;
                if expected_instance_id.is_some_and(|e| e != id) {
                    return Err("instance_changed".into());
                }
                receipt = Some(r);
                id
            };
            if let Some(proof) = verify {
                return receipt
                    .ok_or("missing receipt")?
                    .verify(&proof, report.ok_or("use --json --summary")?);
            }
            let task = if let Some(path) = archive {
                let task = receipt
                    .as_mut()
                    .ok_or("missing receipt")?
                    .archive(&path, task_id, instance)
                    .await?;
                if let Some(run) = report.as_deref_mut()
                    && task["state"] == "succeeded"
                    && let Some(ranges) = task["ranges"].as_array()
                {
                    run.summary["verified_addresses"] = serde_json::Value::Array(
                        ranges
                            .iter()
                            .filter(|r| r["state"] == "verified")
                            .map(|r| r["address"].clone())
                            .collect(),
                    );
                }
                task
            } else {
                jobs::transfer::query(&endpoint, task_id, instance, receipt.as_mut(), wait).await?
            };
            jobs::transfer::print_task(&task, report)
        }
        Command::Dashboard { once } => {
            dashboard::run(
                &cli.endpoint.ok_or("explicit --endpoint required")?,
                once,
                cli.json,
            )
            .await
        }
        Command::Capabilities | Command::Capture(_) | Command::Run { .. } => unreachable!(),
        Command::List {
            interface,
            capability,
        } => {
            let addr = cli.endpoint.ok_or("explicit --endpoint required")?;
            if report.is_none() && (interface.is_some() || capability.is_some()) {
                return Err("use --json --summary".into());
            }
            let response = network::request(&addr, json!({"op":"list","v":1})).await?;
            if response["event"] != "inventory" || !response["interfaces"].is_array() {
                return Err("invalid inventory".into());
            }
            if let Some(run) = report {
                return run.inventory(response, interface, capability, &addr);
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
        } => hardware::lab::run(&case_file, &out, case_sha256.as_deref()).await,
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> std::process::ExitCode {
    let mut cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(e) if e.use_stderr() && std::env::args_os().any(|v| v == "--summary") => {
            return failure("invalid_arguments");
        }
        Err(e) => e.exit(),
    };
    cli.json |= matches!(cli.command, Command::Update { json: true, .. });
    let structured = cli.json;
    if matches!(cli.command, Command::Capabilities) {
        println!(
            "{}",
            json!({
                "scope":"client","version":VERSION,
                "summary":["list","serial","image","flash","job","jobs","debug"],
                "serial":["strong-id","steps","expect","expect-uint","end","fail","check","background"],
                "flash":["plan","check","boot","wait"],
                "job":["archive","verify","wait"],
                "command_appends_lf":true
            })
        );
        return std::process::ExitCode::SUCCESS;
    }
    if let Command::Capture(query) = cli.command {
        match query.read().await {
            Ok(value) => {
                println!("{value}");
                return if value["gap"] == true
                    || value["pending"] == true
                    || value["matched"] == false
                {
                    std::process::ExitCode::FAILURE
                } else {
                    std::process::ExitCode::SUCCESS
                };
            }
            Err(_) => return failure("invalid_capture"),
        }
    }
    if let Command::Run { id, full } = cli.command {
        match agent::load(id) {
            Ok(data) => {
                let s = &data["summary"];
                println!("{}", if full && !cli.summary { &data } else { s });
                return if s["status"] == "succeeded" {
                    std::process::ExitCode::SUCCESS
                } else {
                    std::process::ExitCode::FAILURE
                };
            }
            Err(_) => return failure("incomplete_evidence"),
        }
    }
    if cli.summary {
        return if execute(cli).await {
            std::process::ExitCode::SUCCESS
        } else {
            std::process::ExitCode::FAILURE
        };
    }
    match run(cli, None).await {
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

fn failure(code: &str) -> std::process::ExitCode {
    println!(
        "{}",
        json!({"version":1,"operation":"cli","target":null,"stage":"prepare","error":code,"status":"failed","replay":false,"next":"check","elapsed_ms":0,"evidence":null})
    );
    std::process::ExitCode::FAILURE
}

async fn execute(cli: Cli) -> bool {
    let op = match &cli.command {
        Command::List { .. } => "list",
        Command::Debug { .. } => "debug",
        Command::Flash(_) => "flash",
        Command::Job { .. } => "job",
        Command::Jobs { .. } => "jobs",
        Command::Image { .. } => "image",
        Command::Serial(_) => "serial",
        _ => {
            let _ = failure("unsupported");
            return false;
        }
    };
    let mut collector = None;
    if let Command::Serial(c) = &cli.command
        && c.background
    {
        if !c.collecting() {
            let _ = failure("unsupported");
            return false;
        }
        match std::env::var("LABDOCK_COLLECTOR") {
            Ok(v) => {
                let Ok(id) = uuid::Uuid::parse_str(&v) else {
                    return false;
                };
                collector = Some(id);
            }
            Err(_) => {
                return match agent::capture::start().await {
                    Ok(v) => {
                        println!("{v}");
                        true
                    }
                    Err(_) => {
                        let _ = failure("registration_failed");
                        false
                    }
                };
            }
        }
    }
    let Ok(mut run_info) = agent::Run::new(
        op,
        cli.selection,
        collector.unwrap_or_else(uuid::Uuid::new_v4),
    ) else {
        let _ = failure("incomplete_evidence");
        return false;
    };
    let _owner = if collector.is_some() {
        let Ok(lock) = agent::capture::lock(&mut run_info) else {
            return false;
        };
        Some(lock)
    } else {
        None
    };
    let timeout =
        std::time::Duration::from_millis(cli.timeout_ms.unwrap_or(if collector.is_some() {
            86400000
        } else {
            330000
        }));
    let mut terminate = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        .expect("SIGTERM handler");
    let result = tokio::select! {
        biased;
        _=terminate.recv()=>Err("cancelled".into()),
        _=tokio::signal::ctrl_c()=>Err("cancelled".into()),
        _=tokio::time::sleep(timeout)=>Err("timeout".into()),
        res=run(cli,Some(&mut run_info))=>res,
    };
    let result = match result {
        Err(e) if e.to_string() == "timeout" && op == "serial" => Err(match run_info.delivery {
            agent::Delivery::Acknowledged => "application_timeout",
            agent::Delivery::Unknown => "delivery_unknown",
            _ => "timeout",
        }
        .into()),
        other => other,
    };
    run_info.finish(result).await
}
