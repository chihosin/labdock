pub(crate) mod esp;
pub(crate) mod mcuboot;
pub mod plan;
use crate::Result;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs::File,
    io::{BufRead, BufReader, Read, Seek, SeekFrom},
    path::Path,
};

const NRF54L15_RANGE: std::ops::Range<u64> = 4096..0x180000;
const ESP_RANGE: std::ops::Range<u64> = 0..0x400000;
const MAX_SEGMENTS: usize = 4096;

fn check(ok: bool) -> Result<()> {
    if ok {
        Ok(())
    } else {
        Err("invalid or out-of-policy image".into())
    }
}

#[derive(Default)]
struct Image {
    range: std::ops::Range<u64>,
    segments: BTreeMap<u64, Vec<u8>>,
    total: u64,
}

impl Image {
    fn add(&mut self, start: u64, size: u64, mut input: impl Read) -> Result<()> {
        check(self.range.contains(&start) && size > 0 && size <= self.range.end - start)?;
        if let Some((&next, _)) = self.segments.range(start..).next() {
            check(start + size <= next)?;
        }
        self.total += size;
        if let Some((&prev, bytes)) = self.segments.range_mut(..start).next_back() {
            let end = prev + bytes.len() as u64;
            check(end <= start)?;
            if end == start {
                let offset = bytes.len();
                bytes.resize(offset + size as usize, 0);
                input.read_exact(&mut bytes[offset..])?;
                return Ok(());
            }
        }
        check(self.segments.len() < MAX_SEGMENTS)?;
        let mut bytes = vec![0; size as usize];
        input.read_exact(&mut bytes)?;
        self.segments.insert(start, bytes);
        Ok(())
    }

    fn elf(&mut self, mut file: impl Read + Seek, size: u64) -> Result<()> {
        fn u16_at(buf: &[u8], i: usize) -> u64 {
            u16::from_le_bytes(buf[i..i + 2].try_into().unwrap()) as u64
        }
        fn u32_at(buf: &[u8], i: usize) -> u64 {
            u32::from_le_bytes(buf[i..i + 4].try_into().unwrap()) as u64
        }
        let mut header = [0; 52];
        file.read_exact(&mut header)?;
        check(
            &header[..7] == b"\x7fELF\x01\x01\x01"
                && u16_at(&header, 16) == 2
                && u16_at(&header, 18) == 40
                && u32_at(&header, 20) == 1
                && u16_at(&header, 40) == 52,
        )?;
        let ph = u32_at(&header, 28);
        let count = u16_at(&header, 44);
        check(
            (1..=1024).contains(&count)
                && u16_at(&header, 42) == 32
                && ph >= 52
                && ph + count * 32 <= size,
        )?;
        let sh = u32_at(&header, 32);
        let sections = u16_at(&header, 48);
        check(
            (sections == 0 && sh == 0)
                || (sections > 0
                    && sections <= 4096
                    && sh >= 52
                    && u16_at(&header, 46) == 40
                    && sh + sections * 40 <= size
                    && u16_at(&header, 50) < sections),
        )?;
        file.seek(SeekFrom::Start(sh))?;
        for _ in 0..sections {
            let mut section = [0; 40];
            file.read_exact(&mut section)?;
            check(u32_at(&section, 8) & 0x800 == 0)?;
            if u32_at(&section, 4) != 8 {
                check(u32_at(&section, 16) + u32_at(&section, 20) <= size)?;
            }
        }
        for i in 0..count {
            file.seek(SeekFrom::Start(ph + i * 32))?;
            let mut entry = [0; 32];
            file.read_exact(&mut entry)?;
            if u32_at(&entry, 0) != 1 {
                continue;
            }
            let n = u32_at(&entry, 16);
            let offset = u32_at(&entry, 4);
            check(n <= u32_at(&entry, 20) && offset + n <= size)?;
            if n > 0 {
                file.seek(SeekFrom::Start(offset))?;
                self.add(u32_at(&entry, 12), n, &mut file)?;
            }
        }
        Ok(())
    }

