use super::{SwdPacket, Transfer};
use probe_rs::{
    MemoryInterface,
    architecture::arm::{
        ArmError, DapAccess, DapProbe, FullyQualifiedApAddress, RegisterAddress,
        ap::{AccessPortType, ApAccess, ApRegAccess, ApRegister, CSW, DRW, IDR, TAR},
        dp::{DpAddress, DpRegister, DpRegisterAddress, SelectV1},
    },
};

const AP: FullyQualifiedApAddress = FullyQualifiedApAddress::v1_with_default_dp(0);
pub(super) struct Ap0;
impl AccessPortType for Ap0 {
    fn ap_address(&self) -> &FullyQualifiedApAddress {
        &AP
    }
}
impl ApRegAccess<IDR> for Ap0 {}
impl ApRegAccess<CSW> for Ap0 {}
impl ApRegAccess<TAR> for Ap0 {}
impl ApRegAccess<DRW> for Ap0 {}

pub(super) struct Memory<'a, 'b>(pub &'a mut Transfer<'b>);
type Access<T> = Result<T, ArmError>;

fn error(e: Box<dyn std::error::Error>) -> ArmError {
    ArmError::Other(e.to_string())
}

fn address(addr: u64, count: usize) -> Access<u32> {
    if !addr.is_multiple_of(4) || !matches!(count, 1 | 4) || addr > (1u64 << 32) - count as u64 * 4
    {
        return Err(ArmError::Other("invalid AP0 word or RRAM line".into()));
    }
    Ok(addr as u32)
}

impl DapAccess for Memory<'_, '_> {
    fn read_raw_dp_register(&mut self, dp: DpAddress, addr: DpRegisterAddress) -> Access<u32> {
        if dp != DpAddress::Default
            || !matches!(addr, super::Ctrl::ADDRESS | super::TARGETID::ADDRESS)
        {
            return Err(ArmError::Other("unexpected DP".into()));
        }
        let mut bank = SelectV1(0);
        bank.set_dp_bank_sel(addr.bank.unwrap_or(0));
        self.read(bank, addr.into())
    }
    fn write_raw_dp_register(
        &mut self,
        dp: DpAddress,
        addr: DpRegisterAddress,
        value: u32,
    ) -> Access<()> {
        if dp != DpAddress::Default || !matches!(addr, super::Ctrl::ADDRESS | super::Abort::ADDRESS)
        {
            return Err(ArmError::Other("unexpected DP write".into()));
        }
        self.write(addr.into(), value)
    }
    fn read_raw_ap_register(&mut self, ap: &FullyQualifiedApAddress, addr: u64) -> Access<u32> {
        if *ap != AP
            || !matches!(
                addr,
                CSW::ADDRESS | TAR::ADDRESS | DRW::ADDRESS | IDR::ADDRESS
            )
        {
            return Err(ArmError::Other("unexpected AP".into()));
        }
        let mut bank = SelectV1(0);
        bank.set_ap_bank_sel((addr as u8) >> 4);
        self.read(bank, RegisterAddress::ApRegister(addr as u8))
    }
    fn write_raw_ap_register(
        &mut self,
        ap: &FullyQualifiedApAddress,
        addr: u64,
        value: u32,
    ) -> Access<()> {
        if *ap != AP || !matches!(addr, CSW::ADDRESS | TAR::ADDRESS | DRW::ADDRESS) {
            return Err(ArmError::Other("unexpected AP write".into()));
        }
        self.write(RegisterAddress::ApRegister(addr as u8), value)
    }
    fn try_dap_probe(&self) -> Option<&dyn DapProbe> {
        None
    }
    fn try_dap_probe_mut(&mut self) -> Option<&mut dyn DapProbe> {
        None
    }
}

impl Memory<'_, '_> {
    fn write(&mut self, reg: RegisterAddress, value: u32) -> Access<()> {
        SwdPacket(&mut *self.0)
            .transfer(&[(reg, Some(value))], &mut [])
            .map_err(error)
    }

