mod peer;
mod staged;
use super::{
    binding::{Selection, USB_TIMEOUT, ensure},
    probe::{arm, dap, riscv},
};
use crate::{Result, hex};
use nusb::{
    Device, MaybeFuture,
    transfer::{ControlIn, ControlType, Recipient},
};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
pub(crate) use staged::{C6, R2};
use std::os::unix::fs::DirBuilderExt;
use std::{
    fs::{self, File},
    io::Read,
    path::Path,
    time::Instant,
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Case {
    case: String,
    profile: String,
    fixture: String,
    run: String,
    image: Option<std::path::PathBuf>,
    address: Option<u64>,
    observation: Option<Observation>,
    candidates: Option<Vec<Observation>>,
    opened: Option<Observation>,
}

#[derive(Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Observation {
    device: String,
    generation: u64,
    vid: u16,
    pid: u16,
    interface: u8,
    serial: String,
    transport: String,
}

impl Observation {
    fn verify(&self, candidates: &[Observation], opened: &Observation) -> Result<()> {
        if self.serial.trim().is_empty()
            || self.device.is_empty()
            || self.generation == 0
            || !matches!(self.transport.as_str(), "hid" | "bulk" | "esp")
        {
            return Err("identity".into());
        }
        // Match both serial spellings accepted by the pinned probe selector.
        let mut matches = candidates.iter().filter(|o| {
            (self.vid, self.pid, self.interface) == (o.vid, o.pid, o.interface)
                && (o.serial == self.serial
                    || crate::hex(o.serial.as_bytes()).to_ascii_uppercase() == self.serial)
        });
        if matches.next() != Some(self) || matches.next().is_some() {
            return Err("ambiguous or stale observation".into());
        }
        if opened != self {
            return Err("opened identity differs".into());
        }
        Ok(())
    }
}

fn read_case(file: &Path) -> Result<Vec<u8>> {
    use std::os::unix::fs::OpenOptionsExt;
    let source = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(file)?;
    let meta = source.metadata()?;
    if !meta.is_file() || meta.len() > 4096 {
        return Err("oversized case".into());
    }
    let mut data = Vec::new();
    source.take(4097).read_to_end(&mut data)?;
    if data.len() > 4096 {
        return Err("oversized case".into());
    }
    Ok(data)
}

pub(crate) async fn run(file: &Path, out: &Path, expected: Option<&str>) -> Result<()> {
    let input = read_case(file)?;
    if expected.is_some_and(|hash| hash != crate::hex(&Sha256::digest(&input))) {
        return Err("staged case differs from client".into());
    }
    if let Ok(window) = serde_json::from_slice::<Window>(&input) {
        return window.run(out, expected.is_some()).await;
    }
    let case: Case = serde_json::from_slice(&input)?;
    if !matches!(case.profile.as_str(), "S" | "L") || case.run.is_empty() {
        return Err("invalid synthetic case".into());
    }
    let mut report = json!({"case":case.case,"run":case.run,"profile":case.profile,"fixture":case.fixture,"hardware_qualified":false});
    if case.fixture != "identity"
        && (case.observation.is_some() || case.candidates.is_some() || case.opened.is_some())
    {
        return Err("unexpected identity fields".into());
    }
    match (
        case.case.as_str(),
        case.fixture.as_str(),
        case.image,
        case.address,
    ) {
        ("B01A", "identity", None, None) => {
            case.observation.ok_or("missing selection")?.verify(
                &case.candidates.ok_or("missing candidates")?,
                &case.opened.ok_or("missing handle")?,
            )?;
            report["selection"] = json!("unique_fixture");
        }
        ("B01", "catalog", None, None) => report["catalog"] = super::probe::catalog()?,
        ("B01A", "image", Some(path), addr) => {
            report["segments"] = crate::image::prepare(&path, addr)?
        }
        _ => return Err("unsupported lab case".into()),
    }
    fs::DirBuilder::new().mode(0o700).create(out)?;
    fs::write(out.join("record.json"), serde_json::to_vec_pretty(&report)?)?;
    println!("{report}");
    Ok(())
}

#[derive(Deserialize)]
struct Window {
    case: String,
    run: String,
    profile: String,
    digest: String,
    #[serde(flatten)]
    check: Check,
}

