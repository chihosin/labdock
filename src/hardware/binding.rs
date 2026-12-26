#[cfg(target_os = "macos")]
pub(crate) use super::apple::Binding;
use super::transport::Selection;
use crate::{Result, hex};
use nusb::{Device, MaybeFuture};
use sha2::{Digest, Sha256};
use std::time::Duration;
#[cfg(target_os = "linux")]
use std::{
    fs::{self, File, OpenOptions},
    os::unix::fs::{FileTypeExt, MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
};
const USB_TIMEOUT: Duration = Duration::from_millis(500);

fn ensure(ok: bool, why: &'static str) -> Result<()> {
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
    c6: bool,
    action: impl FnOnce(&Binding, &Device, &nusb::Interface) -> Result<T>,
) -> Result<T> {
    let (binding, dev, interface) = open(sel, c6)?;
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

pub(crate) fn open(sel: &Selection, c6: bool) -> Result<(Binding, Device, u8)> {
    let (vid, pid, interface, cdc, ep_out, ep_in) = if c6 {
        (0x303a, 0x1001, 2, 0, 0x02, 0x83)
    } else {
        (0x1a86, 0x7021, 0, 1, 0x01, 0x81)
    };
    let devices: Vec<_> = nusb::list_devices()
        .wait()?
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
    let (found_index, binding, dev) = super::apple::open(&devices, sel, cdc)?;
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
        .wait()?;
    ensure(
        super::transport::serial_matches(&raw, expected)
            && fingerprint(expected)? == sel.serial_sha256,
        "opened serial mismatch",
    )?;
    let config = dev.active_configuration()?;
    if let Some(index) = super::transport::vendor_layout(&config, interface, ep_out, ep_in)? {
        let name = dev
            .get_string_descriptor(index, 0x409, USB_TIMEOUT)
            .wait()?;
        ensure(name.contains("CMSIS-DAP"), "unverified HID function")?;
    }
    binding.validate()?;
    Ok((binding, dev, interface))
}
