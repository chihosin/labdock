use crate::Result;
#[cfg(test)]
use crate::image::esp::C6_FIXTURE_SIZE;
use md5::Digest;
#[cfg(test)]
use sha2::Sha256;

#[cfg(test)]
const MD5: &[u8] = b"a7aaa827ca23c272c12623970738367b";

pub fn check_c6_fixture(image: &[u8]) -> Result<()> {
    if !crate::image::esp::is_c6_fixture(image) {
        return Err("not the pinned fixture".into());
    }
    Ok(())
}

fn packet(op: u8, data: &[u8], checksum: u8) -> Vec<u8> {
    let mut out = vec![0xc0];
    for b in [0, op]
        .into_iter()
        .chain((data.len() as u16).to_le_bytes())
        .chain((checksum as u32).to_le_bytes())
        .chain(data.iter().copied())
    {
        match b {
            0xc0 => out.extend([0xdb, 0xdc]),
            0xdb => out.extend([0xdb, 0xdd]),
            _ => out.push(b),
        }
    }
    out.push(0xc0);
    out
}

fn words(values: &[u32]) -> Vec<u8> {
    values.iter().flat_map(|v| v.to_le_bytes()).collect()
}

fn validate(frame: &[u8], op: u8, n: usize) -> Result<&[u8]> {
    if frame.len() != 12 + n
        || frame[..2] != [1, op]
        || frame[2..4] != ((n + 4) as u16).to_le_bytes()
        || frame[8 + n..10 + n] != [0, 0]
    {
        return Err(format!("ROM rejected op {op:02x}, response length {}", frame.len()).into());
    }
    Ok(&frame[8..8 + n])
}

fn identify(data: &[u8]) -> Result<&'static str> {
    if data.len() != 20 || data[0] != 0 || data[1] & 1 != 0 || data[4] != 0 {
        return Err("unconfirmed ESP or security features active".into());
    }
    match u32::from_le_bytes(data[12..16].try_into()?) {
        5 => Ok("esp32c3"),
        9 => Ok("esp32s3"),
        13 => Ok("esp32c6"),
        _ => Err("unknown ESP chip".into()),
    }
}

fn program_at(
    image: &[u8],
    address: u32,
    mut call: impl FnMut(u8, &[u8], u8) -> Result<Vec<u8>>,
) -> Result<()> {
    if !valid_range(address, image.len()) {
        return Err("size".into());
    }
    const BLOCK: usize = 1024;
    let compressed = image
        .len()
        .is_multiple_of(4096)
        .then(|| miniz_oxide::deflate::compress_to_vec_zlib(image, 1))
        .filter(|bytes| bytes.len().div_ceil(BLOCK) < image.len() / BLOCK);
    let (begin, write, payload) = match compressed.as_deref() {
        Some(bytes) => (0x10, 0x11, bytes),
        None => (0x02, 0x03, image),
    };
    call(
        begin,
        &words(&[
            image.len() as u32,
            payload.len().div_ceil(BLOCK) as u32,
            BLOCK as u32,
            address,
            0,
        ]),
        0,
    )?;
    for (seq, chunk) in payload.chunks(BLOCK).enumerate() {
        let len = if compressed.is_some() {
            chunk.len()
        } else {
            BLOCK
        };
        let mut data = words(&[len as u32, seq as u32, 0, 0]);
        data.extend(chunk);
        data.resize(16 + len, 0xff);
        let check = data[16..].iter().fold(0xef, |c, b| c ^ b);
        call(write, &data, check).map_err(|e| format!("block {seq}: {e}"))?;
    }
    let digest = call(0x13, &words(&[address, image.len() as u32, 0, 0]), 0)?;
    if !digest.eq_ignore_ascii_case(checksum(image).as_bytes()) {
        return Err("ROM checksum mismatch".into());
    }
    Ok(())
}

fn checksum(image: &[u8]) -> String {
    crate::hex(&md5::Md5::digest(image))
}
fn valid_range(address: u32, len: usize) -> bool {
    address.is_multiple_of(4096) && len > 0 && len <= 0x400000 && address <= 0x400000 - len as u32
}
fn write_required(current: &[u8], expected: &[u8], rewrite_matching: bool) -> Result<bool> {
    if current.len() != 32 || !current.iter().all(u8::is_ascii_hexdigit) {
        return Err("invalid ROM checksum".into());
    }
    let matches = current.eq_ignore_ascii_case(expected);
    if rewrite_matching && !matches {
        return Err("unexpected image for explicit rewrite".into());
    }
    Ok(rewrite_matching || !matches)
}