#[derive(Deserialize)]
#[serde(tag = "fixture", rename_all = "kebab-case", deny_unknown_fields)]
enum Check {
    R2Release {
        selection: Selection,
    },
    R2ApState {
        selection: Selection,
    },
    R2Ficr {
        selection: Selection,
    },
    R2SystemReset {
        selection: Selection,
    },
    R2Pins {
        selection: Selection,
    },
    R2SwdId {
        selection: Selection,
    },
    DapInfo {
        selection: Selection,
    },
    EspTdo {
        selection: Selection,
    },
    R2Inspect {
        selection: Selection,
    },
    R2Echo {
        selection: Selection,
        baud: u32,
    },
    C6Session {
        selection: Selection,
        policy: crate::debug::riscv::C6Fixture,
    },
    C6Listen {
        selection: Selection,
    },
    DirectEcho {
        bind: std::net::SocketAddrV4,
        peer: std::net::Ipv4Addr,
        ticket: String,
    },
}

impl Window {
    async fn run(self, out: &Path, pinned: bool) -> Result<()> {
        use std::os::unix::fs::DirBuilderExt;
        let mut sha = Sha256::new();
        #[cfg(target_os = "linux")]
        let mut exe = File::open("/proc/self/exe")?;
        #[cfg(target_os = "macos")]
        let mut exe = File::open(std::env::current_exe()?)?;
        let mut buf = [0; 16384];
        loop {
            let n = exe.read(&mut buf)?;
            if n == 0 {
                break;
            }
            sha.update(&buf[..n]);
        }
        ensure(
            !self.run.is_empty() && self.digest == hex(&sha.finalize()),
            "missing run or wrong binary",
        )?;
        let r2 = match self.check {
            Check::R2Ficr { .. } => Some(false),
            Check::R2SystemReset { .. } => Some(true),
            _ => None,
        };
        let guarded = r2.is_some()
            || matches!(
                self.check,
                Check::R2ApState { .. } | Check::R2Release { .. }
            );
        if guarded || matches!(self.check, Check::C6Session { .. }) {
            ensure(pinned, "session requires a pinned case")?;
            use std::os::unix::fs::MetadataExt;
            let dir = std::env::current_dir()?;
            let meta = dir.metadata()?;
            let run = self.run.parse::<uuid::Uuid>()?;
            ensure(
                !run.is_nil()
                    && dir == Path::new(&format!("/tmp/labdock-{run}"))
                    && out == Path::new("result")
                    && meta.mode() & 0o077 == 0
                    && meta.uid() == unsafe { libc::geteuid() },
                "private single-use window required",
            )?;
        }
        fs::DirBuilder::new().mode(0o700).create(out)?;
        if let Some(reset) = r2 {
            ensure(
                self.case == "B01A" && self.profile == "L",
                "invalid R2 scope",
            )?;
            staged::authorize_r2(self.run.parse()?, reset)?;
        }
        let mut report = json!({"run":self.run,"case":self.case,"profile":self.profile,"digest":self.digest,"hardware_qualified":false});
        let result = match (&*self.case, &*self.profile, &self.check) {
            ("B03", "D", Check::DirectEcho { bind, peer, ticket }) => {
                peer::run(*bind, *peer, ticket.clone()).await?
            }
            ("B01A", "L", Check::C6Session { selection, policy }) => {
                let id = self.run.parse::<uuid::Uuid>()?;
                ensure(!id.is_nil() && policy.valid(), "invalid session policy")?;
                super::binding::session(selection, true, |binding, _, intf| {
                    staged::serve(
                        id,
                        policy.samples,
                        policy.step,
                        policy.compare_reads,
                        std::io::stdin(),
                        std::io::stdout().lock(),
                        |op| {
                            binding.validate()?;
                            let data =
                                riscv::c6_session(intf, op, |state| policy.check(state), None)?;
                            if matches!(op, "read" | "packed")
                                && (data["count"] != policy.count || data["errors"] != 0)
                            {
                                return Err("fixture changed".into());
                            }
                            binding.validate()?;
                            Ok(data)
                        },
                    )
                })?;
                json!({"released":true})
            }
            ("B01A", "L", check) => device_case(check)?,
            _ => return Err("invalid profile".into()),
        };
        report["observation"] = result;
        fs::write(out.join("record.json"), serde_json::to_vec(&report)?)?;
        println!("{report}");
        Ok(())
    }
}

