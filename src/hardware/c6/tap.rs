use crate::Result;
#[derive(Default)]
struct Scan(Vec<u8>);
impl Scan {
    fn reset_tap(&mut self) {
        self.0.extend([2, 2, 2, 2, 2, 2, 0]);
    }
    fn ir(&mut self, ir: u8) {
        self.0.extend([2, 2, 0, 0]);
        self.shift(5, ir.into(), false);
    }
    fn dr(&mut self, len: u8, val: u64, cap: bool) {
        self.0.extend([2, 0, 0]);
        self.shift(len, val, cap);
    }
    fn shift(&mut self, len: u8, val: u64, cap: bool) {
        for bit in 0..len {
            self.0
                .push(((val >> bit) & 1) as u8 | u8::from(bit + 1 == len) << 1 | u8::from(cap) << 2)
        }
        self.0.extend([2, 0]);
        self.0.extend([0; 8]);
    }
    fn finish(mut self) -> Vec<u8> {
        self.0.extend([10, 10]);
        self.0
            .as_chunks::<2>()
            .0
            .iter()
            .map(|p| p[0] << 4 | p[1])
            .collect()
    }
}
impl Scan {
    fn xtensa(&mut self, core: u8, ir: u8, len: u8, value: u32) {
        self.0.extend([2, 2, 0, 0]);
        let instruction = if core == 0 {
            0x3e0 | ir as u64
        } else {
            0x1f | ((ir as u64) << 5)
        };
        self.shift(10, instruction, false);
        self.dr(len + 1, u64::from(value) << core, true);
    }
}
fn extract(bytes: &[u8], core: u8, bits: u8) -> Result<u32> {
    if core > 1 || !matches!(bits, 8 | 32) || bytes.len() != usize::from(bits / 8 + 1) {
        return Err("invalid TAP capture".into());
    }
    let mut word = [0; 8];
    word[..bytes.len()].copy_from_slice(bytes);
    Ok(((u64::from_le_bytes(word) >> core) & ((1u64 << bits) - 1)) as u32)
}
fn nexus_reply(bytes: &[u8], core: u8) -> Result<u32> {
    if bytes.len() != 6 || core > 1 {
        return Err("invalid Nexus capture".into());
    }
    let mut data = [0; 8];
    data[..6].copy_from_slice(bytes);
    let capture = u64::from_le_bytes(data) >> core;
    if capture & 3 != 0 {
        return Err("Nexus failed or busy, no replay".into());
    }
    Ok((capture >> 9) as u32)
}
fn request(address: u8, data: Option<u32>) -> u64 {
    ((address as u64) << 34) | data.map_or(1, |v| ((v as u64) << 2) | 2)
}
fn response(bytes: &[u8]) -> Result<u32> {
    if bytes.len() != 6 || bytes[0] & 3 != 0 {
        return Err("DMI failed or busy, no replay".into());
    }
    let mut word = [0; 8];
    word[..6].copy_from_slice(bytes);
    Ok((u64::from_le_bytes(word) >> 2) as u32)
}

