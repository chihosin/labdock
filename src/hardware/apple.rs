//! Bind a single IOKit USB generation to both Darwin serial device names.
use super::{binding::fingerprint, transport::Selection};
use crate::Result;
use nusb::{Device, DeviceInfo, MaybeFuture};
use std::{
    fs::File,
    os::unix::fs::{FileTypeExt, MetadataExt},
    path::{Path, PathBuf},
};
use tokio_serial::{SerialPortInfo, SerialPortType};

pub(super) struct Mapping {
    pub generation: String,
    pub callout: PathBuf,
    dialin: PathBuf,
}

fn pair(paths: Vec<String>) -> Option<(PathBuf, PathBuf)> {
    if paths.len() != 2 {
        return None;
    }
    let suffix = paths.iter().find_map(|p| p.strip_prefix("/dev/cu."))?;
    if suffix.is_empty() || suffix.contains('/') {
        return None;
    }
    let dial = format!("/dev/tty.{suffix}");
    paths
        .contains(&dial)
        .then(|| (format!("/dev/cu.{suffix}").into(), dial.into()))
}
pub(super) fn mapping(dev: &DeviceInfo) -> Result<Option<Mapping>> {
    let Some(serial) = dev.serial_number() else {
        return Ok(None);
    };
    let ports = tokio_serial::available_ports()?
        .into_iter()
        .filter_map(
            |SerialPortInfo {
                 port_name,
                 port_type,
             }| {
                let SerialPortType::UsbPort(usb) = port_type else {
                    return None;
                };
                (usb.vid == dev.vendor_id()
                    && usb.pid == dev.product_id()
                    && usb.serial_number.as_deref() == Some(serial))
                .then_some(port_name)
            },
        )
        .collect();
    Ok(pair(ports).map(|(callout, dialin)| Mapping {
        generation: format!("{}:{}", dev.location_id(), dev.registry_entry_id()),
        callout,
        dialin,
    }))
}
fn node(path: &Path) -> Result<(u64, u64)> {
    let m = path.symlink_metadata()?;
    if !m.file_type().is_char_device() {
        return Err("not a serial node".into());
    }
    Ok((m.ino(), m.rdev()))
}
pub(crate) struct Binding {
    pub(crate) tty: PathBuf,
    dialin: PathBuf,
    callout_id: (u64, u64),
    dialin_id: (u64, u64),
    generation: Option<u64>,
}
impl Binding {
    pub(crate) fn serial(callout: PathBuf, generation: Option<u64>) -> Result<Self> {
        let suffix = callout
            .to_str()
            .and_then(|p| p.strip_prefix("/dev/cu."))
            .filter(|s| !s.is_empty() && !s.contains('/'))
            .ok_or("invalid callout")?;
        let dialin = PathBuf::from(format!("/dev/tty.{suffix}"));
        Ok(Self {
            callout_id: node(&callout)?,
            dialin_id: node(&dialin)?,
            tty: callout,
            dialin,
            generation,
        })
    }

    pub(crate) fn validate(&self) -> Result<()> {
        if node(&self.tty)? != self.callout_id || node(&self.dialin)? != self.dialin_id {
            return Err("serial generation changed".into());
        }
        Ok(())
    }
    pub(crate) fn verify(&self, file: &File) -> Result<()> {
        self.validate()?;
        let m = file.metadata()?;
        if !m.file_type().is_char_device()
            || (m.ino(), m.rdev()) != self.callout_id
            || (self.generation.is_some()
                && !nusb::list_devices()
                    .wait()?
                    .any(|d| Some(d.registry_entry_id()) == self.generation))
        {
            return Err("opened device changed".into());
        }
        Ok(())
    }
}
pub(super) fn open(
    devices: &[DeviceInfo],
    sel: &Selection,
    _cdc: u8,
) -> Result<(usize, Binding, Device)> {
    let generations: Vec<_> = devices
        .iter()
        .map(|d| format!("{}:{}", d.location_id(), d.registry_entry_id()))
        .collect();
    let seen = devices
        .iter()
        .zip(&generations)
        .map(|(d, g)| {
            Ok((
                g.as_str(),
                0,
                d.device_address(),
                fingerprint(d.serial_number().ok_or("missing serial")?)?,
            ))
        })
        .collect::<Result<Vec<_>>>()?;
    let i = sel.matches(&seen)?;
    let d = &devices[i];
    let m = mapping(d)?
        .filter(|m| m.generation == sel.port)
        .ok_or("serial pair changed")?;
    let binding = Binding {
        callout_id: node(&m.callout)?,
        dialin_id: node(&m.dialin)?,
        tty: m.callout,
        dialin: m.dialin,
        generation: Some(d.registry_entry_id()),
    };
    let dev = d.open().wait()?;
    binding.validate()?;
    Ok((i, binding, dev))
}
#[test]
fn require_unique_callout_and_tty_pair() {
    let paths = |names: &[&str]| names.iter().map(|s| format!("/dev/{s}")).collect();
    assert!(pair(paths(&["cu.x", "tty.x"])).is_some());
    for names in [
        &["cu.x"][..],
        &["cu.x", "tty.y"],
        &["cu.x", "tty.x", "cu.y"],
        &["tty.x", "tty.x"],
    ] {
        assert!(pair(paths(names)).is_none())
    }
}
