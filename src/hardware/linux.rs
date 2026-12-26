use super::transport::{self, Selection};
use crate::{Result, hex};
use nusb::{
    Device, MaybeFuture,
    transfer::{Buffer, Bulk, ControlIn, ControlType, In, Interrupt, Out, Recipient},
};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::Read,
    path::Path,
    time::{Duration, Instant},
};

#[derive(Deserialize)]
pub(super) struct Window {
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
        policy: super::session::Policy,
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

const USB_TIMEOUT: Duration = Duration::from_millis(500);

fn ensure(ok: bool, why: &'static str) -> Result<()> {
    if ok { Ok(()) } else { Err(why.into()) }
}

impl Window {
    pub(super) async fn run(self, out: &Path, pinned: bool) -> Result<()> {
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
            super::session::authorize_r2(self.run.parse()?, reset)?;
        }
        let mut report = json!({"run":self.run,"case":self.case,"profile":self.profile,"digest":self.digest,"hardware_qualified":false});
        let result = match (&*self.case, &*self.profile, &self.check) {
            ("B03", "D", Check::DirectEcho { bind, peer, ticket }) => {
                super::peer::run(*bind, *peer, ticket.clone()).await?
            }
            ("B01A", "L", Check::C6Session { selection, policy }) => {
                let id = self.run.parse::<uuid::Uuid>()?;
                ensure(!id.is_nil() && policy.valid(), "invalid session policy")?;
                super::binding::session(selection, true, |binding, _, intf| {
                    super::session::serve(
                        id,
                        policy.samples,
                        policy.step,
                        policy.compare_reads,
                        std::io::stdin(),
                        std::io::stdout().lock(),
                        |op| {
                            binding.validate()?;
                            let data =
                                super::c6::debug::checked(intf, op, |state| policy.check(state))?;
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
    let (sel, c6) = match check {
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
    super::binding::session(sel, c6, |binding, dev, handle| match check {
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
        Check::EspTdo { .. } => esp(dev),
        Check::R2Inspect { .. } => super::uart::inspect(&binding.tty, |f| binding.verify(f)),
        Check::R2Echo { baud, .. } => {
            super::uart::run(&binding.tty, Some(*baud), |f| binding.verify(f))
        }
        Check::C6Listen { .. } => super::uart::run(&binding.tty, None, |f| binding.verify(f)),
        _ => unreachable!(),
    })
}

pub(super) fn inspect_r2(interface: &nusb::Interface, selection: Selection) -> Result<Value> {
    probe(interface, &Check::R2Ficr { selection })
}

fn probe(interface: &nusb::Interface, check: &Check) -> Result<Value> {
    with_probe(
        interface,
        matches!(check, Check::DapInfo { .. }),
        |exchange| match check {
            Check::R2SystemReset { .. } | Check::R2Ficr { .. } => {
                super::swd::inspect_target(exchange, matches!(check, Check::R2SystemReset { .. }))
            }
            Check::R2Release { .. } => super::swd::release_debug(exchange),
            Check::R2ApState { .. } => super::swd::inspect_ap(exchange),
            Check::R2Pins { .. } => super::swd::observe_pins(exchange),
            Check::R2SwdId { .. } => super::swd::identify(exchange),
            _ => Err("unapproved probe case".into()),
        },
    )
}
pub(super) fn with_probe(
    interface: &nusb::Interface,
    info: bool,
    action: impl FnOnce(&mut super::swd::Transfer<'_>) -> Result<Value>,
) -> Result<Value> {
    if interface.descriptor().ok_or("unknown interface")?.class() == 3 {
        let descriptor = interface
            .control_in(
                ControlIn {
                    control_type: ControlType::Standard,
                    recipient: Recipient::Interface,
                    request: 6,
                    value: 0x2200,
                    index: interface.interface_number().into(),
                    length: 512,
                },
                USB_TIMEOUT,
            )
            .wait()?;
        ensure(
            dap_reports(&descriptor),
            "unsupported CMSIS-DAP HID report descriptor",
        )?;
        let mut tx = interface.endpoint::<Interrupt, Out>(1)?;
        let mut rx = interface.endpoint::<Interrupt, In>(0x81)?;
        return dap_session(
            true,
            info,
            |cmd| {
                let report = hid_packet(cmd)?;
                let sent = tx.transfer_blocking(Buffer::from(report.to_vec()), USB_TIMEOUT);
                sent.status?;
                ensure(sent.actual_len == 64, "short HID request")?;
                let data = rx
                    .transfer_blocking(Buffer::new(64), USB_TIMEOUT)
                    .into_result()?;
                ensure(
                    data.len() == 64 && data[0] == cmd[0],
                    "invalid HID response",
                )?;
                Ok(data.to_vec())
            },
            action,
        );
    }
    let mut tx = interface.endpoint::<Bulk, Out>(1)?;
    let mut rx = interface.endpoint::<Bulk, In>(0x81)?;
    let exchange = |cmd: &[u8]| -> Result<Vec<u8>> {
        let sent = tx.transfer_blocking(Buffer::from(cmd.to_vec()), USB_TIMEOUT);
        sent.status?;
        ensure(sent.actual_len == cmd.len(), "short CMSIS-DAP request")?;
        let data = rx
            .transfer_blocking(Buffer::new(64), USB_TIMEOUT)
            .into_result()?;
        Ok(data.to_vec())
    };
    dap_session(false, info, exchange, action)
}

fn hid_packet(cmd: &[u8]) -> Result<[u8; 64]> {
    ensure((1..=64).contains(&cmd.len()), "invalid HID packet size")?;
    let mut report = [0; 64];
    report[..cmd.len()].copy_from_slice(cmd);
    Ok(report)
}

// Vendor-defined, unnumbered, 64-byte input and output reports only.
// Reject long items, pushed globals, alternate collections and report IDs.
fn dap_reports(mut data: &[u8]) -> bool {
    let (mut page, mut size, mut count) = (0, 0, 0);
    let mut fields = [false; 2];
    let mut collection = false;
    while let Some((&tag, rest)) = data.split_first() {
        let len = [0, 1, 2, 4][(tag & 3) as usize];
        let Some((item, next)) = rest.split_at_checked(len) else {
            return false;
        };
        data = next;
        let mut bytes = [0; 4];
        bytes[..len].copy_from_slice(item);
        let value = u32::from_le_bytes(bytes);
        match tag & 0xfc {
            0x04 if (0xff00..=0xffff).contains(&value) => page = value,
            0x08 | 0x14 | 0x24 | 0x18 | 0x28 => (),
            0x74 => size = value,
            0x94 => count = value,
            0xa0 if !collection && value == 1 && page >= 0xff00 => collection = true,
            0x80 | 0x90 if collection && size == 8 && count == 64 && value == 2 => {
                if std::mem::replace(&mut fields[usize::from(tag & 0x10 != 0)], true) {
                    return false;
                }
            }
            0xb0 if collection && size == 8 && count <= 64 => (),
            0xc0 => return tag == 0xc0 && collection && fields == [true, true] && data.is_empty(),
            _ => return false,
        }
    }
    false
}

fn dap_session(
    hid: bool,
    info: bool,
    mut exchange: impl FnMut(&[u8]) -> Result<Vec<u8>>,
    action: impl FnOnce(&mut super::swd::Transfer<'_>) -> Result<Value>,
) -> Result<Value> {
    let mut query = |id: u8| -> Result<u16> {
        ensure(matches!(id, 0xf0 | 0xfe | 0xff), "unknown DAP_Info query")?;
        transport::info(id, &exchange(&[0, id])?)
    };
    let caps = query(0xf0)?;
    let count = query(0xfe)?;
    let size = query(0xff)?;
    ensure(
        caps & 1 == 1 && size >= 64,
        "SWD or packet size not supported",
    )?;
    if !info {
        ensure(
            size == 64 && (hid || (caps == 0x33 && count == 8)),
            "unconfirmed R2 profile",
        )?;
        return action(&mut exchange);
    }
    let mut durations = vec![];
    for _ in 0..100 {
        let now = Instant::now();
        ensure(query(0xf0)? == caps, "capability mismatch")?;
        durations.push(now.elapsed().as_nanos());
    }
    Ok(
        json!({"operation":"dap-info","capabilities":caps,"packet_count":count,"packet_size":size,"ns":durations}),
    )
}

#[test]
fn hid_reports_are_fixed_size_and_single_flight() {
    let descriptor = [
        6, 0, 255, 9, 1, 0xa1, 1, 0x75, 8, 0x95, 64, 9, 1, 0x81, 2, 9, 2, 0x91, 2, 0xc0,
    ];
    assert!(dap_reports(&descriptor));
    for index in [2, 6, 8, 10, 13, 17, 19] {
        let mut bad = descriptor;
        bad[index] = 0;
        assert!(!dap_reports(&bad));
    }
    assert!(!dap_reports(&[&[0x85, 1][..], &descriptor].concat()));
    assert!(hid_packet(&[0; 65]).is_err());
    assert!(hid_packet(&[]).is_err());
    let mut sent = Vec::new();
    let result = dap_session(
        true,
        false,
        |cmd| {
            let packet = hid_packet(cmd)?;
            assert!(packet[cmd.len()..].iter().all(|v| *v == 0));
            sent.push(cmd.to_vec());
            let reply = match cmd {
                [0, 0xf0] | [0, 0xfe] => vec![0, 1, 1],
                [0, 0xff] => vec![0, 2, 64, 0],
                _ => return Err("disconnect".into()),
            };
            Ok(hid_packet(&reply)?.to_vec())
        },
        |send| {
            send(&[2, 1])?;
            Ok(json!({}))
        },
    );
    assert!(result.is_err());
    assert_eq!(sent.len(), 4);
}

fn esp(dev: &Device) -> Result<Value> {
    let caps = dev.get_descriptor(0x20, 0, 0, USB_TIMEOUT).wait()?;
    let [base, min, max] = transport::speed(&caps)?;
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