mod usb {
    use super::*;
    use nusb::{
        Endpoint, Interface,
        transfer::{Buffer, Bulk, In, Out},
    };
    use std::time::Duration;
    pub struct Link {
        tx: Endpoint<Bulk, Out>,
        rx: Endpoint<Bulk, In>,
        len: u8,
        pub c3: bool,
        pub idcode: u32,
        pub exchanges: u32,
        pub usb_ns: u64,
        pub max_ns: u64,
    }
    impl Link {
        fn transfer(&mut self, s: Scan, n: usize) -> Result<Vec<u8>> {
            self.exchange(s.finish(), n)
        }
        fn exchange(&mut self, bytes: Vec<u8>, n: usize) -> Result<Vec<u8>> {
            let timeout = Duration::from_millis(500);
            let size = bytes.len();
            let start = std::time::Instant::now();
            let sent = self.tx.transfer_blocking(Buffer::from(bytes), timeout);
            sent.status?;
            if sent.actual_len != size {
                return Err("short TAP transfer".into());
            }
            let incoming = self
                .rx
                .transfer_blocking(Buffer::new(64), timeout)
                .into_result()?;
            if incoming.len() != n {
                return Err(format!("TAP capture {} expected {n}", incoming.len()).into());
            }
            let elapsed = start.elapsed().as_nanos() as u64;
            self.exchanges += 1;
            self.usb_ns += elapsed;
            self.max_ns = self.max_ns.max(elapsed);
            Ok(incoming.to_vec())
        }
        pub fn connect(intf: &Interface) -> Result<Self> {
            Ok(Self {
                tx: intf.endpoint(2)?,
                rx: intf.endpoint(0x83)?,
                len: 0,
                c3: false,
                idcode: 0,
                exchanges: 0,
                usb_ns: 0,
                max_ns: 0,
            })
        }
        pub fn chain(&mut self) -> Result<[u32; 2]> {
            let mut s = Scan::default();
            s.reset_tap();
            s.dr(64, 0, true);
            let bytes = self.transfer(s, 8)?;
            Ok([
                u32::from_le_bytes(bytes[..4].try_into()?),
                u32::from_le_bytes(bytes[4..].try_into()?),
            ])
        }
        pub fn xtensa(&mut self, core: u8, ir: u8, bits: u8, data: u32) -> Result<u32> {
            if core > 1 || !matches!(bits, 8 | 32) {
                return Err("invalid TAP selection".into());
            }
            let mut s = Scan::default();
            s.xtensa(core, ir, bits, data);
            extract(&self.transfer(s, usize::from(bits / 8 + 1))?, core, bits)
        }
        pub fn nexus(&mut self, core: u8, reg: u8, data: Option<u32>) -> Result<u32> {
            if core > 1 || reg > 0x7f {
                return Err("invalid Nexus target".into());
            }
            let mut s = Scan::default();
            s.xtensa(
                core,
                0x1c,
                8,
                u32::from(reg) * 2 + u32::from(data.is_some()),
            );
            s.dr(33, u64::from(data.unwrap_or(0)) << core, true);
            nexus_reply(&self.transfer(s, 6)?, core)
        }
        pub fn open(intf: &Interface, trace: bool) -> Result<Self> {
            Self::riscv(intf, trace, false)
        }
        pub fn riscv(intf: &Interface, trace: bool, c3: bool) -> Result<Self> {
            let mut bus = Self::connect(intf)?;
            bus.c3 = c3;
            let mut s = Scan::default();
            s.reset_tap();
            s.dr(32, 0, true);
            s.ir(0x10);
            s.dr(32, 0, true);
            let a = bus.transfer(s, 8)?;
            let id = u32::from_le_bytes(a[..4].try_into()?);
            let dtm = u32::from_le_bytes(a[4..].try_into()?);
            if trace {
                eprintln!("idcode={id:08x} dtmcs={dtm:08x}");
            }
            let abits = ((dtm >> 4) & 63) as u8;
            if id & 0x0fffffff != (if c3 { 0x5c25 } else { 0xdc25 })
                || dtm & 0xc0f != 1
                || !(6..=14).contains(&abits)
            {
                return Err("unconfirmed RISC-V TAP".into());
            }
            bus.idcode = id;
            bus.len = 34 + abits;
            Ok(bus)
        }
        fn dmi(&mut self, address: u8, data: Option<u32>) -> Result<u32> {
            let mut s = Scan::default();
            s.ir(0x11);
            s.dr(self.len, request(address, data), false);
            s.dr(self.len, 0, true);
            response(&self.transfer(s, 6)?)
        }
        pub fn batch_supported(&self) -> bool {
            self.len == 41
        }
        pub fn ram_batch(&self, compact: bool) -> Result<Vec<u8>> {
            if self.len != 41 {
                return Err("unexpected DMI width".into());
            }
            let mut scan = Scan::default();
            scan.ir(0x11);
            scan.dr(41, request(0x3c, None), false);
            for _ in 0..7 {
                scan.dr(41, request(0x3c, None), true);
            }
            scan.dr(41, 0, true);
            let raw = scan.finish();
            Ok(if compact { compress(&raw) } else { raw })
        }
        pub fn read_eight(&mut self, packet: &[u8]) -> Result<[u32; 8]> {
            decode_words(&self.exchange(packet.to_vec(), 41)?)
        }
        pub fn sample(&mut self) -> Result<[u32; 4]> {
            if self.len != 41 {
                return Err("unexpected DMI width".into());
            }
            let mut values = [0; 4];
            for (pair, chunk) in values.as_chunks_mut::<2>().0.iter_mut().enumerate() {
                let commands = compress(&pair_scan(pair).finish());
                let words = self.read_eight(&commands)?;
                chunk.copy_from_slice(&pair_values(words)?);
            }
            Ok(values)
        }
        pub fn read(&mut self, addr: u8) -> Result<u32> {
            self.dmi(addr, None)
        }
        pub fn write(&mut self, addr: u8, val: u32) -> Result<()> {
            self.dmi(addr, Some(val)).map(|_| ())
        }
    }
}
pub use usb::Link;
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn clocks_leave_idle_without_chip_reset() {
        let mut tap = Scan::default();
        tap.reset_tap();
        tap.ir(0x11);
        tap.dr(41, request(0x11, None), false);
        tap.dr(41, 0, true);
        let bytes = tap.finish();
        let mut state = 0;
        let mut captured = 0;
        for b in bytes {
            for n in [b >> 4, b & 15] {
                if n == 10 {
                    continue;
                }
                assert!(n < 8);
                if n & 4 != 0 {
                    assert_eq!(state, 4);
                    captured += 1;
                }
                state = [
                    [1, 0],
                    [1, 2],
                    [3, 9],
                    [4, 5],
                    [4, 5],
                    [6, 8],
                    [6, 7],
                    [4, 8],
                    [1, 2],
                    [10, 0],
                    [11, 12],
                    [11, 12],
                    [13, 15],
                    [13, 14],
                    [11, 15],
                    [1, 2],
                ][state][((n >> 1) & 1) as usize];
            }
        }
        assert_eq!((state, captured), (1, 41));
    }
    #[test]
    fn dmi_words() {
        assert_eq!(request(0x11, None), (0x11u64 << 34) | 1);
        assert_eq!(request(0x10, Some(1)), (0x10u64 << 34) | 6);
        assert!(response(&[2, 0, 0, 0, 0, 0]).is_err());
        assert!(response(&[3, 0, 0, 0, 0, 0]).is_err());
        assert_eq!(response(&[4, 0, 0, 0, 0, 0]).unwrap(), 1);
    }
}

