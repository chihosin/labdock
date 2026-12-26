//! Map OS serial metadata to USB interface IDs without opening a TTY.
use super::{SerialEndpoint, binding};
use crate::{Result, hex};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
#[cfg(target_os = "linux")]
use std::{
    fs,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};

#[cfg(target_os = "linux")]
fn attr(dir: &Path, name: &str) -> String {
    fs::read_to_string(dir.join(name))
        .unwrap_or_default()
        .trim()
        .chars()
        .filter(|c| !c.is_control())
        .take(160)
        .collect()
}

struct Port {
    tty: std::path::PathBuf,
    model: String,
    product: String,
    serial: String,
    location: String,
    interface: String,
    generation: String,
}

type BoundPort = (Port, binding::Binding);

#[cfg(target_os = "linux")]
fn port(class: &Path) -> Result<BoundPort> {
    let node = class.join("device").canonicalize()?;
    let intf = node
        .ancestors()
        .find(|dir| dir.join("bInterfaceNumber").is_file())
        .ok_or("not a USB interface")?;
    let sys = intf.parent().ok_or("missing USB parent")?;
    let inode = sys.metadata()?.ino();
    let location = sys
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or("missing port")?
        .to_owned();
    let model = format!("{}:{}", attr(sys, "idVendor"), attr(sys, "idProduct"));
    let interface = format!(
        "{}:{}",
        attr(intf, "bInterfaceNumber"),
        attr(&node, "port_number")
    );
    let generation = format!("{}:{}:{inode}", attr(sys, "busnum"), attr(sys, "devnum"));
    let product = attr(sys, "product");
    let serial = attr(sys, "serial");
    let tty = PathBuf::from("/dev").join(class.file_name().ok_or("missing tty")?);
    let binding = binding::Binding::serial(sys, class, node.clone(), tty, inode)?;
    Ok((
        Port {
            tty: binding.tty.clone(),
            model,
            product,
            serial,
            location,
            interface,
            generation,
        },
        binding,
    ))
}

#[cfg(target_os = "linux")]
fn enumerate() -> Result<Vec<BoundPort>> {
    let mut ports = Vec::new();
    for entry in fs::read_dir("/sys/class/tty")?.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        if !name.starts_with("tty") {
            continue;
        }
        // Device removal or a driver still attaching must not hide other ports.
        if let Ok(p) = port(&entry.path()) {
            ports.push(p);
        }
    }
    Ok(ports)
}

#[cfg(target_os = "macos")]
fn enumerate() -> Result<Vec<BoundPort>> {
    use nusb::MaybeFuture;
    use serialport::{Location, SerialPortType};
    use std::os::unix::fs::MetadataExt;
    let devices: Vec<_> = nusb::list_devices().wait()?.collect();
    let mut ports = Vec::new();
    for port in serialport::available_ports()? {
        let SerialPortType::UsbPort(info) = port.port_type else {
            continue;
        };
        // IOKit returns both the dial-in and callout name for one interface.
        let Some(suffix) = port.port_name.strip_prefix("/dev/cu.") else {
            continue;
        };
        let device = info.location.as_ref().and_then(|loc| {
            devices.iter().find(|d| {
                d.vendor_id() == info.vid
                    && d.product_id() == info.pid
                    && Location::from_location_id(d.location_id()) == *loc
            })
        });
        let generation = device.map(nusb::DeviceInfo::registry_entry_id);
        let Ok(binding) = binding::Binding::serial(port.port_name.clone().into(), generation)
        else {
            continue;
        };
        let Ok(meta) = binding.tty.symlink_metadata() else {
            continue;
        };
        let model = format!("{:04x}:{:04x}", info.vid, info.pid);
        let product = info
            .product
            .or_else(|| device.and_then(|d| d.product_string().map(String::from)))
            .unwrap_or_default();
        let serial = info
            .serial_number
            .or_else(|| device.and_then(|d| d.serial_number().map(String::from)))
            .unwrap_or_default();
        ports.push((
            Port {
                tty: binding.tty.clone(),
                model,
                serial: serial
                    .trim()
                    .chars()
                    .filter(|c| !c.is_control())
                    .take(160)
                    .collect(),
                product: product
                    .trim()
                    .chars()
                    .filter(|c| !c.is_control())
                    .take(160)
                    .collect(),
                interface: info
                    .interface
                    .map(|n| format!("{n:02x}:"))
                    .unwrap_or_default(),
                location: info
                    .location
                    .map(|loc| loc.to_string())
                    .unwrap_or_else(|| suffix.to_owned()),
                generation: format!(
                    "{}:{}:{}",
                    generation.unwrap_or_default(),
                    meta.ino(),
                    meta.rdev()
                ),
            },
            binding,
        ));
    }
    Ok(ports)
}

// Ordinary serial clients only need permissions on the TTY. Keep the
// descriptor checks and raw USB claim for explicit board operations.
pub(super) fn board_binding(board: &super::Endpoint) -> Result<binding::Binding> {
    let model = if board.esp { "303a:1001" } else { "1a86:7021" };
    for (port, binding) in enumerate()? {
        if board.record["path"].as_str() == port.tty.to_str()
            && port.model == model
            && binding::fingerprint(&port.serial)? == board.selection.serial_sha256
        {
            return Ok(binding);
        }
    }
    Err("serial board changed".into())
}

