#[cfg(any(target_os = "linux", test))]
#[path = "../../src/image"]
#[allow(dead_code)]
mod image {
    pub(crate) mod esp;
}
#[cfg(any(target_os = "linux", test))]
#[path = "../../src/debug"]
#[allow(dead_code)]
mod debug {
    pub(crate) mod riscv;
    pub(crate) mod xtensa;
}
#[cfg(any(target_os = "linux", test))]
#[path = "../../src/hardware"]
#[allow(dead_code)]
mod hardware {
    pub(crate) mod binding;
    pub(crate) mod esp;
    #[path = "probe"]
    pub(crate) mod probe {
        mod jtag;
        pub(crate) mod riscv;
        mod targets;
    }
    #[cfg(target_os = "macos")]
    mod macos;
    mod terminal;
}
#[cfg(target_os = "linux")]
use hardware::{
    binding,
    esp::{cdc, rom},
    probe::riscv,
};
#[cfg(any(target_os = "linux", test))]
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
#[cfg(any(target_os = "linux", test))]
fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|v| format!("{v:02x}")).collect()
}
#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("Linux lab host required");
    std::process::exit(2)
}

#[cfg(target_os = "linux")]
#[path = "cdc.rs"]
mod trials;

#[cfg(target_os = "linux")]
fn main() -> Result<()> {
    use std::{fs, io::Read};
    let mode = std::env::args().nth(1).ok_or("mode required")?;
    let sel = serde_json::from_slice(&fs::read("selection.json")?)?;
    let mut image = Vec::new();
    let mut blocks = Vec::new();
    let mut args = std::env::args().skip(2);
    let first = if matches!(mode.as_str(), "stream" | "echo") {
        let n = args
            .next()
            .ok_or("expected sequence required")?
            .parse::<u32>()?;
        n.checked_add(120000).ok_or("sequence overflow")?;
        n
    } else {
        0
    };
    if args.next().is_some() {
        return Err("extra arguments".into());
    }
    match mode.as_str() {
        "provision" => {
            fs::File::open("fixture.bin")?
                .take(142689)
                .read_to_end(&mut image)?;
            rom::check_c6_fixture(&image)?;
        }
        "echo" => {
            fs::File::open("blocks")?
                .take(65537)
                .read_to_end(&mut blocks)?;
            checked_frames(&blocks, first)?;
        }
        "recover-boot" => {
            fs::File::create_new("boot-attempted")?.sync_all()?;
            fs::File::open(".")?.sync_all()?;
        }
        "observe" | "step" | "stream" | "compare" => {}
        _ => return Err("unsupported mode".into()),
    }
    binding::session(&sel, true, |binding, _, intf| {
        if matches!(mode.as_str(), "observe" | "step" | "compare") {
            println!("{}", riscv::c6_session(intf, &mode, |_| Ok(()), None)?);
            return Ok(());
        }
        cdc::run(binding, |port| match mode.as_str() {
            "recover-boot" => recover_boot(|flags, ms| {
                port.lines(flags)?;
                std::thread::sleep(std::time::Duration::from_millis(ms));
                port.verify()
            }),
            "provision" => rom::provision("esp32c6", port, &image, false, 0, None).map(|_| ()),
            "echo" => port.echo(&blocks),
            "stream" => port.stream(intf, first),
            _ => unreachable!(),
        })
    })?;
    println!("closed");
    Ok(())
}
#[cfg(test)]
#[test]
fn stream_crc() {
    let b = block(0x12345678);
    assert_eq!(&b[..8], b"RMT1xV4\x12");
    assert_eq!(u32::from_le_bytes(b[60..].try_into().unwrap()), 0xe0820588);
}

#[cfg(any(target_os = "linux", test))]
fn block(seq: u32) -> [u8; 64] {
    let mut buf = [0; 64];
    buf[..4].copy_from_slice(b"RMT1");
    buf[4..8].copy_from_slice(&seq.to_le_bytes());
    for (i, b) in buf[8..60].iter_mut().enumerate() {
        *b = (seq as u8).wrapping_add(i as u8);
    }
    let crc = checksum(&buf[..60]);
    buf[60..].copy_from_slice(&crc);
    buf
}

#[cfg(any(target_os = "linux", test))]
fn checksum(data: &[u8]) -> [u8; 4] {
    let mut crc = !0u32;
    for &b in data {
        crc ^= b as u32;
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0u32.wrapping_sub(crc & 1) & 0xedb88320);
        }
    }
    (!crc).to_le_bytes()
}

#[cfg(any(target_os = "linux", test))]
fn checked_frames(data: &[u8], first: u32) -> Result<()> {
    let (blocks, tail) = data.as_chunks::<64>();
    if blocks.is_empty() || blocks.len() > 1024 || !tail.is_empty() {
        return Err("block count".into());
    }
    for (i, b) in blocks.iter().enumerate() {
        let seq = first.checked_add(i as u32).ok_or("sequence overflow")?;
        if &b[..4] != b"RMT1" || b[4..8] != seq.to_le_bytes() || b[60..] != checksum(&b[..60]) {
            return Err("unexpected fixture frame".into());
        }
    }
    Ok(())
}

#[test]
fn stale_sequence_and_bad_crc_do_not_start_echo() {
    let data = [block(27483), block(27484)].concat();
    assert!(checked_frames(&data, 27483).is_ok());
    assert!(checked_frames(&data, 27482).is_err());
    assert!(checked_frames(&data[..127], 27483).is_err());
    let mut broken = data;
    broken[90] ^= 1;
    assert!(checked_frames(&broken, 27483).is_err());
}

#[cfg(any(target_os = "linux", test))]
fn recover_boot(mut set: impl FnMut(i32, u64) -> Result<()>) -> Result<()> {
    set(libc::TIOCM_RTS, 200)?;
    set(0, 500)
}

#[test]
fn recovery_does_not_send_rom_commands_or_repeat_a_line_change() {
    let mut sequence = Vec::new();
    recover_boot(|flags, _| {
        sequence.push(flags);
        Ok(())
    })
    .unwrap();
    assert_eq!(sequence, [libc::TIOCM_RTS, 0]);
    let mut attempts = 0;
    assert!(
        recover_boot(|_, _| {
            attempts += 1;
            Err("unknown".into())
        })
        .is_err()
    );
    assert_eq!(attempts, 1);
}
