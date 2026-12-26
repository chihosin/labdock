use std::{fs::File, io, os::fd::AsRawFd};
pub(super) fn settings(f: &File) -> io::Result<libc::termios> {
    let mut value = std::mem::MaybeUninit::zeroed();
    if unsafe { libc::tcgetattr(f.as_raw_fd(), value.as_mut_ptr()) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { value.assume_init() })
}

pub(super) fn apply(f: &File, value: &libc::termios) -> io::Result<()> {
    #[cfg(target_os = "macos")]
    {
        let speed = unsafe { libc::cfgetospeed(value) };
        if speed > libc::B230400 {
            // Darwin serial drivers set nonstandard speeds via IOSSIOSPEED.
            let mut base = *value;
            const IOSSIOSPEED: libc::c_ulong = 0x80045402;
            if unsafe { libc::cfsetspeed(&mut base, libc::B115200) } != 0
                || unsafe { libc::tcsetattr(f.as_raw_fd(), libc::TCSANOW, &base) } != 0
                || unsafe { libc::ioctl(f.as_raw_fd(), IOSSIOSPEED, &speed) } < 0
            {
                return Err(io::Error::last_os_error());
            }
            return Ok(());
        }
    }
    if unsafe { libc::tcsetattr(f.as_raw_fd(), libc::TCSANOW, value) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

pub(super) fn identical(a: &libc::termios, b: &libc::termios) -> bool {
    a.c_iflag == b.c_iflag
        && a.c_oflag == b.c_oflag
        && a.c_cflag == b.c_cflag
        && same_local_settings(a, b)
        && a.c_cc == b.c_cc
        && unsafe {
            libc::cfgetispeed(a) == libc::cfgetispeed(b)
                && libc::cfgetospeed(a) == libc::cfgetospeed(b)
        }
}

pub(super) fn configure(raw: &mut libc::termios, baud: Option<u32>, even: bool) -> io::Result<()> {
    unsafe { libc::cfmakeraw(raw) };
    raw.c_cflag &= !(libc::CSTOPB | libc::PARODD | libc::CRTSCTS);
    #[cfg(target_os = "linux")]
    {
        raw.c_cflag &= !libc::CMSPAR;
    }
    raw.c_cflag |= libc::CLOCAL | libc::CREAD;
    if even {
        raw.c_cflag |= libc::PARENB;
    }
    if let Some(rate) = baud {
        let speed = match rate {
            1200 => libc::B1200,
            2400 => libc::B2400,
            4800 => libc::B4800,
            9600 => libc::B9600,
            19200 => libc::B19200,
            38400 => libc::B38400,
            57600 => libc::B57600,
            115200 => libc::B115200,
            230400 => libc::B230400,
            #[cfg(target_os = "linux")]
            460800 => libc::B460800,
            #[cfg(target_os = "linux")]
            921600 => libc::B921600,
            #[cfg(target_os = "linux")]
            2000000 => libc::B2000000,
            #[cfg(target_os = "macos")]
            460800 | 921600 | 2000000 => rate.into(),
            _ => return Err(io::ErrorKind::InvalidInput.into()),
        };
        #[cfg(target_os = "macos")]
        if speed > libc::B230400 {
            raw.c_ispeed = speed;
            raw.c_ospeed = speed;
            return Ok(());
        }
        if unsafe { libc::cfsetspeed(raw, speed) } != 0 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn same_local_settings(a: &libc::termios, b: &libc::termios) -> bool {
    a.c_line == b.c_line && a.c_lflag == b.c_lflag
}
#[cfg(target_os = "macos")]
fn same_local_settings(a: &libc::termios, b: &libc::termios) -> bool {
    // Darwin sets PENDIN when restoring canonical input. Do not flush
    // unread device bytes to clear this transient kernel flag.
    (a.c_lflag ^ b.c_lflag) & !libc::PENDIN == 0
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::fd::FromRawFd;

    #[test]
    fn restore_after_raw_echo() {
        let (mut m, mut s) = (0, 0);
        assert_eq!(
            unsafe {
                libc::openpty(
                    &mut m,
                    &mut s,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                )
            },
            0
        );
        let _master = unsafe { File::from_raw_fd(m) };
        let slave = unsafe { File::from_raw_fd(s) };
        let original = settings(&slave).unwrap();
        #[cfg(all(target_arch = "aarch64", target_env = "musl"))]
        assert!(original.c_cc[19..].iter().all(|v| *v == 0));
        #[cfg(target_os = "linux")]
        let rates = [9600, 115200, 230400, 460800, 921600, 2000000];
        #[cfg(target_os = "macos")]
        let rates = [115200];
        for baud in rates {
            let mut tmp = original;
            configure(&mut tmp, Some(baud), false).unwrap();
            apply(&slave, &tmp).unwrap();
            assert!(identical(&tmp, &settings(&slave).unwrap()));
            assert!(!identical(&original, &settings(&slave).unwrap()));
            apply(&slave, &original).unwrap();
            assert!(identical(&original, &settings(&slave).unwrap()));
        }
    }
}

#[cfg(target_os = "linux")]
#[test]
fn accepted_rates_and_parity_are_explicit() {
    for (baud, code) in [
        (2400, libc::B2400),
        (115200, libc::B115200),
        (460800, libc::B460800),
        (921600, libc::B921600),
        (2000000, libc::B2000000),
    ] {
        let mut raw: libc::termios = unsafe { std::mem::zeroed() };
        raw.c_cflag = libc::PARODD | libc::CMSPAR | libc::CSTOPB;
        configure(&mut raw, Some(baud), baud == 2400).unwrap();
        assert_eq!(unsafe { libc::cfgetospeed(&raw) }, code);
        assert_eq!(
            raw.c_cflag & (libc::PARODD | libc::CMSPAR | libc::CSTOPB),
            0
        );
        assert_eq!(raw.c_cflag & libc::PARENB != 0, baud == 2400);
    }
}

#[test]
fn automatic_high_baud_is_not_filtered_by_os() {
    for rate in [230400, 460800, 921600, 2000000] {
        let mut raw = unsafe { std::mem::zeroed() };
        configure(&mut raw, Some(rate), false).unwrap();
        #[cfg(target_os = "macos")]
        assert_eq!(unsafe { libc::cfgetospeed(&raw) }, rate as libc::speed_t);
    }
}
