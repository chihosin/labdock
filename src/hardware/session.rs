use super::session_receipt::{Action, Reservation};
use crate::Result;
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
pub(crate) struct Client {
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

pub(super) fn measured_r2(variant: u32, cpuid: u32) -> bool {
    (variant, cpuid) == (0x41414330, 0x411fd210)
}

pub(super) fn r2_op(reset: bool) -> &'static str {
    if reset { "r2-system-reset" } else { "r2-ficr" }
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

impl Client {
    pub(crate) fn run(self) -> Result<()> {
        let staged = self.remote.staged()?;
        let policy: Policy = serde_json::from_value(staged.case["policy"].clone())?;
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

pub(crate) fn validate_r2(obs: &Value, op: &str, reset: bool) -> Result<()> {
    let watch: [u32; 4] = serde_json::from_value(obs["watch_before"].clone())?;
    let variant: u32 = serde_json::from_value(obs["variant"].clone())?;
    let cpu: u32 = serde_json::from_value(obs["cpuid"].clone())?;
    let entry: u32 = serde_json::from_value(obs["entry"].clone())?;
    let exit: u32 = serde_json::from_value(obs["exit"].clone())?;
    let cause: u32 = serde_json::from_value(obs["cause_before"].clone())?;
    let after: u32 = serde_json::from_value(obs["cause_after"].clone())?;
    if obs["operation"] != op
        || obs["ap_idr"] != 0x84770001u32
        || cpu & 0xff0ffff0 != 0x410fd210
        || matches!(variant, 0 | 0xffffffff | 0x41414142)
        || (!reset && cause != after)
        || (entry | exit) & 0xa0003 != 0
        || exit & (1 << 25) != 0
        || (reset && (!measured_r2(variant, cpu) || watch[0] != 0 || watch[2] != 0))
        || obs["dpidr"] != 0x6ba02477u32
        || (obs["targetid"] != 0x289 && (op == "r2-system-reset" || obs["targetid"] != 0x201c0289))
        || ["initial_ctrl", "final_ctrl"].iter().any(|key| {
            obs[*key]
                .as_u64()
                .is_none_or(|v| v > u32::MAX as u64 || v & 0xfc0000b3 != 0)
        })
        || obs["part"] != 0x54b15
        || obs["ram_kib"] != 256
        || obs["rram_kib"] != 1524
        || obs["watch_after"] != json!(watch)
        || obs["running"] != true
        || obs["system_reset"] != reset
        || obs["reset_seen"] != reset
        || obs["power_released"] != true
        || obs["disconnected"] != true
    {
        return Err("unconfirmed R2 identity, core or exit".into());
    }
    Ok(())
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

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Policy {
    pub count: u32,
    pub(super) watch: [u32; 4],
    pub samples: u8,
    pub step: bool,
    #[serde(default)]
    pub compare_reads: bool,
}

pub(crate) fn validate_c6(data: &Value, stepped: bool) -> Result<()> {
    let operation = &data["operation"];
    let before = &operation["before"];
    let policy = Policy {
        count: serde_json::from_value(before["count"].clone())?,
        watch: serde_json::from_value(before["watch"].clone())?,
        samples: 1,
        step: stepped,
        compare_reads: false,
    };
    if data["abandoned"] != false {
        return Err("unconfirmed C6 release".into());
    }
    policy.check(&data["exit"])?;
    if stepped {
        policy.validate_reply("step", operation)
    } else {
        policy.check(before)?;
        policy.check(&operation["after"])?;
        let step = &operation["step"];
        if step["detached"] != true
            || step["held"] != before["watch"]
            || step["stepped"] != before["watch"]
        {
            return Err("unconfirmed C6 detach".into());
        }
        Ok(())
    }
}

impl Policy {
    pub fn valid(&self) -> bool {
        (1..=100).contains(&self.samples)
            && (!self.compare_reads || (!self.step && self.samples.is_multiple_of(2)))
    }
    pub(super) fn validate_reply(&self, op: &str, data: &Value) -> Result<()> {
        match op {
            "open" | "exit" => self.check(data),
            "ping" => Ok(()),
            "read" | "packed"
                if data["count"] == self.count
                    && data["errors"] == 0
                    && data["heartbeat"].is_u64() =>
            {
                Ok(())
            }
            "step" => {
                self.check(&data["before"])?;
                self.check(&data["after"])?;
                let step = &data["step"];
                let [a, b]: [u32; 2] = serde_json::from_value(step["a0"].clone())?;
                let sp: u32 = serde_json::from_value(step["sp"].clone())?;
                let ram = step["ram"].as_array().ok_or("missing RAM")?;
                if step["pc"] != json!([0x42002d48, 0x42002d4c])
                    || step["cause"] != 4
                    || step["ra"] != 0x42000018
                    || !(0x4080ad60..0x4080bd60).contains(&sp)
                    || b != a.wrapping_add(1)
                    || step["held"] != json!(self.watch)
                    || step["stepped"] != json!(self.watch)
                    || ram.len() != 64
                    || ram
                        .iter()
                        .enumerate()
                        .any(|(i, v)| v != (0xc6000000u32 ^ (i as u32).wrapping_mul(0x9e3779b9)))
                {
                    return Err("unverified instruction".into());
                }
                Ok(())
            }
            _ => Err("invalid fixture result".into()),
        }
    }

    pub fn check(&self, state: &Value) -> Result<()> {
        if state["count"] != self.count
            || state["watch"] != json!(self.watch)
            || state["reset_status"] != 0
            || state["reset"] != 0
            || state["errors"] != 0
            || !matches!((state["heartbeat"][0].as_u64(),state["heartbeat"][1].as_u64()),(Some(a),Some(b)) if a<b)
        {
            return Err("fixture state changed".into());
        }
        Ok(())
    }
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
    fn stale_counter_watchdog_or_error_blocks_fixture() {
        let policy = Policy {
            count: 17,
            watch: [0, 0, 0, 1 << 18],
            samples: 2,
            step: true,
            compare_reads: false,
        };
        let state = json!({"watch":policy.watch,"count":17,"errors":0,"reset":0,"reset_status":0,"heartbeat":[20,21]});
        assert!(policy.check(&state).is_ok());
        assert!(policy.valid());
        for (k, v) in [
            ("count", json!(1)),
            ("watch", json!([1, 0, 0, 1 << 18])),
            ("errors", json!(1)),
            ("reset", json!(3)),
            ("reset_status", json!(1)),
            ("heartbeat", json!([20, 20])),
        ] {
            let mut bad = state.clone();
            bad[k] = v;
            assert!(policy.check(&bad).is_err());
        }
    }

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
