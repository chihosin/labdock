#[cfg(target_os = "macos")]
pub(crate) use super::macos::Binding;
use crate::{Result, hex};
use nusb::{Device, MaybeFuture};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::time::Duration;
#[cfg(target_os = "linux")]
use std::{
    fs::{self, File, OpenOptions},
    os::unix::fs::{FileTypeExt, MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
};
pub(super) const USB_TIMEOUT: Duration = Duration::from_millis(500);
pub(crate) const ESP: (u16, u16) = (0x303a, 0x1001);
pub(crate) const DAP: (u16, u16) = (0x1a86, 0x7021);

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Selection {
    pub port: String,
    pub bus: u8,
    pub address: u8,
    pub serial_sha256: String,
    #[cfg_attr(target_os = "macos", allow(dead_code))] // Darwin binds the callout path.
    pub tty: u32,
}

impl Selection {
    pub fn matches(&self, observed: &[(&str, u8, u8, String)]) -> Result<usize> {
        if self.serial_sha256.len() != 64 || observed.iter().any(|item| item.3.len() != 64) {
            return Err("weak or missing USB identity".into());
        }
        let mut candidates = observed
            .iter()
            .enumerate()
            .filter(|(_, o)| o.3 == self.serial_sha256);
        let Some((index, (port, bus, address, _))) = candidates.next() else {
            return Err("missing hardware".into());
        };
        if candidates.next().is_some()
            || self.port != *port
            || self.bus != *bus
            || self.address != *address
            || observed
                .iter()
                .enumerate()
                .any(|(i, o)| i != index && (o.0 == *port || (o.1, o.2) == (*bus, *address)))
        {
            return Err("changed or ambiguous hardware".into());
        }
        Ok(index)
    }
}

fn serial_matches(data: &[u8], serial: &str) -> bool {
    data.len() >= 4
        && data.len() == usize::from(data[0])
        && data[1] == 3
        && data[2..]
            .iter()
            .copied()
            .eq(serial.encode_utf16().flat_map(u16::to_le_bytes))
}

fn vendor_layout(
    config: &nusb::descriptors::ConfigurationDescriptor<'_>,
    interface: u8,
    ep_out: u8,
    ep_in: u8,
) -> Result<Option<std::num::NonZeroU8>> {
    let mut candidates = config
        .interface_alt_settings()
        .filter(|i| i.interface_number() == interface);
    let iface = candidates.next().ok_or("no vendor interface")?;
    let hid = interface == 0 && iface.class() == 3;
    if candidates.next().is_some()
        || iface.alternate_setting() != 0
        || iface.num_endpoints() != 2
        || (!hid && iface.class() != 0xff)
        || (iface.subclass(), iface.protocol()) != if interface == 0 { (0, 0) } else { (255, 1) }
    {
        return Err("ambiguous or unexpected vendor interface".into());
    }
    let mut endpoints = iface.endpoints();
    let (Some(a), Some(b), None) = (endpoints.next(), endpoints.next(), endpoints.next()) else {
        return Err("unexpected endpoint count".into());
    };
    let mut pair = [a.address(), b.address()];
    pair.sort_unstable();
    let transfer = if hid {
        nusb::descriptors::TransferType::Interrupt
    } else {
        nusb::descriptors::TransferType::Bulk
    };
    if pair != [ep_out, ep_in]
        || [a, b]
            .iter()
            .any(|e| e.transfer_type() != transfer || e.max_packet_size() != 64)
    {
        return Err("unexpected probe endpoint layout".into());
    }
    if hid {
        return Ok(Some(iface.string_index().ok_or("unnamed HID interface")?));
    }
    Ok(None)
}

#[cfg(target_os = "macos")]
pub(crate) fn board_devices() -> Result<Vec<nusb::DeviceInfo>> {
    Ok(nusb::list_devices().wait()?.collect())
}

// Linux locks a hub while enumerating a child. Reading the hub's USB strings
// can wait on that lock. Filter on cached descriptor IDs before asking nusb
// for strings. Include boards without a TTY for duplicate identity checks.
#[cfg(target_os = "linux")]
pub(crate) fn board_devices() -> Result<Vec<nusb::DeviceInfo>> {
    let mut boards = Vec::new();
    for entry in fs::read_dir("/sys/bus/usb/devices")? {
        let entry = entry?;
        let name = entry.file_name();
        let bytes = name.as_encoded_bytes();
        if !bytes.contains(&b'-') || bytes.contains(&b':') {
            continue;
        }
        let path = entry.path();
        let id = |attr: &str| {
            let value = fs::read_to_string(path.join(attr)).ok()?;
            u16::from_str_radix(value.trim(), 16).ok()
        };
        if matches!(id("idVendor").zip(id("idProduct")), Some(ESP | DAP)) {
            match path
                .canonicalize()
                .and_then(nusb::DeviceInfo::from_sysfs_path)
            {
                Ok(board) => boards.push(board),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(e) => return Err(e.into()),
            }
        }
    }
    Ok(boards)
}

pub(super) fn ensure(ok: bool, why: &'static str) -> Result<()> {
    if ok { Ok(()) } else { Err(why.into()) }
}

pub(crate) fn fingerprint(serial: &str) -> Result<String> {
    ensure(
        !serial.trim().is_empty() && serial.is_ascii(),
        "weak serial",
    )?;
    Ok(hex(&Sha256::digest(format!("{serial}\n"))))
}

#[cfg(target_os = "linux")]
fn check_node(file: &File, node: &Path, sys: &Path) -> Result<()> {
    let meta = file.metadata()?;
    let dev = meta.rdev();
    let expected = format!("/sys/dev/char/{}:{}", libc::major(dev), libc::minor(dev));
    ensure(
        meta.file_type().is_char_device()
            && fs::metadata(node)?.ino() == meta.ino()
            && fs::canonicalize(expected)? == fs::canonicalize(sys)?,
        "device binding changed",
    )
}

#[cfg(target_os = "linux")]
pub(crate) struct Binding {
    sys: PathBuf,
    inode: u64,
    pub(crate) tty: PathBuf,
    tty_sys: PathBuf,
    tty_intf: PathBuf,
    tty_inode: u64,
    driver: PathBuf,
}

#[cfg(target_os = "linux")]
impl Binding {
    #[allow(dead_code)] // The standalone C6 lab example uses only the vendor binding.
    pub(crate) fn serial(
        sys: &Path,
        tty_sys: &Path,
        tty_intf: PathBuf,
        tty: PathBuf,
        inode: u64,
    ) -> Result<Self> {
        let binding = Self {
            sys: sys.into(),
            inode,
            tty_sys: tty_sys.into(),
            tty_inode: tty.symlink_metadata()?.ino(),
            driver: tty_intf.join("driver").canonicalize()?,
            tty_intf,
            tty,
        };
        binding.validate()?;
        Ok(binding)
    }
    pub(crate) fn verify(&self, f: &File) -> Result<()> {
        self.validate()?;
        check_node(f, &self.tty, &self.tty_sys)
    }
    pub(crate) fn validate(&self) -> Result<()> {
        let node = self.tty.symlink_metadata()?;
        let dev = node.rdev();
        let path = format!("/sys/dev/char/{}:{}", libc::major(dev), libc::minor(dev));
        ensure(
            node.file_type().is_char_device()
                && fs::canonicalize(path)? == self.tty_sys.canonicalize()?
                && fs::metadata(&self.sys)?.ino() == self.inode
                && node.ino() == self.tty_inode
                && self.tty_sys.join("device").canonicalize()? == self.tty_intf
                && self.tty_intf.join("driver").canonicalize()? == self.driver,
            "CDC or USB generation changed",
        )
    }
}

pub(crate) fn session<T>(
    sel: &Selection,
    esp: bool,
    action: impl FnOnce(&Binding, &Device, &nusb::Interface) -> Result<T>,
) -> Result<T> {
    let (binding, dev, interface) = open(sel, esp)?;
    let handle = dev
        .claim_interface(interface)
        .wait()
        .map_err(|e| format!("USB claim: {e}"))?;
    binding.validate()?;
    let result = action(&binding, &dev, &handle);
    drop(handle);
    drop(dev);
    binding.validate()?;
    result
}

pub(crate) fn open(sel: &Selection, esp: bool) -> Result<(Binding, Device, u8)> {
    let ((vid, pid), interface, cdc, ep_out, ep_in) = if esp {
        (ESP, 2, 0, 0x02, 0x83)
    } else {
        (DAP, 0, 1, 0x01, 0x81)
    };
    let devices: Vec<_> = board_devices()?
        .into_iter()
        .filter(|d| d.vendor_id() == vid && d.product_id() == pid)
        .collect();
    #[cfg(target_os = "linux")]
    let (found_index, binding, dev) = {
        let mut found = vec![];
        for d in &devices {
            let name = d
                .sysfs_path()
                .file_name()
                .and_then(|p| p.to_str())
                .ok_or("no USB path")?;
            found.push((
                name,
                d.busnum(),
                d.device_address(),
                fingerprint(d.serial_number().ok_or("no serial")?)?,
            ));
        }
        let found_index = sel.matches(&found)?;
        let sys = fs::canonicalize(devices[found_index].sysfs_path())?;
        let tty = PathBuf::from(format!("/dev/ttyACM{}", sel.tty));
        let binding = Binding {
            driver: "/sys/bus/usb/drivers/cdc_acm".into(),
            inode: fs::metadata(&sys)?.ino(),
            tty_inode: fs::metadata(&tty)?.ino(),
            tty_sys: PathBuf::from(format!("/sys/class/tty/ttyACM{}", sel.tty)),
            tty_intf: sys.join(format!("{}:1.{cdc}", sel.port)),
            sys,
            tty,
        };
        binding.validate()?;
        let path = PathBuf::from(format!("/dev/bus/usb/{:03}/{:03}", sel.bus, sel.address));
        let fd = OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&path)?;
        fd.try_lock().map_err(|e| format!("USB lock: {e}"))?;
        check_node(&fd, &path, &binding.sys)?;
        let dev = Device::from_fd(fd.into()).wait()?;

        (found_index, binding, dev)
    };
    #[cfg(target_os = "macos")]
    let (found_index, binding, dev) = super::macos::open(&devices, sel, cdc)?;
    let descriptor = dev.device_descriptor();
    ensure(
        descriptor.vendor_id() == vid && descriptor.product_id() == pid,
        "wrong USB descriptor",
    )?;
    let index = descriptor
        .serial_number_string_index()
        .ok_or("missing serial")?;
    use nusb::transfer::{ControlIn, ControlType, Recipient};
    let expected = devices[found_index].serial_number().ok_or("no serial")?;
    let length = u8::try_from(2 + expected.len() * 2)?;
    let raw = dev
        .control_in(
            ControlIn {
                control_type: ControlType::Standard,
                recipient: Recipient::Device,
                request: 6,
                value: 0x300 | u16::from(index.get()),
                index: 0x409,
                length: length.into(),
            },
            USB_TIMEOUT,
        )
        .wait()
        .map_err(|e| format!("USB serial descriptor read during device binding: {e}"))?;
    ensure(
        serial_matches(&raw, expected) && fingerprint(expected)? == sel.serial_sha256,
        "opened serial mismatch",
    )?;
    let config = dev.active_configuration()?;
    if let Some(index) = vendor_layout(&config, interface, ep_out, ep_in)? {
        let name = dev
            .get_string_descriptor(index, 0x409, USB_TIMEOUT)
            .wait()?;
        ensure(name.contains("CMSIS-DAP"), "unverified HID function")?;
    }
    binding.validate()?;
    Ok((binding, dev, interface))
}

