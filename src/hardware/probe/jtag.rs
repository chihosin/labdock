use super::targets;
use crate::{Result, debug::riscv::Target, hardware::binding::ensure};
use bitvec::{field::BitField, prelude::*};
use nusb::{
    Interface,
    transfer::{Buffer, Bulk, In, Out},
};
use probe_rs::{
    MemoryMappedRegister,
    architecture::{
        riscv::{
            communication_interface::{Sbaddress0, Sbcs, Sbdata0},
            dtm::jtag_dtm::{DmiOperation, Dtmcs, JtagDtm},
        },
        xtensa::{
            communication_interface::{XtensaCommunicationInterface, XtensaDebugInterfaceState},
            xdm::{PowerControl, PowerStatus, Xdm},
        },
    },
    probe::{DebugProbe, DebugProbeError, JtagAccess, RawJtagIo, shift_dr},
};
use probe_rs_espressif::espusbjtag::{Command, EspJtagIo, EspUsbJtag};
use serde_json::{Value, json};
use std::time::{Duration, Instant};

type Exchange = Box<dyn FnMut(Vec<u8>, usize) -> Result<Vec<u8>> + Send>;

struct Transport {
    io: Exchange,
    clocks: Vec<u8>,
    bits: usize,
    exchanges: u32,
    usb_ns: u64,
    max_ns: u64,
}

impl std::fmt::Debug for Transport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("bound ESP USB interface")
    }
}

impl EspJtagIo for Transport {
    fn shift_bit(
        &mut self,
        tms: bool,
        tdi: bool,
        cap: bool,
    ) -> std::result::Result<(), DebugProbeError> {
        self.bits += usize::from(cap);
        self.clocks.push(Command::Clock { tms, tdi, cap }.into());
        Ok(())
    }
    fn read_captured_bits(&mut self) -> std::result::Result<BitVec, DebugProbeError> {
        // A TAP reset without captures belongs to the next transaction.
        let bits = self.bits;
        if bits == 0 {
            return Ok(BitVec::new());
        }
        let packet = self.packet(false);
        let reply = self
            .exchange(packet, bits.div_ceil(8))
            .map_err(|e| DebugProbeError::Other(e.to_string()))?;
        Ok(reply.view_bits::<Lsb0>()[..bits].iter().by_vals().collect())
    }
}

impl Transport {
    fn exchange(&mut self, bytes: Vec<u8>, n: usize) -> Result<Vec<u8>> {
        let start = Instant::now();
        let data = (self.io)(bytes, n)?;
        if data.len() != n {
            return Err(format!("TAP capture {} expected {n}", data.len()).into());
        }
        let elapsed = start.elapsed().as_nanos() as u64;
        self.exchanges += 1;
        self.usb_ns += elapsed;
        self.max_ns = self.max_ns.max(elapsed);
        Ok(data)
    }
    fn packet(&mut self, compact: bool) -> Vec<u8> {
        // Compress the original clocks before packing nibbles into the USB transfer.
        let mut encoded = Vec::new();
        let clocks = if compact {
            for run in self.clocks.chunk_by(|a, b| a == b) {
                encoded.push(run[0]);
                let mut count = run.len() - 1;
                while count > 0 {
                    encoded.push(Command::Repeat(count as u8 & 3).into());
                    count >>= 2;
                }
            }
            // Preserve both flush nibbles from an even-length raw packet.
            if self.clocks.len().is_multiple_of(2) {
                encoded.push(Command::Flush.into());
            }
            &mut encoded
        } else {
            &mut self.clocks
        };
        clocks.extend([u8::from(Command::Flush); 2]);
        let packet = clocks
            .as_chunks::<2>()
            .0
            .iter()
            .map(|p| p[0] << 4 | p[1])
            .collect();
        self.bits = 0;
        self.clocks.clear();
        packet
    }
}

pub(super) struct Link {
    tap: EspUsbJtag<Transport>,
    abits: u32,
    pub c3: bool,
    pub idcode: u32,
}