#[cfg(test)]
#[test]
fn packed_dmi_reads_check_every_status() {
    let mut v = [0u8; 41];
    for i in 0..8 {
        for bit in 0..32 {
            let offset = 41 * i + 2 + bit;
            if (0x81234560u32 + i as u32) >> bit & 1 != 0 {
                v[offset / 8] |= 1 << (offset % 8);
            }
        }
    }
    assert_eq!(
        decode_words(&v).unwrap(),
        std::array::from_fn(|i| 0x81234560 + i as u32)
    );
    for i in 0..8 {
        let mut bad = v;
        bad[i * 41 / 8] |= 1 << (i * 41 % 8);
        assert!(decode_words(&bad).is_err());
    }
    assert!(decode_words(&v[..40]).is_err());
}
fn decode_words(bytes: &[u8]) -> Result<[u32; 8]> {
    if bytes.len() != 41 {
        return Err("short DMI batch".into());
    }
    let mut data = [0; 8];
    for (i, out) in data.iter_mut().enumerate() {
        let mut word = [0; 8];
        word[..6].copy_from_slice(&bytes[i * 5..i * 5 + 6]);
        let raw = u64::from_le_bytes(word) >> i;
        if raw & 3 != 0 {
            return Err("DMI batch error".into());
        }
        *out = (raw >> 2) as u32;
    }
    Ok(data)
}

#[test]
fn compression_preserves_every_clock() {
    let mut scan = Scan::default();
    scan.ir(0x11);
    scan.dr(41, request(0x3c, None), false);
    for _ in 0..7 {
        scan.dr(41, request(0x3c, None), true);
    }
    scan.dr(41, 0, true);
    let raw = scan.finish();
    let short = compress(&raw);
    assert_eq!(expanded(&short), expanded(&raw));
    assert!(short.len() <= 128);
}