pub fn provision(
    target: &str,
    port: &mut super::cdc::Port,
    image: &[u8],
    rewrite_matching: bool,
    address: u32,
    previous_md5: Option<&str>,
) -> Result<bool> {
    if !valid_range(address, image.len()) {
        return Err("invalid ESP image extent".into());
    }
    if rewrite_matching {
        check_c6_fixture(image)?;
    }
    with_rom(port, Some(target), |_, call| {
        let current = call(0x13, &words(&[address, image.len() as u32, 0, 0]), 0)?;
        let changed = write_required(&current, checksum(image).as_bytes(), rewrite_matching)?;
        if changed && previous_md5.is_some_and(|d| !current.eq_ignore_ascii_case(d.as_bytes())) {
            return Err("ESP previous sector digest mismatch".into());
        }
        if !changed {
            eprintln!("already present, no write");
        } else {
            program_at(image, address, call)?;
        }
        eprintln!("ROM checksum matched");
        Ok(changed)
    })
}
pub fn inspect(
    port: &mut super::cdc::Port,
    expected: Option<&str>,
    address: u32,
    size: u32,
) -> Result<serde_json::Value> {
    with_rom(port, expected, |chip, call| {
        let digest = call(0x13, &words(&[address, size, 0, 0]), 0)?;
        if digest.len() != 32 || !digest.iter().all(u8::is_ascii_hexdigit) {
            return Err("invalid ROM digest".into());
        }
        Ok(
            serde_json::json!({"chip":chip,"size":size,"address":address,"md5":String::from_utf8(digest)?.to_ascii_lowercase(),"reset":true}),
        )
    })
}
type Call<'a> = dyn FnMut(u8, &[u8], u8) -> Result<Vec<u8>> + 'a;

#[derive(Debug, PartialEq)]
enum Boot {
    Download,
    Flash,
    Unknown,
}

fn boot_mode(bytes: &[u8]) -> Boot {
    let has = |s: &[u8]| bytes.windows(s.len()).any(|part| part == s);
    if has(b"SPI_FAST_FLASH_BOOT") {
        Boot::Flash
    } else if has(b"waiting for download") {
        Boot::Download
    } else {
        Boot::Unknown
    }
}

fn reset_lines<T>(
    port: &mut T,
    rts_first: bool,
    mut lines: impl FnMut(&mut T, bool, bool, u64) -> Result<()>,
) -> Result<()> {
    if rts_first {
        lines(port, true, false, 0)?;
    }
    lines(port, false, false, 100)?;
    lines(port, true, false, 100)?;
    lines(port, true, true, 0)?;
    lines(port, false, true, 100)?;
    lines(port, false, false, 100)?;
    Ok(())
}

fn set_lines(port: &mut super::cdc::Port, dtr: bool, rts: bool, ms: u64) -> Result<()> {
    let flags = if dtr { libc::TIOCM_DTR } else { 0 } | if rts { libc::TIOCM_RTS } else { 0 };
    port.lines(flags)?;
    std::thread::sleep(std::time::Duration::from_millis(ms));
    Ok(())
}

fn receive_reply(port: &mut super::cdc::Port) -> Result<Vec<u8>> {
    use std::time::{Duration, Instant};
    let end = Instant::now() + Duration::from_secs(6);
    read_reply(|| port.byte(end))
}

fn read_reply(mut byte: impl FnMut() -> Result<u8>) -> Result<Vec<u8>> {
    let mut buf = Vec::new();
    let mut noise = 0usize;
    let mut active = false;
    while buf.len() < 256 {
        let mut next = || {
            byte().map_err(|e| {
                let frame = if active {
                    buf.len().to_string()
                } else {
                    "none".to_owned()
                };
                format!("{e}, noise={noise} frame={frame}")
            })
        };
        match next()? {
            0xc0 if !buf.is_empty() => return Ok(buf),
            0xc0 => active = true,
            _ if !active => noise += 1,
            0xdb => buf.push(match next()? {
                0xdc => 0xc0,
                0xdd => 0xdb,
                _ => return Err("bad escape".into()),
            }),
            b => buf.push(b),
        }
    }
    Err("bad reply".into())
}