    // Reads of TARGETID and IDR must restore SELECT even if the selection reply was lost.
    fn read(&mut self, bank: SelectV1, reg: RegisterAddress) -> Access<u32> {
        let read = |bus: &mut Self| {
            let mut word = [0];
            SwdPacket(&mut *bus.0)
                .transfer(&[(reg, None)], &mut word)
                .map_err(error)?;
            Ok(word[0])
        };
        if bank == SelectV1(0) {
            return read(self);
        }
        let select = SelectV1::ADDRESS.into();
        let result = self.write(select, bank.into()).and_then(|_| read(self));
        self.write(select, 0)
            .map_err(|_| ArmError::Other("unknown DP bank, reconcile".into()))?;
        result
    }
    pub(super) fn set_verified<R: ApRegister + Copy>(&mut self, reg: R) -> Access<()>
    where
        Ap0: ApRegAccess<R>,
    {
        self.write_ap_register(&Ap0, reg)?;
        let actual: u32 = self.read_ap_register::<_, R>(&Ap0)?.into();
        let value: u32 = reg.into();
        if actual != value {
            return Err(ArmError::Other(format!(
                "AP0 {} mismatch {actual:#x}, expected {value:#x}",
                R::NAME
            )));
        }
        Ok(())
    }
    // Explicit TAR per word keeps AP0 increment disabled, including at bank boundaries.
    fn line(start: u32, data: Option<&[u32]>) -> [(RegisterAddress, Option<u32>); 8] {
        let tar = RegisterAddress::ApRegister(TAR::ADDRESS as u8);
        let drw = RegisterAddress::ApRegister(DRW::ADDRESS as u8);
        std::array::from_fn(|i| {
            if i % 2 == 0 {
                (tar, Some(start + (i as u32 / 2) * 4))
            } else {
                (drw, data.map(|words| words[i / 2]))
            }
        })
    }
}

impl MemoryInterface<ArmError> for Memory<'_, '_> {
    fn read_32(&mut self, addr: u64, data: &mut [u32]) -> Access<()> {
        let start = address(addr, data.len())?;
        if let [value] = data {
            self.set_verified(TAR::from_raw(start))?;
            *value = self.read_ap_register::<_, DRW>(&Ap0)?.data();
        } else {
            SwdPacket(&mut *self.0)
                .transfer(&Self::line(start, None), data)
                .map_err(error)?;
        }
        Ok(())
    }
    fn write_32(&mut self, addr: u64, data: &[u32]) -> Access<()> {
        let start = address(addr, data.len())?;
        if let [value] = data {
            self.set_verified(TAR::from_raw(start))?;
            self.write_ap_register(&Ap0, DRW::from_raw(*value))?;
        } else {
            SwdPacket(&mut *self.0)
                .transfer(&Self::line(start, Some(data)), &mut [])
                .map_err(error)?;
        }
        Ok(())
    }
    fn supports_native_64bit_access(&mut self) -> bool {
        false
    }
    fn supports_8bit_transfers(&self) -> Access<bool> {
        Ok(false)
    }
    fn flush(&mut self) -> Access<()> {
        Ok(())
    }
    fn read_64(&mut self, _: u64, _: &mut [u64]) -> Access<()> {
        Err(ArmError::UnsupportedTransferWidth(64))
    }
    fn read_16(&mut self, _: u64, _: &mut [u16]) -> Access<()> {
        Err(ArmError::UnsupportedTransferWidth(16))
    }
    fn read_8(&mut self, _: u64, _: &mut [u8]) -> Access<()> {
        Err(ArmError::UnsupportedTransferWidth(8))
    }
    fn write_64(&mut self, _: u64, _: &[u64]) -> Access<()> {
        Err(ArmError::UnsupportedTransferWidth(64))
    }
    fn write_16(&mut self, _: u64, _: &[u16]) -> Access<()> {
        Err(ArmError::UnsupportedTransferWidth(16))
    }
    fn write_8(&mut self, _: u64, _: &[u8]) -> Access<()> {
        Err(ArmError::UnsupportedTransferWidth(8))
    }
}