    fn hex(&mut self, file: impl Read) -> Result<()> {
        let mut reader = BufReader::new(file);
        let mut base = 0u64;
        let mut line = Vec::new();
        let mut record = [0; 5 + 255];
        let mut eof = false;
        // Allow 16-byte data records plus base updates and an entry point.
        let max_records = if self.range == ESP_RANGE {
            0x400000 / 16 + 64 + 2
        } else {
            131072
        };
        for _ in 0..=max_records {
            line.clear();
            if reader.by_ref().take(524).read_until(b'\n', &mut line)? == 0 {
                return check(eof);
            }
            while matches!(line.last(), Some(b'\r' | b'\n')) {
                line.pop();
            }
            check(
                !eof && (11..=521).contains(&line.len()) && line.len() % 2 == 1 && line[0] == b':',
            )?;
            let bytes = &mut record[..line.len() / 2];
            let mut sum = 0u8;
            for (byte, pair) in bytes.iter_mut().zip(line[1..].as_chunks::<2>().0) {
                let digit = |c: u8| char::from(c).to_digit(16).ok_or("invalid hex digit");
                *byte = ((digit(pair[0])? << 4) | digit(pair[1])?) as u8;
                sum = sum.wrapping_add(*byte);
            }
            check(bytes.len() == 5 + bytes[0] as usize && sum == 0)?;
            let addr = u16::from_be_bytes([bytes[1], bytes[2]]) as u64;
            let data = &bytes[4..bytes.len() - 1];
            match (bytes[3], addr, data) {
                (0, _, _) => self.add(base + addr, data.len() as u64, data)?,
                (1, 0, []) => eof = true,
                (kind @ (2 | 4), 0, [hi, lo]) => {
                    base = (u16::from_be_bytes([*hi, *lo]) as u64) << if kind == 2 { 4 } else { 16 }
                }
                (3 | 5, 0, [_, _, _, _]) => {}
                _ => return check(false),
            }
        }
        check(false)
    }
}

fn parse(path: &Path, address: Option<u64>, range: std::ops::Range<u64>) -> Result<Image> {
    check(std::fs::symlink_metadata(path)?.is_file())?;
    let file = File::open(path)?;
    let meta = file.metadata()?;
    let size = meta.len();
    check(meta.is_file() && size <= 128 << 20)?;
    parse_data(path, address, range, file, size)
}
fn parse_data(
    path: &Path,
    address: Option<u64>,
    range: std::ops::Range<u64>,
    file: impl Read + Seek,
    size: u64,
) -> Result<Image> {
    let mut image = Image {
        range,
        ..Default::default()
    };
    match (path.extension().and_then(|s| s.to_str()), address) {
        (Some("elf"), None) if image.range == NRF54L15_RANGE => image.elf(file, size)?,
        (Some("bin"), Some(start)) => image.add(start, size, file)?,
        (Some("hex" | "ihex"), None) => image.hex(file)?,
        _ => return Err("unsupported image".into()),
    }
    check(!image.segments.is_empty())?;
    Ok(image)
}
pub fn prepare(path: &Path, address: Option<u64>) -> Result<Value> {
    let image = parse(path, address, NRF54L15_RANGE)?;
    let segments: Vec<_> = image
        .segments
        .iter()
        .map(|(address, bytes)| {
            json!({
                "address":address,"size":bytes.len(),"sha256":crate::hex(&Sha256::digest(bytes))
            })
        })
        .collect();
    Ok(Value::Array(segments))
}

pub fn artifact(address: u32, bytes: &[u8]) -> Value {
    json!({"format":"bin","address":address,"size":bytes.len(),"sha256":crate::hex(&Sha256::digest(bytes))})
}

fn binary(spec: &str) -> Result<(u64, Vec<u8>)> {
    let (name, addr) = spec.rsplit_once('@').ok_or("expected BIN@ADDRESS")?;
    let address = match addr.strip_prefix("0x") {
        Some(hex) => u32::from_str_radix(hex, 16)?,
        None => addr.parse()?,
    };
    let meta = std::fs::symlink_metadata(name)?;
    check(meta.is_file() && (1..=0x400000).contains(&meta.len()))?;
    let mut bytes = Vec::new();
    File::open(name)?
        .take(meta.len() + 1)
        .read_to_end(&mut bytes)?;
    check(bytes.len() as u64 == meta.len())?;
    Ok((address.into(), bytes))
}

pub struct Physical {
    pub address: u32,
    pub bytes: Vec<u8>,
    pub previous_md5: Option<String>,
}

pub fn physical(target: &str, specs: &[String], base: Option<&str>) -> Result<Physical> {
    check((1..=16).contains(&specs.len()))?;
    let mut segments = Vec::new();
    let mut total = 0;
    for spec in specs {
        if spec.contains('@') {
            let part = binary(spec)?;
            total += part.1.len();
            segments.push(part);
        } else {
            let range = match target {
                "nrf54l15" => NRF54L15_RANGE,
                "esp32c3" | "esp32s3" | "esp32c6" => ESP_RANGE,
                _ => return Err("unsupported target".into()),
            };
            let image = parse(Path::new(spec), None, range)?;
            total += image.total as usize;
            segments.extend(image.segments);
        }
        check(total <= 0x400000 && segments.len() <= MAX_SEGMENTS)?;
    }
    compose(target, segments, base.map(binary).transpose()?)
}