fn observe_boot(mut sample: impl FnMut(bool) -> Result<Vec<u8>>) -> Result<Boot> {
    let mut banner = sample(false)?;
    let mut mode = boot_mode(&banner);
    if mode == Boot::Unknown {
        banner.extend(sample(true)?);
        mode = boot_mode(&banner);
    }
    if mode == Boot::Flash {
        return Err("booted from flash, refusing ROM commands".into());
    }
    Ok(mode)
}

pub fn session<T>(
    binding: &super::binding::Binding,
    wake: bool,
    action: impl FnOnce(&mut super::cdc::Port) -> Result<T>,
) -> Result<T> {
    if wake {
        // One expressly granted line-only cycle before the first submission.
        super::cdc::run(binding, |port| reset_lines(port, false, set_lines))?;
        binding.validate()?;
    }
    super::cdc::run(binding, action)
}

// Release RTS before DTR for an identified native ESP target.
fn enter_loader<T>(
    port: &mut T,
    rts_first: bool,
    lines: impl FnMut(&mut T, bool, bool, u64) -> Result<()>,
    sync: impl FnOnce(&mut T) -> Result<()>,
    mut receive: impl FnMut(&mut T) -> Result<Vec<u8>>,
) -> Result<()> {
    reset_lines(port, rts_first, lines)?;
    sync(port)?;
    for index in 1..=8 {
        let reply = receive(port).map_err(|e| format!("ROM synchronization {index}/8: {e}"))?;
        validate(&reply, 8, 0)?;
        if reply[4..8] == [0; 4] {
            return Err("unexpected loader".into());
        }
    }
    Ok(())
}

