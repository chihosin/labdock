use crate::Result;
use crate::cdc::Port;
use std::io;
use std::time::{Duration, Instant};
impl Port<'_> {
    pub fn echo(&mut self, blocks: &[u8]) -> Result<()> {
        let mut samples = vec![];
        for b in blocks.as_chunks::<64>().0 {
            let seq = u32::from_le_bytes(b[4..8].try_into()?);
            let start = Instant::now();
            self.send(b)?;
            for expected in b {
                if self.byte(start + Duration::from_secs(2))? != *expected {
                    return Err(format!("echo mismatch at sequence {seq}").into());
                }
            }
            samples.push(start.elapsed().as_nanos());
        }
        println!(
            "{}",
            serde_json::json!({"verified":blocks.len(),"ns":samples})
        );
        Ok(())
    }
}

impl Port<'_> {
    pub fn stream(&mut self, intf: &nusb::Interface, first: u32) -> Result<()> {
        use crate::riscv;
        use serde_json::json;
        let before = riscv::c6_session(intf, "observe", |_| Ok(()), None)?;
        if before["errors"] != 0 || before["count"] != first {
            return Err("unexpected stream baseline".into());
        }
        let (times, elapsed, ram) = std::thread::scope(|scope| -> Result<_> {
            let start = Instant::now();
            let mut times = vec![];
            let mut reader = None;
            while start.elapsed() < Duration::from_secs(60) {
                if reader.is_none() && start.elapsed() >= Duration::from_secs(10) {
                    reader = Some(scope.spawn(|| {
                        riscv::c6_session(intf, "ram", |_| Ok(()), None).map_err(|e| e.to_string())
                    }));
                }
                let seq = first + times.len() as u32;
                let data = crate::block(seq);
                let now = Instant::now();
                self.send(&data)?;
                for expected in data {
                    if self.byte(now + Duration::from_secs(2))? != expected {
                        return Err(format!("stream mismatch {seq}").into());
                    }
                }
                times.push(now.elapsed().as_nanos() as u64);
                if times.len() >= 120000 {
                    return Err("sample limit".into());
                }
            }
            let elapsed = start.elapsed().as_nanos();
            let ram = reader
                .ok_or("RAM window missing")?
                .join()
                .map_err(|_| "worker panic")??;
            Ok((times, elapsed, ram))
        })?;
        let after = riscv::c6_session(intf, "observe", |_| Ok(()), None)?;
        if after["count"] != first as usize + times.len()
            || after["errors"] != 0
            || after["reset"] != before["reset"]
            || after["watch"] != before["watch"]
        {
            return Err("counter mismatch".into());
        }
        let mut usage: libc::rusage = unsafe { std::mem::zeroed() };
        if unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut usage) } < 0 {
            return Err(io::Error::last_os_error().into());
        }
        let us = |v: libc::timeval| v.tv_sec * 1000000 + v.tv_usec;
        println!(
            "{}",
            json!({"before":before,"after":after,"ram":ram,"ns":times,"elapsed_ns":elapsed,"cpu_us":us(usage.ru_utime)+us(usage.ru_stime),"rss_kib":usage.ru_maxrss})
        );
        Ok(())
    }
}
