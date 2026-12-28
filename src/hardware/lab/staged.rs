use crate::Result;
use crate::debug::{
    arm::{r2_op, validate_r2},
    riscv::C6Fixture,
};
use crate::hardware::session_receipt::{Action, Reservation};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::path::PathBuf;
use std::{
    io::{BufRead, BufReader, Write},
    os::fd::AsRawFd,
    process::{Command, Stdio},
    time::{Duration, Instant},
};
use uuid::Uuid;

#[derive(clap::Args)]
struct Remote {
    #[arg(long)]
    ssh: String,
    #[arg(long)]
    case_file: PathBuf,
    #[arg(
        long,
        help = "Persistent private directory shared by all windows for this device"
    )]
    receipts: PathBuf,
}
#[derive(clap::Args)]
pub(crate) struct C6 {
    #[command(flatten)]
    remote: Remote,
    #[arg(long, help = "Request one preauthorized fixture step after the reads")]
    step: bool,
    #[arg(
        long,
        conflicts_with = "step",
        help = "Alternate individual and paired C6 system bus reads"
    )]
    compare_reads: bool,
}

fn operations(samples: u8, step: bool, compare: bool) -> impl Iterator<Item = &'static str> {
    std::iter::once("open")
        .chain((0..samples).flat_map(move |i| {
            [
                "ping",
                if compare && matches!(i % 4, 1 | 2) {
                    "packed"
                } else {
                    "read"
                },
            ]
        }))
        .chain(step.then_some("step"))
        .chain(["exit"])
}

fn line(input: &mut BufReader<impl std::io::Read + AsRawFd>, until: Instant) -> Result<Vec<u8>> {
    read_line_until(input, until.min(Instant::now() + Duration::from_secs(8)))
}

fn read_line_until(
    input: &mut BufReader<impl std::io::Read + AsRawFd>,
    deadline: Instant,
) -> Result<Vec<u8>> {
    let mut buf = vec![];
    loop {
        if input.buffer().is_empty() {
            let mut fd = libc::pollfd {
                fd: input.get_ref().as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            let ms = deadline
                .saturating_duration_since(Instant::now())
                .as_millis() as i32;
            if ms == 0 || unsafe { libc::poll(&mut fd, 1, ms) } != 1 {
                return Err("fixture deadline exceeded".into());
            }
        }
        let bytes = input.fill_buf()?;
        let n = bytes
            .iter()
            .position(|b| *b == b'\n')
            .map_or(bytes.len(), |i| i + 1);
        if n == 0 || buf.len() + n > 4096 {
            return Err("missing or oversized fixture frame".into());
        }
        buf.extend_from_slice(&bytes[..n]);
        input.consume(n);
        if buf.ends_with(b"\n") {
            return Ok(buf);
        }
    }
}

#[derive(clap::Args)]
pub(crate) struct R2 {
    #[command(flatten)]
    remote: Remote,
    #[arg(
        long,
        help = "Request one authorized SYSRESETREQ on a matching reset case"
    )]
    system_reset: bool,
}