fn with_rom<T>(
    port: &mut super::cdc::Port,
    expected: Option<&str>,
    run: impl FnOnce(&str, &mut Call<'_>) -> Result<T>,
) -> Result<T> {
    use std::{thread::sleep, time::Duration};
    port.verify()?;
    let bound = expected.is_some();
    enter_loader(
        port,
        bound,
        |port, dtr, rts, ms| {
            set_lines(port, dtr, rts, ms)?;
            if bound && rts && !dtr {
                port.clear_input()?;
            }
            Ok(())
        },
        |port| {
            if bound {
                observe_boot(|again| {
                    if again {
                        sleep(Duration::from_millis(500));
                    }
                    port.boot_bytes()
                })?;
            }
            port.clear_input()?;
            let mut sync = vec![7, 7, 18, 32];
            sync.resize(36, 0x55);
            port.send(&packet(8, &sync, 0))
        },
        receive_reply,
    )?;
    let mut call = |op, data: &[u8], check| -> Result<Vec<u8>> {
        port.send(&packet(op, data, check))?;
        let n = match op {
            0x14 => 20,
            0x13 => 32,
            _ => 0,
        };
        let reply = receive_reply(port).map_err(|e| format!("ROM response to {op:02x}: {e}"))?;
        Ok(validate(&reply, op, n)?.to_vec())
    };
    let chip = identify(&call(0x14, &[], 0)?)?;
    if expected.is_some_and(|t| t != chip) {
        return Err("wrong ESP chip".into());
    }
    call(0x0d, &[0; 8], 0)?;
    call(0x0b, &words(&[0, 4 << 20, 65536, 4096, 256, 65535]), 0)?;
    let result = run(chip, &mut call)?;
    port.lines(libc::TIOCM_RTS)?;
    sleep(Duration::from_millis(200));
    port.lines(0)?;
    sleep(Duration::from_millis(500));
    port.verify()?;
    Ok(result)
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn framing_and_corruption() {
        let cmd = packet(3, &[0xc0, 0xdb], 0xf4);
        assert_eq!(
            cmd,
            [
                0xc0, 0, 3, 2, 0, 0xf4, 0, 0, 0, 0xdb, 0xdc, 0xdb, 0xdd, 0xc0
            ]
        );
        let mut r = [1, 3, 4, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        assert!(validate(&r, 3, 0).is_ok());
        for n in [0, 1, 2, 8] {
            r[n] ^= 1;
            assert!(validate(&r, 3, 0).is_err());
            r[n] ^= 1;
        }
    }

    #[test]
    fn reject_wrong_or_protected_part() {
        let mut data = [0; 20];
        assert!(identify(&data).is_err());
        data[12] = 13;
        assert!(identify(&data).is_ok());
        for i in [0, 2, 6, 7, 32] {
            data[i / 8] = 1 << (i % 8);
            assert!(identify(&data).is_err());
            data[i / 8] = 0;
        }
        assert!(identify(&data[..19]).is_err());
    }

    #[test]
    fn rewrite_requires_the_known_image_and_exact_digest() {
        assert!(!write_required(MD5, MD5, false).unwrap());
        assert!(write_required(MD5, MD5, true).unwrap());
        assert!(write_required(b"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", MD5, false).unwrap());
        assert!(write_required(b"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", MD5, true).is_err());
        assert!(write_required(&[0; 32], MD5, false).is_err());
        assert!(write_required(b"", MD5, false).is_err());
    }

    #[test]
    fn bounded_without_resubmission() {
        let mut calls = vec![];
        let r = program_at(&vec![0; C6_FIXTURE_SIZE], 0, |op, payload, _| {
            calls.push(op);
            if op == 2 {
                assert_eq!(payload, words(&[142688, 140, 1024, 0, 0]));
            }
            if op == 3 {
                return Err("lost ack".into());
            }
            Ok(vec![])
        });
        assert!(r.is_err());
        assert_eq!(calls, [2, 3]);
        let mut blocks = 0;
        program_at(&vec![0; C6_FIXTURE_SIZE], 0, |op, body, chk| {
            if op == 3 {
                assert_eq!(body.len(), 1040);
                assert_eq!(body[4], blocks);
                if blocks == 139 {
                    assert_eq!(&body[16 + 352..], &[255; 672]);
                }
                assert_eq!(chk, 0xef);
                blocks += 1;
            }
            Ok(if op == 0x13 {
                checksum(&vec![0; C6_FIXTURE_SIZE]).into_bytes()
            } else {
                vec![]
            })
        })
        .unwrap();
        assert_eq!(blocks, 140);
        assert!(program_at(&[], 0, |_, _, _| panic!()).is_err());
        assert!(check_c6_fixture(&vec![0; C6_FIXTURE_SIZE]).is_err());
    }
}

#[cfg(test)]
#[test]
fn compressed_rom_transfer_uses_exact_lengths_and_checks_the_original_bytes() {
    let image: Vec<_> = (0u32..1024).flat_map(u32::to_le_bytes).collect();
    let mut compressed = Vec::new();
    let mut blocks = 0;
    program_at(&image, 0x10000, |op, data, check| {
        match op {
            0x10 => {
                blocks = u32::from_le_bytes(data[4..8].try_into()?);
                assert!(blocks > 0 && blocks < 4);
                assert_eq!(data, words(&[4096, blocks, 1024, 0x10000, 0]));
            }
            0x11 => {
                let seq = compressed.len() / 1024;
                let chunk = &data[16..];
                assert!((1..=1024).contains(&chunk.len()));
                assert_eq!(compressed.len(), seq * 1024);
                assert_eq!(&data[..16], words(&[chunk.len() as u32, seq as u32, 0, 0]));
                assert_eq!(check, chunk.iter().fold(0xef, |v, b| v ^ b));
                compressed.extend_from_slice(chunk);
            }
            0x13 => {
                assert_eq!(data, words(&[0x10000, 4096, 0, 0]));
                return Ok(checksum(&image).into_bytes());
            }
            _ => panic!("unexpected ROM command {op}"),
        }
        Ok(vec![])
    })
    .unwrap();
    assert_eq!(compressed.len().div_ceil(1024), blocks as usize);
    assert!(compressed.ends_with(&0x9af5041fu32.to_be_bytes())); // zlib Adler-32, no flash padding
    assert_eq!(
        miniz_oxide::inflate::decompress_to_vec_zlib(&compressed).unwrap(),
        image
    );
}

#[cfg(test)]
#[test]
fn incompressible_rom_transfer_checks_the_selected_range() {
    let image: Vec<_> = (0u32..128)
        .flat_map(|i| Sha256::digest(i.to_le_bytes()))
        .collect();
    let mut blocks = 0;
    program_at(&image, 0x20000, |op, data, _| {
        match op {
            2 => assert_eq!(data, words(&[4096, 4, 1024, 0x20000, 0])),
            3 => {
                assert_eq!(&data[16..], &image[blocks * 1024..][..1024]);
                blocks += 1
            }
            0x13 => {
                assert_eq!(data, words(&[0x20000, 4096, 0, 0]));
                return Ok(checksum(&image).into_bytes());
            }
            _ => panic!(),
        }
        Ok(vec![])
    })
    .unwrap();
    assert_eq!(blocks, 4);
    assert!(program_at(&image, 1, |_, _, _| panic!()).is_err());
    assert!(program_at(&image, 0x400000, |_, _, _| panic!()).is_err());
    assert!(program_at(&image, 0, |_, _, _| Ok(vec![0; 32])).is_err());
}

#[test]
fn identify_only_supported_unprotected_roms() {
    for (id, expected) in [(5, "esp32c3"), (9, "esp32s3"), (13, "esp32c6")] {
        let mut data = [0; 20];
        data[12] = id;
        assert_eq!(identify(&data).unwrap(), expected);
        data[4] = 1;
        assert!(identify(&data).is_err());
        data[4] = 0;
        data[13] = 1;
        assert!(identify(&data).is_err());
    }
}

#[test]
fn c3_entry_releases_rts_before_dtr_and_never_reissues_sync() {
    let mut calls = Vec::new();
    let result = enter_loader(
        &mut calls,
        true,
        |log, dtr, rts, _| {
            log.push((dtr, rts));
            Ok(())
        },
        |_| Ok(()),
        |_| Err("gap".into()),
    );
    assert!(result.is_err());
    assert_eq!(
        calls,
        [
            (true, false),
            (false, false),
            (true, false),
            (true, true),
            (false, true),
            (false, false)
        ]
    );
    let mut sent = 0;
    let mut received = 0;
    let err = enter_loader(
        &mut (),
        false,
        |_, _, _, _| Ok(()),
        |_| {
            sent += 1;
            Ok(())
        },
        |_| {
            received += 1;
            if received == 3 {
                return Err("timeout".into());
            }
            Ok(vec![1, 8, 4, 0, 7, 18, 7, 18, 0, 0, 0, 0])
        },
    )
    .unwrap_err();
    assert_eq!((sent, received), (1, 3));
    assert!(err.to_string().contains("3/8"));
    assert!(
        enter_loader(
            &mut (),
            true,
            |_, _, _, _| Err("line state".into()),
            |_| panic!(),
            |_| panic!()
        )
        .is_err()
    );
}

#[test]
fn c3_boot_observation_distinguishes_flash_and_download() {
    assert_eq!(boot_mode(b""), Boot::Unknown);
    assert_eq!(boot_mode(b"ESP-ROM:esp32c3\r\n"), Boot::Unknown);
    assert_eq!(
        boot_mode(b"boot:0xc (SPI_FAST_FLASH_BOOT)\r\n"),
        Boot::Flash
    );
    assert_eq!(
        boot_mode(b"boot:0x5 (DOWNLOAD(USB/UART0))\r\nwaiting for download\r\n"),
        Boot::Download
    );
    assert_eq!(
        boot_mode(b"waiting for download\r\nSPI_FAST_FLASH_BOOT"),
        Boot::Flash
    );
}
#[test]
fn line_only_cycle_has_no_data_or_repeat_on_failure() {
    let mut trace = Vec::new();
    reset_lines(&mut trace, false, |t, d, r, _| {
        t.push((d, r));
        Ok(())
    })
    .unwrap();
    assert_eq!(
        trace,
        [
            (false, false),
            (true, false),
            (true, true),
            (false, true),
            (false, false)
        ]
    );
    let mut n = 0;
    assert!(
        reset_lines(&mut n, false, |count, _, _, _| {
            *count += 1;
            if *count == 3 {
                return Err("lost".into());
            }
            Ok(())
        })
        .is_err()
    );
    assert_eq!(n, 3);
}

#[test]
fn silent_noise_and_partial_rom_packets_are_distinct() {
    for (input, expected) in [
        (&[][..], "noise=0 frame=none"),
        (b"private", "noise=7 frame=none"),
        (&[0xc0, 1, 0xdb], "noise=0 frame=1"),
    ] {
        let mut bytes = input.iter().copied();
        let err = read_reply(|| bytes.next().ok_or_else(|| "serial timeout".into())).unwrap_err();
        assert!(err.to_string().contains(expected));
        assert!(!err.to_string().contains("private"));
    }
    let mut bytes = [55, 0xc0, 0xc0, 0xdb, 0xdc, 0xdb, 0xdd, 0xc0].into_iter();
    assert_eq!(
        read_reply(|| Ok(bytes.next().unwrap())).unwrap(),
        [0xc0, 0xdb]
    );
}

#[test]
fn boot_guard_stops_flash_and_accepts_split_download() {
    let mut parts = [b"waiting for ".to_vec(), b"download".to_vec()].into_iter();
    assert_eq!(
        observe_boot(|_| Ok(parts.next().unwrap())).unwrap(),
        Boot::Download
    );
    let mut calls = 0;
    assert_eq!(
        observe_boot(|_| {
            calls += 1;
            Ok(vec![])
        })
        .unwrap(),
        Boot::Unknown
    );
    assert_eq!(calls, 2);
    assert!(
        observe_boot(|again| {
            assert!(!again);
            Ok(b"SPI_FAST_FLASH_BOOT".to_vec())
        })
        .is_err()
    );
}

#[derive(Clone, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct FlashRange {
    pub address: u32,
    pub size: u32,
    pub sha256: String,
    pub previous_md5: String,
}

pub(crate) fn provision_ranges(
    target: &str,
    port: &mut super::cdc::Port,
    ranges: &[FlashRange],
    images: &[Vec<u8>],
    progress: impl FnMut(usize, &'static str) -> Result<()>,
) -> Result<bool> {
    with_rom(port, Some(target), |_, call| {
        write_ranges(ranges, images, progress, call)
    })
}

fn write_ranges(
    ranges: &[FlashRange],
    images: &[Vec<u8>],
    mut progress: impl FnMut(usize, &'static str) -> Result<()>,
    call: &mut Call<'_>,
) -> Result<bool> {
    if ranges.len() != images.len() || !(2..=16).contains(&ranges.len()) {
        return Err("incomplete ESP image set".into());
    }
    // Check every previous image before the first FLASH_BEGIN. Write the
    // bootloader last. A missing verification always leaves the board pending.
    let mut changed = Vec::new();
    for (range, image) in ranges.iter().zip(images) {
        if range.size as usize != image.len()
            || !valid_range(range.address, image.len())
            || !image.len().is_multiple_of(4096)
        {
            return Err("invalid ESP range".into());
        }
        let prior = call(0x13, &words(&[range.address, range.size, 0, 0]), 0)?;
        let write = write_required(&prior, checksum(image).as_bytes(), false)?;
        if write && !prior.eq_ignore_ascii_case(range.previous_md5.as_bytes()) {
            return Err("ESP previous range digest mismatch".into());
        }
        changed.push(write);
    }
    for index in (0..ranges.len()).rev() {
        if changed[index] {
            progress(index, "started")?;
            program_at(&images[index], ranges[index].address, &mut *call)?;
        }
        progress(
            index,
            if changed[index] {
                "verified"
            } else {
                "unchanged"
            },
        )?;
    }
    Ok(changed.contains(&true))
}

#[test]
fn all_bases_checked_before_writes_and_no_implicit_hole_or_replay() {
    let images = vec![vec![1; 4096], vec![2; 4096], vec![3; 4096]];
    let ranges: Vec<_> = [0, 0x8000, 0x10000]
        .into_iter()
        .map(|address| FlashRange {
            address,
            size: 4096,
            previous_md5: "a".repeat(32),
            sha256: String::new(),
        })
        .collect();
    for fault in ["base", "loss", "none"] {
        let mut begins = Vec::new();
        let mut events = Vec::new();
        let result = write_ranges(
            &ranges,
            &images,
            |i, state| {
                events.push((i, state));
                Ok(())
            },
            &mut |op, data, _| match op {
                0x13 => {
                    let address = u32::from_le_bytes(data[..4].try_into()?);
                    let index = ranges.iter().position(|r| r.address == address).unwrap();
                    if index == 1 || begins.contains(&address) {
                        return Ok(checksum(&images[index]).into_bytes());
                    }
                    if index == 2 && fault == "base" {
                        return Ok(vec![b'b'; 32]);
                    }
                    Ok(vec![b'a'; 32])
                }
                0x10 => {
                    begins.push(u32::from_le_bytes(data[12..16].try_into()?));
                    Ok(vec![])
                }
                0x11 if fault == "loss" && begins.len() == 2 => Err("transport lost".into()),
                0x11 => Ok(vec![]),
                _ => panic!(),
            },
        );
        if fault == "base" {
            assert!(result.is_err() && events.is_empty() && begins.is_empty());
            continue;
        }
        assert_eq!(begins, [0x10000, 0]);
        assert_eq!(
            events[..4],
            [
                (2, "started"),
                (2, "verified"),
                (1, "unchanged"),
                (0, "started")
            ]
        );
        assert_eq!(result.is_ok(), fault == "none");
        assert_eq!(events.len(), if fault == "loss" { 4 } else { 5 });
    }
}
