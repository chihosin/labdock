#[cfg(target_os = "macos")]
mod apple;
mod binding;
mod c6;
pub(crate) mod grants;
mod linux;
pub(crate) mod live;
mod peer;
pub(crate) mod s3;
pub(crate) mod session;
mod session_receipt;
mod swd;
mod terminal;
mod transport;
mod uart;
use crate::Result;
use serde::Deserialize;
use serde_json::json;
use std::{fs, os::unix::fs::DirBuilderExt, path::Path};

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
    use std::{io::Read, os::unix::fs::OpenOptionsExt};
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

pub async fn lab(file: &Path, out: &Path, expected: Option<&str>) -> Result<()> {
    use sha2::{Digest, Sha256};
    let input = read_case(file)?;
    if expected.is_some_and(|hash| hash != crate::hex(&Sha256::digest(&input))) {
        return Err("staged case differs from client".into());
    }
    if let Ok(window) = serde_json::from_slice::<linux::Window>(&input) {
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
        ("B01", "catalog", None, None) => {
            report["catalog"] = serde_json::from_str(include_str!("hardware/catalog.json"))?
        }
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

// Only report overruns when the driver provides a counter. Losing a previously
// readable counter also invalidates the stream's continuity.
pub(crate) fn overruns(file: &std::fs::File) -> Option<(i32, i32)> {
    #[cfg(target_os = "linux")]
    {
        use std::os::fd::AsRawFd;
        // linux/serial.h serial_icounter_struct, including reserved[9].
        let mut counters = [0_i32; 20];
        if unsafe { libc::ioctl(file.as_raw_fd(), libc::TIOCGICOUNT, counters.as_mut_ptr()) } == 0 {
            return Some((counters[7], counters[10]));
        }
    }
    let _ = file;
    None
}