fn digest(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

struct Staged {
    case: Value,
    hash: String,
}

impl Remote {
    fn staged(&self) -> Result<Staged> {
        let input = super::read_case(&self.case_file)?;
        Ok(Staged {
            hash: crate::hex(&Sha256::digest(&input)),
            case: serde_json::from_slice(&input)?,
        })
    }

    fn exchange(
        &self,
        Staged { case, hash }: Staged,
        action: Action,
        work: impl FnOnce(
            &Value,
            &mut std::process::ChildStdin,
            &mut BufReader<std::process::ChildStdout>,
            Instant,
        ) -> Result<Value>,
    ) -> Result<()> {
        let id = Uuid::parse_str(case["run"].as_str().ok_or("window UUID required")?)?;
        let serial = case["selection"]["serial_sha256"]
            .as_str()
            .ok_or("missing device fingerprint")?;
        if case["case"] != "B01A"
            || case["profile"] != "L"
            || !digest(serial)
            || !case["digest"].as_str().is_some_and(digest)
        {
            return Err("invalid fixture identity".into());
        }
        match action {
            Action::C6 { .. } if case["fixture"] == "c6-session" => (),
            Action::R2 { reset } if case["fixture"] == r2_op(reset) => (),
            _ => return Err("fixture and operation differ".into()),
        }
        if id.is_nil()
            || case["run"] != id.to_string()
            || self.ssh.is_empty()
            || self.ssh.starts_with('-')
            || !self
                .ssh
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b".-_".contains(&b))
        {
            return Err("invalid SSH alias or window".into());
        }
        let reservation = Reservation::begin(&self.receipts, id, serial, &hash, action)?;
        let command = format!(
            "cd /tmp/labdock-{id} && umask 077 && trap '' HUP && ulimit -c 0 && exec nice -n 15 env PATH='' ./labdock --json lab run --case-file case.json --case-sha256 {hash} --out result"
        );
        let mut child = Command::new("ssh")
            .args([
                "-T",
                "-oBatchMode=yes",
                "-oStrictHostKeyChecking=yes",
                "-oUpdateHostKeys=no",
                "-oClearAllForwardings=yes",
                "-oForwardAgent=no",
                "-oConnectTimeout=6",
                "-oServerAliveInterval=5",
                "-oServerAliveCountMax=2",
                &self.ssh,
            ])
            .arg(command)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;

        let response = (|| -> Result<Value> {
            let mut tx = child.stdin.take().unwrap();
            let mut rx = BufReader::new(child.stdout.take().unwrap());
            let until = Instant::now() + Duration::from_secs(60);
            let report = work(&case, &mut tx, &mut rx, until)?;
            drop(tx);
            if report["run"] != case["run"]
                || report["case"] != "B01A"
                || report["profile"] != "L"
                || report["digest"] != case["digest"]
                || report["hardware_qualified"] != false
            {
                return Err("invalid fixture receipt".into());
            }
            while Instant::now() < until {
                if let Some(exit) = child.try_wait()? {
                    if !exit.success() {
                        return Err("SSH exited unsuccessfully".into());
                    }
                    return Ok(report);
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            Err("SSH close timeout".into())
        })();
        if response.is_err() {
            let _ = child.kill();
            let _ = child.wait();
        }
        let report = response?;
        reservation.finish(&report)?;
        println!("{report}");
        Ok(())
    }
}

impl C6 {
    pub(crate) fn run(self) -> Result<()> {
        let staged = self.remote.staged()?;
        let policy: C6Fixture = serde_json::from_value(staged.case["policy"].clone())?;
        if !policy.valid() || policy.step != self.step || policy.compare_reads != self.compare_reads
        {
            return Err("invalid C6 case or operation mismatch".into());
        }
        let mut submitted = false;
        let result = self.remote.exchange(
            staged,
            Action::C6 { step: self.step },
            |case, tx, rx, until| {
                let origin = Instant::now();
                let mut records = vec![];
                let run = case["run"].as_str().unwrap();
                for (seq, op) in
                    operations(policy.samples, self.step, self.compare_reads).enumerate()
                {
                    let request = format!("{run} {seq} {op}\n");
                    submitted |= op == "step";
                    let start = Instant::now();
                    tx.write_all(request.as_bytes())?;
                    let frame = line(rx, until)?;
                    let elapsed = start.elapsed().as_nanos();
                    let mut reply: Value = serde_json::from_slice(&frame)?;
                    if reply["run"] != run
                        || reply["seq"] != seq
                        || reply["op"] != op
                        || !reply["data"].is_object()
                        || reply["host_ns"]
                            .as_u64()
                            .is_none_or(|ns| ns as u128 > elapsed)
                    {
                        return Err("invalid fixture reply".into());
                    }
                    policy.validate_reply(op, &reply["data"])?;
                    reply["elapsed_ns"] = json!(elapsed);
                    reply["sent_ns"] = json!(start.duration_since(origin).as_nanos());
                    records.push(reply);
                }
                let mut report: Value = serde_json::from_slice(&line(rx, until)?)?;
                if report["observation"]["released"] != true {
                    return Err("unconfirmed device release".into());
                }
                report["samples"] = json!(records);
                Ok(report)
            },
        );
        match result {
            Err(e) if submitted => {
                Err(format!("step or release uncertain, do not retry. {e}").into())
            }
            value => value,
        }
    }
}

impl R2 {
    pub(crate) fn run(self) -> Result<()> {
        let reset = self.system_reset;
        let op = r2_op(reset);
        let mut submitted = false;
        let result = self.remote.exchange(
            self.remote.staged()?,
            Action::R2 { reset },
            |case, tx, rx, until| {
                let run = case["run"].as_str().unwrap();
                submitted = true;
                writeln!(tx, "{run} 0 {op}")?;
                let report: Value = serde_json::from_slice(&read_line_until(
                    rx,
                    until.min(Instant::now() + Duration::from_secs(20)),
                )?)?;
                let obs = &report["observation"];
                validate_r2(obs, op, reset)?;
                let initial = obs["before"]["initial_baud_code"]
                    .as_u64()
                    .ok_or("missing initial baud")?;
                if reset
                    && (obs["termios_restored"] != true
                        || obs["dtr_rts_during_open"] != 6
                        || obs["initial_baud_code"] != initial
                        || !obs["startup_marker"].is_boolean()
                        || obs["bytes_observed"]
                            .as_u64()
                            .is_none_or(|n| n == 0 && obs["startup_marker"] == true))
                {
                    return Err("unconfirmed R2 UART after reset".into());
                }
                for key in ["before", "after"] {
                    let echo = &obs[key];
                    let samples: [u64; 20] = serde_json::from_value(echo["ns"].clone())?;
                    if echo["operation"] != "r2-echo"
                        || echo["baud"] != 115200
                        || echo["initial_baud_code"] != initial
                        || samples.contains(&0)
                        || echo["termios_restored"] != true
                        || echo["dtr_rts_during_open"] != 6
                    {
                        return Err("unconfirmed R2 UART".into());
                    }
                }
                Ok(report)
            },
        );
        match result {
            Err(e) if submitted => {
                Err(format!("R2 outcome or release uncertain, do not retry. {e}").into())
            }
            value => value,
        }
    }
}

pub(super) fn authorize_r2(run: Uuid, reset: bool) -> Result<()> {
    let mut input = BufReader::new(std::io::stdin());
    let expected = format!("{run} 0 {}\n", r2_op(reset));
    if line(&mut input, Instant::now() + Duration::from_secs(8))? != expected.as_bytes() {
        return Err("wrong R2 instruction".into());
    }
    Ok(())
}

pub(super) fn serve(
    run: Uuid,
    samples: u8,
    step: bool,
    compare: bool,
    input: impl std::io::Read + AsRawFd,
    mut output: impl Write,
    mut execute: impl FnMut(&'static str) -> Result<Value>,
) -> Result<()> {
    let mut input = BufReader::new(input);
    let origin = Instant::now();
    let until = origin + Duration::from_secs(60);
    for (seq, op) in operations(samples, step, compare).enumerate() {
        let expected = format!("{run} {seq} {op}\n");
        if line(&mut input, until)? != expected.as_bytes() || Instant::now() >= until {
            return Err("unexpected window or operation".into());
        }
        let start = Instant::now();
        let data = if op == "ping" {
            json!({})
        } else {
            execute(op)?
        };
        let host_ns = start.elapsed().as_nanos();
        writeln!(
            output,
            "{}",
            json!({"run":run,"seq":seq,"op":op,"host_ns":host_ns,"received_ns":start.duration_since(origin).as_nanos(),"data":data})
        )?;
        output.flush()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn duplicate_step_or_wrong_window_cannot_reach_device() {
        use std::os::unix::net::UnixStream;
        let id = Uuid::new_v4();
        for invalid in [
            format!("{id} 3 step\n"),
            format!("{} 4 exit\n", Uuid::new_v4()),
            format!("{id} 4 step\n"),
        ] {
            let (mut a, b) = UnixStream::pair().unwrap();
            write!(
                a,
                "{id} 0 open\n{id} 1 ping\n{id} 2 read\n{id} 3 step\n{invalid}"
            )
            .unwrap();
            let mut calls = vec![];
            let result = serve(id, 1, true, false, b, Vec::new(), |op| {
                calls.push(op);
                Ok(json!({}))
            });
            assert!(result.is_err());
            assert_eq!(calls, ["open", "read", "step"]);
        }
    }
}