#[cfg(test)]
fn expanded(short: &[u8]) -> Vec<u8> {
    let mut expanded = vec![];
    let mut shift = 0;
    for b in short {
        for n in [b >> 4, b & 15] {
            if n >= 12 {
                let cmd = *expanded.last().unwrap();
                expanded.extend(std::iter::repeat_n(cmd, usize::from(n & 3) << shift));
                shift += 2;
            } else {
                assert!(n < 8 || n == 10);
                expanded.push(n);
                shift = 0;
            }
        }
    }
    while expanded.last() == Some(&10) {
        expanded.pop();
    }
    expanded
}

fn compress(bytes: &[u8]) -> Vec<u8> {
    let commands: Vec<_> = bytes.iter().flat_map(|b| [b >> 4, b & 15]).collect();
    let mut out = vec![];
    for run in commands.chunk_by(|a, b| a == b && *a < 8) {
        out.push(run[0]);
        let mut count = run.len() - 1;
        while count > 0 {
            out.push(12 + (count as u8 & 3));
            count >>= 2;
        }
    }
    out.push(10);
    out.as_chunks::<2>()
        .0
        .iter()
        .map(|p| p[0] << 4 | p[1])
        .collect()
}

#[test]
fn two_words_use_exactly_the_approved_sba_operations() {
    for (pair, addresses) in [(0, [0x4080cdf8, 0x4080cdfc]), (1, [0x4080ce00, 0x4080ce80])] {
        let mut reference = Scan::default();
        for address in addresses {
            for (reg, value) in [
                (0x38, Some(0x140000)),
                (0x39, Some(address)),
                (0x38, None),
                (0x3c, None),
            ] {
                reference.ir(0x11);
                reference.dr(41, request(reg, value), false);
                reference.dr(41, 0, true);
            }
        }
        let encoded = compress(&pair_scan(pair).finish());
        assert_eq!(expanded(&encoded), expanded(&reference.finish()));
        assert!(encoded.len() <= 256);
    }
    let mut responses = [0; 8];
    responses[3] = 1234;
    responses[7] = 4321;
    assert_eq!(pair_values(responses).unwrap(), [1234, 4321]);
    for slot in [2, 6] {
        let mut bad = responses;
        bad[slot] = 1 << 21;
        assert!(pair_values(bad).is_err());
    }
}

fn pair_scan(pair: usize) -> Scan {
    let mut scan = Scan::default();
    for addr in [[0x4080cdf8, 0x4080cdfc], [0x4080ce00, 0x4080ce80]][pair] {
        for req in [
            request(0x38, Some(0x140000)),
            request(0x39, Some(addr)),
            request(0x38, None),
            request(0x3c, None),
        ] {
            scan.ir(0x11);
            scan.dr(41, req, false);
            scan.dr(41, 0, true);
        }
    }
    scan
}

fn pair_values(words: [u32; 8]) -> Result<[u32; 2]> {
    if (words[2] | words[6]) & 0x607000 != 0 {
        return Err("SBA pair status".into());
    }
    Ok([words[3], words[7]])
}

#[cfg(test)]
#[test]
fn dual_core_scan_routes_the_other_tap_to_bypass() {
    for (core, ir, dr) in [(0, 0x3fc, 0x88), (1, 0x39f, 0x110)] {
        let mut scan = Scan::default();
        scan.xtensa(core, 0x1c, 8, 0x88);
        let mut reference = Scan::default();
        reference.0.extend([2, 2, 0, 0]);
        reference.shift(10, ir, false);
        reference.dr(9, dr, true);
        assert_eq!(scan.0, reference.0);
        assert_eq!(extract(&dr.to_le_bytes()[..2], core, 8).unwrap(), 0x88);
        assert!(extract(&[0], core, 8).is_err());
    }
}

#[cfg(test)]
#[test]
fn nexus_keeps_status_and_data_on_the_same_core() {
    for core in [0, 1] {
        let reply = (0xa50b81d7u64 << (9 + core)).to_le_bytes();
        assert_eq!(nexus_reply(&reply[..6], core).unwrap(), 0xa50b81d7);
        for err in [1, 2, 3] {
            let mut failed = reply;
            failed[0] = err << core;
            assert!(nexus_reply(&failed[..6], core).is_err());
        }
        assert!(nexus_reply(&reply[..5], core).is_err());
    }
}