#[test]
fn stale_or_duplicate_usb_never_opens() {
    let sel = Selection {
        port: "1-1.1".into(),
        bus: 1,
        address: 3,
        serial_sha256: "a".repeat(64),
        tty: 257,
    };
    assert!(sel.matches(&[("1-1.1", 1, 3, "a".repeat(64))]).is_ok());
    let unique = [
        ("1-1.2", 1, 2, "b".repeat(64)),
        ("1-1.1", 1, 3, "a".repeat(64)),
    ];
    assert_eq!(sel.matches(&unique).unwrap(), 1);
    for other in [
        ("1-1.2", 1, 3, "a".repeat(64)),
        ("1-1.1", 1, 4, "a".repeat(64)),
        ("1-1.1", 1, 3, String::new()),
    ] {
        assert!(sel.matches(std::slice::from_ref(&other)).is_err());
        assert!(
            sel.matches(&[("1-1.1", 1, 3, "a".repeat(64)), other])
                .is_err()
        );
    }
}
#[test]
fn exact_vendor_endpoints_for_each_probe() {
    for (interface, sub, proto, out, input) in [(0, 0, 0, 1, 0x81), (2, 255, 1, 2, 0x83)] {
        let mut data = vec![
            9, 2, 0, 0, 1, 1, 0, 0x80, 50, 9, 4, interface, 0, 2, 255, sub, proto, 0, 7, 5, input,
            2, 64, 0, 0, 7, 5, out, 2, 64, 0, 0,
        ];
        let check = |mut bytes: Vec<u8>| {
            bytes[2] = bytes.len() as u8;
            let config = nusb::descriptors::ConfigurationDescriptor::new(&bytes).unwrap();
            vendor_layout(&config, interface, out, input).is_ok()
        };
        assert!(check(data.clone()));
        let mut hid = data.clone();
        hid[14] = 3;
        hid[17] = 4;
        hid[21] = 3;
        hid[28] = 3;
        assert_eq!(check(hid.clone()), interface == 0);
        hid[17] = 0;
        assert!(!check(hid));
        for i in [11, 12, 13, 14, 15, 16, 20, 21, 22, 27, 28, 29] {
            data[i] ^= 1;
            assert!(!check(data.clone()), "accepted changed USB field at {i}");
            data[i] ^= 1;
        }
        let mut duplicate = data.clone();
        duplicate.extend_from_slice(&data[9..]);
        assert!(!check(duplicate.clone()));
        duplicate[data.len() + 3] = 1;
        assert!(!check(duplicate));
        data.extend([7, 5, 0x84, 3, 16, 0, 1]);
        assert!(!check(data));
    }
}

#[test]
fn opened_usb_serial_requires_exact_descriptor() {
    let serial = "ab:cd:01:23:45:67";
    let mut data = vec![36, 3];
    data.extend(serial.encode_utf16().flat_map(u16::to_le_bytes));
    assert!(serial_matches(&data, serial));
    assert!(!serial_matches(&data, "ab:cd:01:23:45:68"));
    assert!(!serial_matches(&data[..35], serial));
    data.push(0);
    assert!(!serial_matches(&data, serial));
    data.pop();
    data[1] = 2;
    assert!(!serial_matches(&data, serial));
}