fn compose(
    target: &str,
    mut segments: Vec<(u64, Vec<u8>)>,
    base: Option<(u64, Vec<u8>)>,
) -> Result<Physical> {
    let preserve = base.is_some();
    segments.sort_unstable_by_key(|s| s.0);
    let (start, mut bytes, previous_md5) = if let Some(base) = base {
        check(matches!(target, "esp32c3" | "esp32s3" | "esp32c6"))?;
        let (a, b) = base;
        check(a % 4096 == 0 && b.len().is_multiple_of(4096) && segments[0].0 / 4096 == a / 4096)?;
        let digest = crate::hex(&md5::Md5::digest(&b));
        (a, b, Some(digest))
    } else {
        (segments[0].0, vec![], None)
    };
    let mut end = start;
    for (at, part) in segments {
        let next = at + part.len() as u64;
        if preserve {
            check(at >= end && at / 4096 <= end.div_ceil(4096))?;
            let offset = usize::try_from(at - start)?;
            check(offset + part.len() <= bytes.len())?;
            bytes[offset..offset + part.len()].copy_from_slice(&part);
        } else {
            check(at == end)?;
            if bytes.is_empty() {
                bytes = part;
            } else {
                bytes.extend_from_slice(&part);
            }
        }
        end = next;
    }
    if preserve {
        check(end.next_multiple_of(4096) == start + bytes.len() as u64)?;
    }
    let address = u32::try_from(start)?;
    if target == "nrf54l15" && matches!(address, 0 | 0x20000) {
        bytes.resize(bytes.len().next_multiple_of(16), 255);
    }
    validate(target, address, &bytes)?;
    Ok(Physical {
        address,
        bytes,
        previous_md5,
    })
}

pub(crate) fn rram_extent(standalone: bool, size: u32) -> bool {
    let range = if standalone {
        256..=0x10000
    } else {
        16..=0xd0000
    };
    range.contains(&size) && size.is_multiple_of(16)
}

pub(crate) fn rram_write_extent(address: u32, size: u32) -> bool {
    match address {
        0 | 0x20000 => rram_extent(address == 0, size),
        0xec000 => size == 16,
        _ => false,
    }
}

pub(crate) fn validate(target: &str, address: u32, bytes: &[u8]) -> Result<()> {
    check(!bytes.is_empty() && bytes.len() <= 0x400000)?;
    match target {
        "esp32c3" | "esp32s3" | "esp32c6" => {
            check(address.is_multiple_of(4096) && address <= 0x400000 - bytes.len() as u32)?;
            if address == 0 {
                check(esp::boot(
                    bytes,
                    match target {
                        "esp32c3" => 5,
                        "esp32s3" => 9,
                        _ => 13,
                    },
                ))?;
            }
            check(
                bytes.len().is_multiple_of(4096)
                    || (target == "esp32c6" && address == 0 && esp::is_c6_fixture(bytes)),
            )?;
        }
        "nrf54l15" if address == 0 => {
            check(rram_extent(true, bytes.len() as u32))?;
            let sp = u32::from_le_bytes(bytes[..4].try_into()?);
            let pc = u32::from_le_bytes(bytes[4..8].try_into()?);
            check(
                (0x20000008..=0x20040000).contains(&sp)
                    && sp.is_multiple_of(8)
                    && pc & 1 == 1
                    && (64..bytes.len() as u32).contains(&pc),
            )?;
        }
        "nrf54l15" if address == 0x20000 => {
            check(bytes.len() <= 0xd0000 && mcuboot::verified_tlv(bytes).is_some())?;
        }
        "nrf54l15" if address == 0xec000 && bytes.len() == 16 => (),
        _ => return Err("invalid programming range".into()),
    }
    Ok(())
}

#[test]
fn esp_boot_sectors_are_chip_bound() {
    for (target, id) in [("esp32s3", 9), ("esp32c3", 5), ("esp32c6", 13)] {
        let mut b = vec![0; 4096];
        b[0] = 0xe9;
        b[1] = 1;
        b[3] = 0x20;
        b[12] = id;
        b[28] = 4;
        b[47] = 0xef;
        assert!(validate(target, 0, &b).is_ok(), "{target}");
        b[12] = if id == 13 { 5 } else { 13 };
        assert!(validate(target, 0, &b).is_err());
    }
}
