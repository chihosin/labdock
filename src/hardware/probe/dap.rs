use crate::Result;
use crate::hardware::binding::{USB_TIMEOUT, ensure};
use nusb::{
    MaybeFuture,
    transfer::{Buffer, Bulk, ControlIn, ControlType, In, Interrupt, Out, Recipient},
};
use serde_json::{Value, json};
use std::time::Instant;

fn parse_info(id: u8, data: &[u8]) -> Result<u16> {
    match (id, data) {
        (0xf0, [0, 1, b, ..]) | (0xfe, [0, 1, b @ 1..=255, ..]) => Ok(*b as u16),
        (0xf0 | 0xff, [0, 2, lo, hi, ..]) => Ok(u16::from_le_bytes([*lo, *hi])),
        _ => Err("unexpected DAP_Info response".into()),
    }
}

#[test]
fn only_dap_info_with_exact_lengths() {
    assert_eq!(parse_info(0xff, &[0, 2, 64, 0]).unwrap(), 64);
    assert_eq!(parse_info(0xf0, &[0, 1, 1]).unwrap(), 1);
    assert!(parse_info(0xfe, &[0, 1, 0]).is_err());
    assert!(parse_info(0xff, &[0, 2, 64]).is_err());
    assert!(parse_info(0xff, &[1, 2, 64, 0]).is_err());
    assert!(parse_info(0x01, &[0, 1, 1]).is_err());
}

pub(in crate::hardware) fn with_probe(
    interface: &nusb::Interface,
    info: bool,
    action: impl FnOnce(&mut super::arm::Transfer<'_>) -> Result<Value>,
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
                Ok(data.into_vec())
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
        Ok(data.into_vec())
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
    action: impl FnOnce(&mut super::arm::Transfer<'_>) -> Result<Value>,
) -> Result<Value> {
    let mut query = |id: u8| -> Result<u16> {
        ensure(matches!(id, 0xf0 | 0xfe | 0xff), "unknown DAP_Info query")?;
        parse_info(id, &exchange(&[0, id])?)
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
