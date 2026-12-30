// SPDX-License-Identifier: GPL-3.0-or-later
use serde::Serialize;
use std::os::fd::{AsRawFd, OwnedFd};

#[derive(Clone, Default, Serialize)]
pub(super) struct Sample {
    pub us: u64,
    rtt_us: Option<u64>,
    rto_us: Option<u64>,
    send_queue_bytes: Option<u32>,
    unacked_segments: Option<u32>,
    total_retrans_segments: Option<u32>,
    total_retrans_bytes: Option<u64>,
    consecutive_timeouts: Option<u8>,
    backoff: Option<u8>,
}

#[derive(Default, Serialize)]
pub(super) struct Peaks {
    send_queue_bytes: Option<u32>,
    unacked_segments: Option<u32>,
    consecutive_timeouts: Option<u8>,
    total_retrans_segments: Option<u32>,
    total_retrans_bytes: Option<u64>,
}

impl Peaks {
    pub fn observe(&mut self, s: &Sample) -> bool {
        let retransmit = self.total_retrans_segments.is_some()
            && s.total_retrans_segments > self.total_retrans_segments
            || self.total_retrans_bytes.is_some()
                && s.total_retrans_bytes > self.total_retrans_bytes;
        self.send_queue_bytes = self.send_queue_bytes.max(s.send_queue_bytes);
        self.unacked_segments = self.unacked_segments.max(s.unacked_segments);
        self.consecutive_timeouts = self.consecutive_timeouts.max(s.consecutive_timeouts);
        self.total_retrans_segments = self.total_retrans_segments.max(s.total_retrans_segments);
        self.total_retrans_bytes = self.total_retrans_bytes.max(s.total_retrans_bytes);
        retransmit
    }
}

#[cfg(target_os = "linux")]
type Info = libc::tcp_info;
// Darwin netinet/tcp.h packs the TFO flags into one u32. The pinned
// libc expands each bitfield, which moves all following counters.
#[cfg(target_os = "macos")]
#[repr(C)]
struct Info {
    _state_options_flags: [u32; 3],
    tcpi_rto: u32,
    _send: [u32; 4],
    tcpi_snd_sbbytes: u32,
    _window_rttcur: [u32; 2],
    tcpi_srtt: u32,
    _rttvar_tfo: [u32; 2],
    _tx_packets_bytes: [u64; 2],
    tcpi_txretransmitbytes: u64,
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn info(fd: &OwnedFd) -> Option<Info> {
    #[cfg(target_os = "linux")]
    let (option, needed) = (
        libc::TCP_INFO,
        std::mem::offset_of!(Info, tcpi_total_retrans) + 4,
    );
    #[cfg(target_os = "macos")]
    let (option, needed) = (
        libc::TCP_CONNECTION_INFO,
        std::mem::offset_of!(Info, tcpi_txretransmitbytes) + 8,
    );
    let mut value: Info = unsafe { std::mem::zeroed() };
    let mut len = size_of::<Info>() as libc::socklen_t;
    let rc = unsafe {
        libc::getsockopt(
            fd.as_raw_fd(),
            libc::IPPROTO_TCP,
            option,
            std::ptr::addr_of_mut!(value).cast(),
            &mut len,
        )
    };
    (rc == 0 && len as usize >= needed).then_some(value)
}

pub(super) fn sample(fd: Option<&OwnedFd>, us: u64) -> Sample {
    let mut s = Sample {
        us,
        ..Sample::default()
    };
    let Some(fd) = fd else { return s };
    #[cfg(target_os = "linux")]
    {
        let mut queued: libc::c_int = 0;
        if unsafe { libc::ioctl(fd.as_raw_fd(), libc::TIOCOUTQ, &mut queued) } == 0 {
            s.send_queue_bytes = queued.try_into().ok();
        }
        if let Some(v) = info(fd) {
            s.rtt_us = Some(v.tcpi_rtt.into());
            s.rto_us = Some(v.tcpi_rto.into());
            s.unacked_segments = Some(v.tcpi_unacked);
            s.total_retrans_segments = Some(v.tcpi_total_retrans);
            s.consecutive_timeouts = Some(v.tcpi_retransmits);
            s.backoff = Some(v.tcpi_backoff);
        }
    }
    #[cfg(target_os = "macos")]
    if let Some(v) = info(fd) {
        s.rtt_us = Some(u64::from(v.tcpi_srtt) * 1000);
        s.rto_us = Some(u64::from(v.tcpi_rto) * 1000);
        s.send_queue_bytes = Some(v.tcpi_snd_sbbytes);
        s.total_retrans_bytes = Some(v.tcpi_txretransmitbytes);
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn count_new_retransmits_without_treating_missing_samples_as_zero() {
        let mut peaks = Peaks::default();
        let mut sample = Sample {
            send_queue_bytes: Some(321),
            total_retrans_segments: Some(1),
            consecutive_timeouts: Some(1),
            ..Sample::default()
        };
        assert!(!peaks.observe(&sample));
        assert!(!peaks.observe(&Sample::default()));
        sample.send_queue_bytes = Some(0);
        sample.consecutive_timeouts = Some(0);
        assert!(!peaks.observe(&sample));
        sample.total_retrans_segments = Some(2);
        assert!(peaks.observe(&sample));
        assert!(!peaks.observe(&sample));
        assert_eq!(peaks.send_queue_bytes, Some(321));
        assert_eq!(peaks.consecutive_timeouts, Some(1));
        assert_eq!(peaks.total_retrans_segments, Some(2));
        assert_eq!(peaks.total_retrans_bytes, None);
        let mut mac = Peaks::default();
        sample.total_retrans_segments = None;
        sample.total_retrans_bytes = Some(0);
        assert!(!mac.observe(&sample));
        sample.total_retrans_bytes = Some(7);
        assert!(mac.observe(&sample));
    }
}