// Display metadata only. A USB port can be reused, and a physical function
// does not imply an available or authorized operation.
pub(super) fn annotate(record: &mut Value, model: &str, location: &str) {
    if let Some((bus, ports)) = location.split_once('-')
        && !bus.is_empty()
        && bus.bytes().all(|b| b.is_ascii_hexdigit())
        && ports
            .split('.')
            .all(|v| v.parse::<u8>().is_ok_and(|n| n != 0))
    {
        record["usb_path"] = json!(location);
    }
    match model {
        "1a86:7021" => record["usb_functions"] = json!(["CDC", "CMSIS-DAP"]),
        "303a:1001" => record["usb_functions"] = json!(["CDC", "JTAG"]),
        _ => return,
    }
    record["group_id"] = record["id"].clone();
}

#[test]
fn composite_metadata_is_not_a_debug_grant() {
    let mut record = json!({"id":"serial-board","capabilities":["serial"]});
    annotate(&mut record, "1a86:7021", "1-1.4.3");
    assert_eq!(record["usb_functions"], json!(["CDC", "CMSIS-DAP"]));
    assert_eq!(record["usb_path"], "1-1.4.3");
    assert_eq!(record["group_id"], record["id"]);
    assert_eq!(record["capabilities"], json!(["serial"]));
    let mut generic = json!({});
    annotate(&mut generic, "1a86:55d3", "usbserial-fallback");
    assert_eq!(generic, json!({}));
}

fn records(ports: &[Port]) -> Vec<Value> {
    let mut records = Vec::with_capacity(ports.len());
    let mut counts = BTreeMap::new();
    let mut locations = BTreeMap::new();
    let keys: Vec<_> = ports
        .iter()
        .map(|p| {
            let key = format!("usb:{}:{}:{}", p.model, p.interface, p.serial);
            *counts.entry(key.clone()).or_insert(0usize) += 1;
            *locations
                .entry((key.clone(), p.location.clone()))
                .or_insert(0usize) += 1;
            key
        })
        .collect();
    for (p, key) in ports.iter().zip(keys) {
        let unique = counts[&key] == 1 && !p.serial.trim_matches(['0', ':', '-']).is_empty();
        let key = if unique {
            key
        } else if locations[&(key.clone(), p.location.clone())] > 1 {
            // Some multi-port drivers expose no USB interface or channel number.
            format!("{key}:port:{}:{}", p.location, p.tty.display())
        } else {
            format!("{key}:port:{}", p.location)
        };
        let id = format!("serial-{}", &hex(&Sha256::digest(&key))[..20]);
        let identity = if unique {
            key
        } else {
            format!("{key}:{}", p.generation)
        };
        let name = if p.product.is_empty() {
            "USB Serial"
        } else {
            &p.product
        };
        let mut record = json!({"id":id,"kind":"serial","identity":identity,"strong_identity":unique,
            "identity_scope":if unique {"device"}else{"attachment"},
            "usb_model":p.model,"name":format!("{name} ({})",p.model),"path":p.tty,"alias":"","alias_ambiguous":false,
            "state":"online","discovery_state":"fresh","capabilities":["serial"]});
        annotate(&mut record, &p.model, &p.location);
        records.push(record);
    }
    records
}

pub(super) fn extend(
    mut found: BTreeMap<String, SerialEndpoint>,
) -> Result<BTreeMap<String, SerialEndpoint>> {
    let (ports, bindings): (Vec<_>, Vec<_>) = enumerate()?
        .into_iter()
        .filter(|(p, _)| {
            !found
                .values()
                .any(|e| e.record()["path"].as_str() == p.tty.to_str())
        })
        .unzip();
    for ((record, binding), port) in records(&ports).into_iter().zip(bindings).zip(ports) {
        let family = match port.model.as_str() {
            "303a:1001" => Some(true),
            "1a86:7021" => Some(false),
            _ => None,
        };
        let key = family.and_then(|esp| {
            binding::fingerprint(&port.serial)
                .ok()
                .map(|digest| (esp, digest))
        });
        let id = record["id"].as_str().unwrap().to_owned();
        if found
            .insert(
                id,
                SerialEndpoint::Usb {
                    binding,
                    record,
                    key,
                },
            )
            .is_some()
        {
            return Err("duplicate USB serial endpoint".into());
        }
    }
    Ok(found)
}

#[test]
fn automatic_usb_identity_and_channels() {
    let port = |serial: &str, location: &str, name: &str, generation: &str| Port {
        tty: name.into(),
        model: "1a86:55d3".into(),
        product: "USB Single Serial".into(),
        serial: serial.into(),
        location: location.into(),
        interface: "00:".into(),
        generation: generation.into(),
    };
    let one = records(&[port("1234567890", "1-2", "/dev/ttyACM3", "a")]);
    let moved = records(&[port("1234567890", "2-1", "/dev/cu.usbserial", "b")]);
    assert_eq!(one[0]["usb_path"], "1-2");
    assert_eq!(moved[0]["usb_path"], "2-1");
    assert_eq!(one[0]["strong_identity"], true);
    assert_eq!(one[0]["id"], moved[0]["id"]);
    for serial in ["00:00:00:00:00:00", "00-00-00-00-00-00"] {
        let single = records(&[port(serial, "A", "cu.port1", "a")]);
        assert_eq!(single[0]["identity_scope"], "attachment");
    }
    for serial in ["", "0000", "duplicate"] {
        let mut ports = [
            port(serial, "A", "cu.port1", "a"),
            port(serial, "B", "cu.port2", "b"),
        ];
        let first = records(&ports);
        assert_ne!(first[0]["id"], first[1]["id"]);
        assert_eq!(first[0]["identity_scope"], "attachment");
        ports[0].generation = "c".into();
        let second = records(&ports);
        assert_eq!(first[0]["id"], second[0]["id"]);
        assert_ne!(first[0]["identity"], second[0]["identity"]);
        ports[1].location = "A".into();
        let channels = records(&ports);
        assert_ne!(channels[0]["id"], channels[1]["id"]);
    }
}