fn device_case(check: &Check) -> Result<Value> {
    let (sel, esp) = match check {
        Check::R2Release { selection }
        | Check::R2ApState { selection }
        | Check::R2Ficr { selection }
        | Check::R2SystemReset { selection }
        | Check::R2Pins { selection }
        | Check::R2SwdId { selection }
        | Check::DapInfo { selection }
        | Check::R2Inspect { selection }
        | Check::R2Echo { selection, .. } => (selection, false),
        Check::EspTdo { selection } | Check::C6Listen { selection } => (selection, true),
        _ => return Err("invalid transport".into()),
    };
    super::binding::session(sel, esp, |binding, dev, handle| match check {
        Check::R2Release { .. }
        | Check::R2ApState { .. }
        | Check::DapInfo { .. }
        | Check::R2Pins { .. }
        | Check::R2SwdId { .. } => probe(handle, check),
        Check::R2SystemReset { .. } | Check::R2Ficr { .. } => {
            let echo = || super::uart::run(&binding.tty, Some(115200), |f| binding.verify(f));
            let before = echo().map_err(|e| format!("before SWD: {e}"))?;
            binding.validate()?;
            let mut result = if matches!(check, Check::R2SystemReset { .. }) {
                super::uart::observe_boot(
                    &binding.tty,
                    |f| binding.verify(f),
                    || probe(handle, check),
                )?
            } else {
                probe(handle, check)?
            };
            binding.validate()?;
            let after = echo().map_err(|e| format!("after SWD, do not replay: {e}"))?;
            ensure(
                before["initial_baud_code"] == after["initial_baud_code"],
                "UART settings changed",
            )?;
            result["before"] = before;
            result["after"] = after;
            Ok(result)
        }
        Check::EspTdo { .. } => measure_tdo(dev),
        Check::R2Inspect { .. } => super::uart::inspect(&binding.tty, |f| binding.verify(f)),
        Check::R2Echo { baud, .. } => {
            super::uart::run(&binding.tty, Some(*baud), |f| binding.verify(f))
        }
        Check::C6Listen { .. } => super::uart::run(&binding.tty, None, |f| binding.verify(f)),
        _ => unreachable!(),
    })
}

fn probe(interface: &nusb::Interface, check: &Check) -> Result<Value> {
    dap::with_probe(
        interface,
        matches!(check, Check::DapInfo { .. }),
        |exchange| match check {
            Check::R2SystemReset { .. } | Check::R2Ficr { .. } => {
                arm::inspect_target(exchange, matches!(check, Check::R2SystemReset { .. }))
            }
            Check::R2Release { .. } => arm::release_debug(exchange),
            Check::R2ApState { .. } => arm::inspect_ap(exchange),
            Check::R2Pins { .. } => arm::observe_pins(exchange),
            Check::R2SwdId { .. } => arm::identify(exchange),
            _ => Err("unapproved probe case".into()),
        },
    )
}
fn measure_tdo(dev: &Device) -> Result<Value> {
    let caps = dev.get_descriptor(0x20, 0, 0, USB_TIMEOUT).wait()?;
    let [base, min, max] = speed(&caps)?;
    let mut durations = vec![];
    let mut high = 0;
    for _ in 0..100 {
        let now = Instant::now();
        let data = dev
            .control_in(
                ControlIn {
                    control_type: ControlType::Vendor,
                    recipient: Recipient::Device,
                    request: 2,
                    value: 0,
                    index: 0,
                    length: 1,
                },
                USB_TIMEOUT,
            )
            .wait()?;
        ensure(data.len() == 1, "short GETTDO")?;
        high += (data[0] & 1) as u32;
        durations.push(now.elapsed().as_nanos());
    }
    Ok(
        json!({"operation":"esp-tdo","base_khz":base,"div_min":min,"div_max":max,"tdo_high":high,"ns":durations}),
    )
}
fn speed(data: &[u8]) -> Result<[u32; 3]> {
    let [1, n, ..] = data else {
        return Err("unsupported JTAG descriptor".into());
    };
    let mut tail = data
        .get(2..*n as usize)
        .ok_or("invalid descriptor length")?;
    let mut found = None;
    while !tail.is_empty() {
        let size = *tail.get(1).ok_or("short capability")? as usize;
        if size < 2 || size > tail.len() {
            return Err("invalid capability size".into());
        }
        let (cap, rest) = tail.split_at(size);
        tail = rest;
        if cap[0] == 1 {
            if found.is_some() || cap.len() != 8 {
                return Err("invalid JTAG speed".into());
            }
            let word = |i: usize| u16::from_le_bytes([cap[i], cap[i + 1]]) as u32;
            let (base, min, max) = (word(2) * 5, word(4), word(6));
            if base == 0 || min == 0 || max < min {
                return Err("invalid divider".into());
            }
            found = Some([base, min, max]);
        }
    }
    found.ok_or("missing JTAG clock capability".into())
}
#[test]
fn jtag_descriptor_is_bounded() {
    assert_eq!(
        speed(&[1, 10, 1, 8, 0x40, 0x1f, 1, 0, 255, 0]).unwrap(),
        [40000, 1, 255]
    );
    for invalid in [
        &[1, 3, 1][..],
        &[1, 4, 1, 0],
        &[1, 5, 1, 8, 0],
        &[0, 2],
        &[1, 10, 1, 8, 1, 0, 2, 0, 1, 0],
    ] {
        assert!(speed(invalid).is_err());
    }
}