pub(super) fn line(bus: &mut Transfer<'_>, addr: u32) -> crate::Result<[u8; 16]> {
    let mut words = [0; 4];
    Memory(bus).read_32(addr.into(), &mut words)?;
    Ok(words.map(u32::to_le_bytes).as_flattened().try_into()?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use probe_rs::architecture::arm::dp::{Ctrl, DpAccess, TARGETID};

    #[test]
    fn malformed_or_partial_read_never_publishes_a_prefix() {
        for (header, len) in [
            ([5, 8, 1], 18),
            ([5, 7, 1], 19),
            ([5, 9, 1], 19),
            ([5, 8, 0x81], 19),
            ([6, 8, 1], 19),
        ] {
            let mut calls = 0;
            let mut words = [u32::MAX; 4];
            let result = Memory(&mut |_| {
                calls += 1;
                let mut reply = vec![0; len];
                reply[..3].copy_from_slice(&header);
                Ok(reply)
            })
            .read_32(0x20000000, &mut words);
            assert!(result.is_err());
            assert_eq!(calls, 1);
            assert_eq!(words, [u32::MAX; 4]);
        }
    }

    #[test]
    fn invalid_packet_size_stops_before_exchange() {
        let mut packet =
            SwdPacket(|_: &[u8]| -> crate::Result<Vec<u8>> { panic!("unexpected transfer") });
        let tar = RegisterAddress::ApRegister(TAR::ADDRESS as u8);
        assert!(packet.transfer(&[(tar, Some(0)); 13], &mut []).is_err());
        assert!(packet.transfer(&[(tar, None); 16], &mut [0; 16]).is_err());
        assert!(packet.transfer(&[(tar, None)], &mut []).is_err());
    }

    #[test]
    fn reject_unbound_ports_and_aliases_before_io() {
        let mut bus = Memory(&mut |_| panic!("unexpected transfer"));
        let other = FullyQualifiedApAddress::v1_with_default_dp(1);
        let dp = DpAddress::Multidrop(0);
        assert!(bus.read_dp_register::<Ctrl>(dp).is_err());
        assert!(bus.write_dp_register(dp, Ctrl(0)).is_err());
        assert!(
            bus.write_dp_register(DpAddress::Default, TARGETID(0))
                .is_err()
        );
        assert!(bus.read_raw_ap_register(&other, DRW::ADDRESS).is_err());
        assert!(bus.write_raw_ap_register(&other, TAR::ADDRESS, 0).is_err());
        assert!(bus.read_raw_ap_register(&AP, DRW::ADDRESS + 0x100).is_err());
        assert!(bus.write_raw_ap_register(&AP, IDR::ADDRESS, 0).is_err());
    }

    #[test]
    fn lost_select_or_read_restores_the_bank_once() {
        for (bank, reg) in [(2, 6), (0xf0, 15)] {
            for fail in 0..3 {
                let mut sent = Vec::new();
                let mut wire = |cmd: &[u8]| -> crate::Result<Vec<u8>> {
                    sent.push(cmd.to_vec());
                    if sent.len() == fail + 1 {
                        return Err("lost reply".into());
                    }
                    Ok(vec![5, 1, 1, 0, 0, 0, 0])
                };
                let mut bus = Memory(&mut wire);
                if bank == 2 {
                    assert!(
                        bus.read_dp_register::<TARGETID>(DpAddress::Default)
                            .is_err()
                    );
                } else {
                    assert!(bus.read_ap_register::<_, IDR>(&Ap0).is_err());
                }
                let mut expected = vec![vec![5, 0, 1, 8, bank, 0, 0, 0]];
                if fail != 0 {
                    expected.push(vec![5, 0, 1, reg]);
                }
                expected.push(vec![5, 0, 1, 8, 0, 0, 0, 0]);
                assert_eq!(sent, expected);
            }
        }
    }
}