impl Link {
    pub fn connect(intf: &Interface, name: &str) -> Result<Self> {
        let mut tx = intf.endpoint::<Bulk, Out>(2)?;
        let mut rx = intf.endpoint::<Bulk, In>(0x83)?;
        Self::new(
            name,
            Box::new(move |bytes, _| {
                let timeout = Duration::from_millis(500);
                let size = bytes.len();
                let sent = tx.transfer_blocking(Buffer::from(bytes), timeout);
                sent.status?;
                ensure(sent.actual_len == size, "short TAP transfer")?;
                Ok(rx
                    .transfer_blocking(Buffer::new(64), timeout)
                    .into_result()?
                    .into_vec())
            }),
        )
    }
    fn new(name: &str, io: Exchange) -> Result<Self> {
        let (chain, idcode) = targets::esp_chain(name)?;
        let mut tap = EspUsbJtag::from_transport(Transport {
            io,
            clocks: Vec::new(),
            bits: 0,
            exchanges: 0,
            usb_ns: 0,
            max_ns: 0,
        });
        tap.set_scan_chain(&chain)?;
        tap.set_idle_cycles(8)?;
        tap.attach()?;
        Ok(Self {
            tap,
            abits: 0,
            c3: name == "esp32c3",
            idcode,
        })
    }
    pub(super) fn usb_stats(&mut self) -> Value {
        let io = self.tap.transport_mut();
        json!({"exchanges":io.exchanges,"ns":io.usb_ns,"max_ns":io.max_ns})
    }
    pub fn chain(&mut self) -> Result<[u32; 2]> {
        self.tap.tap_reset()?;
        let params = std::mem::take(&mut self.tap.state_mut().chain_params);
        let result = self.tap.write_dr(&[0; 8], 64);
        self.tap.state_mut().chain_params = params;
        let bits = result?;
        Ok([bits[..32].load_le(), bits[32..].load_le()])
    }
    fn xtensa_id(&mut self, core: u8) -> Result<u32> {
        self.tap.select_target(core.into())?;
        let mut state = XtensaDebugInterfaceState::default();
        Ok(XtensaCommunicationInterface::new(&mut self.tap, &mut state).read_idcode()?)
    }
    pub(super) fn power_status(&mut self, core: u8) -> Result<PowerStatus> {
        self.tap.select_target(core.into())?;
        Ok(Xdm::power_status_once(&mut self.tap)?)
    }
    pub(super) fn power_control(&mut self, core: u8, control: PowerControl) -> Result<()> {
        self.tap.select_target(core.into())?;
        Xdm::power_control_once(&mut self.tap, control)?;
        Ok(())
    }
    pub fn nexus(&mut self, core: u8, reg: u8, data: Option<u32>) -> Result<u32> {
        self.tap.select_target(core.into())?;
        Ok(Xdm::nexus_once(&mut self.tap, reg, data)?)
    }
    pub fn riscv(intf: &Interface, trace: bool, target: Target) -> Result<Self> {
        let mut bus = Self::connect(intf, target.name())?;
        bus.initialize(trace)?;
        Ok(bus)
    }
    fn initialize(&mut self, trace: bool) -> Result<()> {
        self.tap.tap_reset()?;
        shift_dr(&mut self.tap, &[0; 4], 32, true)?;
        let bits = self.tap.read_register(0x10, 32)?;
        let id = bits[..32].load_le::<u32>();
        let dtm = Dtmcs(bits[32..].load_le());
        if trace {
            eprintln!("idcode={id:08x} dtmcs={:08x}", dtm.0);
        }
        ensure(
            id & 0x0fffffff == self.idcode
                && dtm.dmistat() == 0
                && dtm.version() == 1
                && (6..=14).contains(&dtm.abits()),
            "unconfirmed RISC-V TAP",
        )?;
        self.idcode = id;
        self.abits = dtm.abits();
        Ok(())
    }
    pub(super) fn read_dm<R: MemoryMappedRegister<u32>>(&mut self) -> Result<R> {
        let op = DmiOperation::Read {
            address: R::ADDRESS_OFFSET,
        };
        Ok(JtagDtm::access_once(&mut self.tap, self.abits, op)?.into())
    }
    pub(super) fn write_dm<R: MemoryMappedRegister<u32>>(&mut self, reg: R) -> Result<()> {
        let op = DmiOperation::Write {
            address: R::ADDRESS_OFFSET,
            value: reg.into(),
        };
        JtagDtm::access_once(&mut self.tap, self.abits, op)?;
        Ok(())
    }
    pub fn batch_supported(&self) -> bool {
        self.abits == 7
    }
    pub fn ram_batch(&mut self, compact: bool) -> Result<Vec<u8>> {
        ensure(self.batch_supported(), "unexpected DMI width")?;
        let command = DmiOperation::Read {
            address: Sbdata0::ADDRESS_OFFSET,
        };
        JtagDtm::queue_request(&mut self.tap, self.abits, command)?;
        for _ in 0..7 {
            shift_dr(&mut self.tap, &command.to_byte_batch(), 41, true)?;
        }
        shift_dr(&mut self.tap, &DmiOperation::NoOp.to_byte_batch(), 41, true)?;
        Ok(self.tap.transport_mut().packet(compact))
    }
    pub fn read_eight(&mut self, packet: &[u8]) -> Result<[u32; 8]> {
        decode_words(&self.tap.transport_mut().exchange(packet.to_vec(), 41)?)
    }
    pub fn sample(&mut self) -> Result<[u32; 4]> {
        ensure(self.batch_supported(), "unexpected DMI width")?;
        let mut values = [0; 4];
        for (pair, chunk) in values.as_chunks_mut::<2>().0.iter_mut().enumerate() {
            let packet = self.pair_scan(pair)?;
            let words = self.read_eight(&packet)?;
            chunk.copy_from_slice(&pair_values(words)?);
        }
        Ok(values)
    }
    fn pair_scan(&mut self, pair: usize) -> Result<Vec<u8>> {
        for value in [[0x4080cdf8, 0x4080cdfc], [0x4080ce00, 0x4080ce80]][pair] {
            for op in [
                DmiOperation::Write {
                    address: Sbcs::ADDRESS_OFFSET,
                    value: super::riscv::READ_WORD,
                },
                DmiOperation::Write {
                    address: Sbaddress0::ADDRESS_OFFSET,
                    value,
                },
                DmiOperation::Read {
                    address: Sbcs::ADDRESS_OFFSET,
                },
                DmiOperation::Read {
                    address: Sbdata0::ADDRESS_OFFSET,
                },
            ] {
                JtagDtm::queue_request(&mut self.tap, self.abits, op)?;
                shift_dr(&mut self.tap, &DmiOperation::NoOp.to_byte_batch(), 41, true)?;
            }
        }
        Ok(self.tap.transport_mut().packet(true))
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
        for status in 1..=3u8 {
            let mut bad = v;
            bad.view_bits_mut::<Lsb0>()[41 * i..][..2].store_le(status);
            assert!(decode_words(&bad).is_err());
        }
    }
    assert!(decode_words(&v[..40]).is_err());
}
fn decode_words(bytes: &[u8]) -> Result<[u32; 8]> {
    if bytes.len() != 41 {
        return Err("short DMI batch".into());
    }
    let mut data = [0; 8];
    for (out, bits) in data
        .iter_mut()
        .zip(bytes.view_bits::<Lsb0>().chunks_exact(41))
    {
        *out = JtagDtm::transform_dmi_result(bits)?;
    }
    Ok(data)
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

fn pair_values(words: [u32; 8]) -> Result<[u32; 2]> {
    if (words[2] | words[6]) & super::riscv::SBA_BUSY_OR_ERROR != 0 {
        return Err("SBA pair status".into());
    }
    Ok([words[3], words[7]])
}

pub fn inspect(intf: &nusb::Interface, target: &str) -> Result<Value> {
    let mut bus = Link::connect(intf, target)?;
    let ids = bus.chain()?;
    eprintln!("JTAG chain {ids:08x?}");
    let mut cores = Vec::new();
    match target {
        "esp32s3" if ids == [bus.idcode; 2] => {
            for core in 0..2 {
                let id = bus.xtensa_id(core)?;
                ensure(id == ids[core as usize], "incorrect TAP selection")?;
                let power = bus.power_status(core)?.0;
                cores.push(json!({"core":core,"idcode":id,"power":power}));
            }
        }
        "esp32c3" if ids == [bus.idcode, 0] => cores.push(json!({"core":0,"idcode":ids[0]})),
        _ => return Err("unexpected ESP TAP chain".into()),
    }
    ensure(bus.chain()? == ids, "TAP chain changed")?;
    Ok(json!({"target":target,"cores":cores}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use probe_rs::architecture::riscv::{Dmcontrol, Dmstatus};
    use std::sync::{Arc, Mutex};

    #[derive(PartialEq, Debug)]
    struct Shift {
        ir: bool,
        width: u32,
        tdi: u64,
        capture: u64,
    }

    fn shifts(packet: &[u8]) -> Vec<Shift> {
        let mut state = 1;
        let mut shifts = Vec::new();
        let mut shift = Shift {
            ir: false,
            width: 0,
            tdi: 0,
            capture: 0,
        };
        for n in expanded(packet) {
            let tms = (n >> 1) & 1;
            if state == 4 || state == 11 {
                shift.ir = state == 11;
                shift.tdi |= u64::from(n & 1) << shift.width;
                shift.capture |= u64::from(n >> 2) << shift.width;
                shift.width += 1;
                if tms != 0 {
                    shifts.push(shift);
                    shift = Shift {
                        ir: false,
                        width: 0,
                        tdi: 0,
                        capture: 0,
                    };
                }
            } else {
                assert_eq!(n & 4, 0)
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
            ][state][tms as usize];
        }
        assert_eq!(state, 1);
        shifts
    }
    fn link(name: &str, replies: Vec<Vec<u8>>) -> (Link, Arc<Mutex<Vec<Vec<u8>>>>) {
        let mut replies = replies.into_iter();
        let packets = Arc::new(Mutex::new(Vec::new()));
        let seen = packets.clone();
        let bus = Link::new(
            name,
            Box::new(move |packet, _| {
                seen.lock().unwrap().push(packet);
                Ok(replies.next().expect("unexpected USB transaction"))
            }),
        )
        .unwrap();
        (bus, packets)
    }
    fn init(id: u32, dtm: u32) -> Vec<u8> {
        [id.to_le_bytes(), dtm.to_le_bytes()].concat()
    }

    #[test]
    fn binding_and_drop_never_clock_reset_or_flush_a_pending_scan() {
        let (mut bus, packets) = link("esp32s3", vec![]);
        assert!(bus.tap.target_reset_assert().is_err());
        assert!(bus.tap.target_reset_deassert().is_err());
        assert!(bus.tap.set_speed(1).is_err());
        assert!(bus.nexus(0, 0x80, None).is_err());
        assert!(bus.write_dm(Dmcontrol::from(1)).is_err());
        bus.tap.tap_reset().unwrap();
        drop(bus);
        assert!(packets.lock().unwrap().is_empty());
    }

    #[test]
    fn one_usb_packet_per_dmi_and_no_implicit_reset() {
        for (name, id) in [("esp32c3", 0x5c25), ("esp32c6", 0xdc25)] {
            let (mut bus, packets) = link(
                name,
                vec![init(id, 0x71), vec![4, 0, 0, 0, 0, 0], vec![0; 6]],
            );
            bus.initialize(false).unwrap();
            assert_eq!(u32::from(bus.read_dm::<Dmstatus>().unwrap()), 1);
            bus.write_dm(Dmcontrol::from(1)).unwrap();
            assert!(bus.tap.target_reset().is_err());
            assert!(
                bus.tap
                    .select_protocol(probe_rs::probe::WireProtocol::Swd)
                    .is_err()
            );
            let calls = packets.lock().unwrap();
            assert_eq!(calls.len(), 3);
            for (packet, data) in calls[1..].iter().zip([(0x11 << 34) | 1, (0x10 << 34) | 6]) {
                let ops = shifts(packet);
                assert_eq!(
                    ops,
                    [
                        Shift {
                            ir: true,
                            width: 5,
                            tdi: 17,
                            capture: 0
                        },
                        Shift {
                            ir: false,
                            width: 41,
                            tdi: data,
                            capture: 0
                        },
                        Shift {
                            ir: false,
                            width: 41,
                            tdi: 0,
                            capture: (1 << 41) - 1
                        },
                    ]
                );
            }
        }
    }

    #[test]
    fn wrong_chip_or_dtm_stops_before_dmcontrol() {
        for reply in [
            init(0x5c25, 0x71),
            init(0xdc25, 0xc71),
            init(0xdc25, 1),
            vec![0; 7],
        ] {
            let (mut bus, packets) = link("esp32c6", vec![reply]);
            assert!(bus.initialize(false).is_err());
            assert_eq!(packets.lock().unwrap().len(), 1);
        }
    }
    #[test]
    fn dmi_errors_or_short_ack_never_repeat() {
        for reply in [vec![1; 6], vec![2; 6], vec![3; 6], vec![0; 5]] {
            let (mut bus, packets) = link("esp32c6", vec![init(0xdc25, 0x71), reply]);
            bus.initialize(false).unwrap();
            assert!(bus.write_dm(Dmcontrol::from(1)).is_err());
            assert_eq!(packets.lock().unwrap().len(), 2);
        }
    }
    #[test]
    fn packed_reads_preserve_clocks_and_bound_usb_packets() {
        let (mut bus, _) = link("esp32c6", vec![init(0xdc25, 0x71)]);
        bus.initialize(false).unwrap();
        let raw = bus.ram_batch(false).unwrap();
        let compact = bus.ram_batch(true).unwrap();
        assert_eq!(expanded(&raw), expanded(&compact));
        assert!(compact.len() <= 128);
        let scans = shifts(&compact);
        assert_eq!(scans.len(), 10);
        assert!(scans[1..9].iter().all(|s| s.tdi == (0x3c << 34) | 1));
        for (pair, addresses) in [[0x4080cdf8u64, 0x4080cdfc], [0x4080ce00, 0x4080ce80]]
            .into_iter()
            .enumerate()
        {
            let packet = bus.pair_scan(pair).unwrap();
            assert!(packet.len() <= 256);
            let scans = shifts(&packet);
            let ops: Vec<_> = scans
                .iter()
                .filter(|s| !s.ir && s.capture == 0)
                .map(|s| s.tdi)
                .collect();
            let expected: Vec<_> = addresses
                .into_iter()
                .flat_map(|addr| {
                    [
                        (0x38 << 34) | (0x140000 << 2) | 2,
                        (0x39 << 34) | (addr << 2) | 2,
                        (0x38 << 34) | 1,
                        (0x3c << 34) | 1,
                    ]
                })
                .collect();
            assert_eq!(ops, expected);
        }
        let mut responses = [0; 8];
        responses[3] = 1234;
        responses[7] = 4321;
        assert_eq!(pair_values(responses).unwrap(), [1234, 4321]);
        for i in [2, 6] {
            let mut bad = responses;
            bad[i] = 1 << 21;
            assert!(pair_values(bad).is_err());
        }
    }
    #[test]
    fn nexus_routes_bypass_and_captures_only_selected_core() {
        for (core, ir) in [(0, 0x3fc), (1, 0x39f)] {
            let (mut bus, packets) = link("esp32s3", vec![vec![0, 0xd7, 0x81, 0x0b, 0xa5]]);
            assert_eq!(bus.nexus(core, 0x44, None).unwrap(), 0xa50b81d7);
            assert!(bus.nexus(2, 0x44, None).is_err());
            let p = packets.lock().unwrap();
            assert_eq!(p.len(), 1);
            let ops = shifts(&p[0]);
            assert_eq!(
                ops,
                [
                    Shift {
                        ir: true,
                        width: 10,
                        tdi: ir,
                        capture: 0
                    },
                    Shift {
                        ir: false,
                        width: 9,
                        tdi: 0x88 << core,
                        capture: 0xff << core
                    },
                    Shift {
                        ir: false,
                        width: 33,
                        tdi: 0,
                        capture: 0xffffffff << core
                    },
                ]
            );
        }
    }
    #[test]
    fn nexus_errors_never_replay_instructions() {
        for reply in [vec![1; 5], vec![2; 5], vec![3; 5], vec![0; 4]] {
            let (mut bus, packets) = link("esp32s3", vec![reply]);
            assert!(bus.nexus(1, 0x47, Some(0xf1e000)).is_err());
            assert_eq!(packets.lock().unwrap().len(), 1);
        }
    }
    #[test]
    fn xtensa_inspection_reads_both_idcodes_without_control_writes() {
        let id = 0x120034e5u32.to_le_bytes().to_vec();
        let (mut bus, packets) = link(
            "esp32s3",
            vec![[id.clone(), id.clone()].concat(), id.clone(), id],
        );
        assert_eq!(bus.chain().unwrap(), [0x120034e5; 2]);
        for core in [0, 1] {
            assert_eq!(bus.xtensa_id(core).unwrap(), bus.idcode);
        }
        let calls = packets.lock().unwrap();
        assert_eq!(calls.len(), 3);
        for (packet, ir) in calls[1..].iter().zip([0x3fe, 0x3df]) {
            let ops = shifts(packet);
            assert_eq!(ops.len(), 2);
            assert_eq!(ops[0].tdi, ir);
            assert_eq!(ops[1].tdi, 0);
        }
    }
}
