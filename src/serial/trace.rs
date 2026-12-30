// SPDX-License-Identifier: GPL-3.0-or-later
//! Per-connection timing. Only a serial task can enter a capture scope.
mod stream;
mod tcp;
use serde::Serialize;
use serde_json::Value;
use std::{
    cell::RefCell,
    collections::VecDeque,
    future::Future,
    io,
    os::{
        fd::{AsFd, OwnedFd},
        unix::fs::OpenOptionsExt,
    },
    path::PathBuf,
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, Instant},
};
pub(crate) use stream::{local, receive, send};
use tokio::{
    net::TcpStream,
    sync::{Semaphore, SemaphorePermit},
};
use uuid::Uuid;

const REPORT_LIMIT: usize = 32;
const INTERVAL_MS: u64 = 10;
const STALL_US: u64 = 40_000;
const BEFORE: usize = 32;
const AFTER: usize = 24;
const WINDOWS: usize = 4;
const HISTORY: usize = 128;

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Direction {
    Rx,
    Tx,
}
use Direction::*;

#[derive(Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Stage {
    SerialReady,
    SerialRead,
    FixtureEcho,
    WriteReady,
    WriteBuilt,
    LocalRead,
    NetworkRead,
    NetworkWrite,
    NetworkWritten,
    NetworkPartial,
    NetworkError,
    DataReady,
    SerialWrite,
    SerialPartial,
    SerialWritten,
    TtyClosing,
    TtyCloseFailed,
    LeaseReleased,
    WriteError,
    LocalWrite,
    LocalWritten,
    LocalPartial,
    LocalDeliveryIncomplete,
    Ack,
    AckFrame,
    DataFrame,
    WriteFrame,
    Frame,
    Closed,
    #[cfg(feature = "quic")]
    CloseAcknowledged,
    #[cfg(feature = "quic")]
    CloseUnconfirmed,
    Ping,
    Pong,
    Purge,
    Control,
    Configure,
    Retransmit,
    ReceptionGap,
    DeliveryUnknown,
}
use Stage::*;

#[derive(Default, Serialize)]
struct Flow {
    events: u64,
    accepted_bytes: u64,
    bytes: u64,
    min_bytes: Option<usize>,
    max_bytes: usize,
    max_gap_us: u64,
    max_write_us: u64,
    partial_writes: u64,
    resumed_after_gap: u64,
    local_reads: u64,
    local_read_bytes: u64,
    max_local_read_bytes: usize,
    network_reads: u64,
    network_read_bytes: u64,
    max_network_read_bytes: usize,
    max_network_gap_us: u64,
    network_write_bytes: u64,
    max_network_write_us: u64,
    network_partial_writes: u64,
    #[serde(skip)]
    last: Option<u64>,
    #[serde(skip)]
    last_read: Option<u64>,
    #[serde(skip)]
    write_started_us: u64,
}

#[derive(Clone, Serialize)]
struct Point {
    us: u64,
    direction: Direction,
    stage: Stage,
    offset: u64,
    accepted: u64,
    len: usize,
    wait_us: u64,
    id: Option<u64>,
}

#[derive(Serialize)]
struct Window {
    trigger_us: u64,
    events: Vec<Point>,
    tcp: Vec<tcp::Sample>,
    #[serde(skip)]
    remaining: usize,
}

#[derive(Default, Serialize)]
pub(crate) struct Setup {
    pub inventory_us: u64,
    pub handshake_us: u64,
    pub ready_us: u64,
}

#[derive(Default, Serialize)]
struct QuicSample {
    rtt_us: u64,
    lost_packets: u64,
    sent_packets: u64,
}

#[derive(Default, Serialize)]
struct Report {
    transport: &'static str,
    requested: Option<&'static str>,
    fallback: Option<&'static str>,
    setup: Option<Setup>,
    quic: Option<QuicSample>,
    platform: &'static str,
    sample_period_ms: u64,
    max_sample_gap_us: u64,
    tcp_peaks: tcp::Peaks,
    stall_threshold_us: u64,
    side: &'static str,
    connection: Option<Uuid>,
    generation: u64,
    duration_us: u64,
    rx: Flow,
    tx: Flow,
    max_pending: usize,
    max_buffered_bytes: usize,
    max_queued_parts: usize,
    max_ack_us: u64,
    acks: u64,
    reception_gaps: u64,
    outcome: &'static str,
    recent: VecDeque<Point>,
    tcp: VecDeque<tcp::Sample>,
    windows: VecDeque<Window>,
}

struct Session {
    report: Report,
    start: Instant,
    socket: Option<OwnedFd>,
    #[cfg(feature = "quic")]
    quic: Option<quinn::Connection>,
    output: Option<(PathBuf, SemaphorePermit<'static>)>,
}

tokio::task_local! {
    static ACTIVE: RefCell<Box<Session>>;
}

pub(crate) struct Capture(Option<Box<Session>>);

fn directory() -> Option<PathBuf> {
    std::env::var_os("LABDOCK_SERIAL_TRACE")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
}

pub(crate) fn identify(request: &mut Value) {
    if directory().is_some() {
        request["trace_id"] = serde_json::json!(Uuid::new_v4());
    }
}

impl Capture {
    pub(crate) fn new(stream: &TcpStream, request: &Value, side: &'static str) -> Self {
        let mut capture = Self::begin(request, side);
        if let Some(s) = capture.0.as_mut() {
            s.socket = stream.as_fd().try_clone_to_owned().ok();
        }
        capture
    }

    #[cfg(feature = "quic")]
    pub(crate) fn quic(
        connection: &quinn::Connection,
        request: &Value,
        side: &'static str,
    ) -> Self {
        let mut capture = Self::begin(request, side);
        if let Some(s) = capture.0.as_mut() {
            s.quic = Some(connection.clone());
            s.report.transport = "quic";
        }
        capture
    }

    pub(crate) fn setup(
        &mut self,
        requested: &'static str,
        fallback: Option<&'static str>,
        setup: Setup,
    ) {
        if let Some(s) = self.0.as_mut() {
            s.report.requested = Some(requested);
            s.report.fallback = fallback;
            s.report.setup = Some(setup);
        }
    }

    fn begin(request: &Value, side: &'static str) -> Self {
        static GENERATION: AtomicU64 = AtomicU64::new(1);
        static SLOTS: Semaphore = Semaphore::const_new(REPORT_LIMIT);
        if request["op"] != "serial" {
            return Self(None);
        }
        let Some(dir) = directory() else {
            return Self(None);
        };
        let Ok(permit) = SLOTS.try_acquire() else {
            return Self(None);
        };
        let report = Report {
            transport: "tcp",
            platform: std::env::consts::OS,
            sample_period_ms: INTERVAL_MS,
            stall_threshold_us: STALL_US,
            side,
            generation: GENERATION.fetch_add(1, Ordering::Relaxed),
            connection: request["trace_id"]
                .as_str()
                .and_then(|s| Uuid::try_parse(s).ok())
                .filter(|id| {
                    id.get_version_num() == 4 && id.get_variant() == uuid::Variant::RFC4122
                }),
            outcome: "disconnected",
            ..Report::default()
        };
        Self(Some(Box::new(Session {
            report,
            output: Some((dir, permit)),
            socket: None,
            #[cfg(feature = "quic")]
            quic: None,
            start: Instant::now(),
        })))
    }

    pub(crate) async fn run<F: Future>(self, task: F) -> F::Output {
        let Some(session) = self.0 else {
            return task.await;
        };
        ACTIVE
            .scope(RefCell::new(session), async {
                update(Session::sample);
                let period = Duration::from_millis(INTERVAL_MS);
                let mut timer =
                    tokio::time::interval_at(tokio::time::Instant::now() + period, period);
                timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                tokio::pin!(task);
                loop {
                    tokio::select! {
                        result = &mut task => break result,
                        _ = timer.tick() => { update(Session::sample); }
                    }
                }
            })
            .await
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        let Some((dir, permit)) = self.output.take() else {
            return;
        };
        self.sample();
        let mut report = std::mem::take(&mut self.report);
        report.duration_us = self.start.elapsed().as_micros() as u64;
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            for slot in 0..REPORT_LIMIT {
                let path = dir.join(format!("{}-{slot}.json", report.side));
                match std::fs::OpenOptions::new()
                    .create_new(true)
                    .write(true)
                    .mode(0o600)
                    .open(path)
                {
                    Ok(mut file) => {
                        if let Ok(bytes) = serde_json::to_vec(&report) {
                            let _ = std::io::Write::write_all(&mut file, &bytes);
                        }
                        break;
                    }
                    Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                    Err(_) => break,
                }
            }
        });
    }
}

fn push_bounded<T>(items: &mut VecDeque<T>, item: T, limit: usize) {
    if items.len() == limit {
        items.pop_front();
    }
    items.push_back(item);
}

fn update<T>(f: impl FnOnce(&mut Session) -> T) -> Option<T> {
    ACTIVE.try_with(|cell| f(&mut cell.borrow_mut())).ok()
}

impl Session {
    fn network_direction(&self, writing: bool) -> Direction {
        if (self.report.side == "server") == writing {
            Rx
        } else {
            Tx
        }
    }

    fn sample(&mut self) {
        let us = self.start.elapsed().as_micros() as u64;
        #[cfg(feature = "quic")]
        if let Some(c) = &self.quic {
            let stats = c.stats().path;
            self.report.quic = Some(QuicSample {
                rtt_us: c.rtt().as_micros() as u64,
                lost_packets: stats.lost_packets,
                sent_packets: stats.sent_packets,
            });
            return;
        }
        let sample = tcp::sample(self.socket.as_ref(), us);
        let r = &mut self.report;
        if let Some(prev) = r.tcp.back() {
            r.max_sample_gap_us = r.max_sample_gap_us.max(us - prev.us);
        }
        if let Some(window) = r.windows.back_mut()
            && window.tcp.len() < 160
            && us - window.trigger_us <= 300_000
        {
            window.tcp.push(sample.clone());
        }
        let retransmit = r.tcp_peaks.observe(&sample);
        push_bounded(&mut r.tcp, sample, HISTORY);
        if retransmit {
            self.record(self.network_direction(true), Retransmit, 0, None, 0);
        }
    }

    fn record(
        &mut self,
        direction: Direction,
        stage: Stage,
        len: usize,
        id: Option<u64>,
        mut wait_us: u64,
    ) {
        let us = self.start.elapsed().as_micros() as u64;
        let r = &mut self.report;
        let flow = match direction {
            Rx => &mut r.rx,
            Tx => &mut r.tx,
        };
        match stage {
            FixtureEcho | SerialRead | DataReady | WriteReady | WriteBuilt => {
                flow.events += 1;
                flow.bytes += len as u64;
                flow.min_bytes = Some(flow.min_bytes.map_or(len, |v| v.min(len)));
                flow.max_bytes = flow.max_bytes.max(len);
                if let Some(last) = flow.last.replace(us) {
                    wait_us = us - last;
                    flow.max_gap_us = flow.max_gap_us.max(wait_us);
                    if wait_us >= STALL_US {
                        flow.resumed_after_gap += 1;
                    }
                }
            }
            LocalRead => {
                flow.local_reads += 1;
                flow.local_read_bytes += len as u64;
                flow.max_local_read_bytes = flow.max_local_read_bytes.max(len);
            }
            NetworkRead => {
                flow.network_reads += 1;
                flow.network_read_bytes += len as u64;
                flow.max_network_read_bytes = flow.max_network_read_bytes.max(len);
                if let Some(last) = flow.last_read.replace(us) {
                    wait_us = us - last;
                    flow.max_network_gap_us = flow.max_network_gap_us.max(wait_us);
                }
            }
            NetworkWrite | LocalWrite | SerialWrite => flow.write_started_us = us,
            NetworkWritten | NetworkError => {
                wait_us = us - flow.write_started_us;
                flow.max_network_write_us = flow.max_network_write_us.max(wait_us);
            }
            LocalWritten | SerialWritten | WriteError => {
                wait_us = us - flow.write_started_us;
                flow.max_write_us = flow.max_write_us.max(wait_us);
            }
            NetworkPartial => flow.network_partial_writes += 1,
            SerialPartial | LocalPartial => flow.partial_writes += 1,
            Ack => {
                r.acks += 1;
                r.max_ack_us = r.max_ack_us.max(wait_us);
            }
            ReceptionGap => {
                r.reception_gaps += 1;
                r.outcome = "gap";
            }
            DeliveryUnknown => r.outcome = "delivery_unknown",
            LocalDeliveryIncomplete => r.outcome = "local_delivery_incomplete",
            TtyCloseFailed => r.outcome = "tty_close_failed",
            Closed => r.outcome = "closed",
            #[cfg(feature = "quic")]
            CloseUnconfirmed if r.outcome == "closed" => r.outcome = "close_unconfirmed",
            _ => {}
        }
        let point = Point {
            us,
            direction,
            stage,
            offset: flow.bytes,
            accepted: flow.accepted_bytes,
            len,
            id,
            wait_us,
        };
        if (wait_us >= STALL_US || matches!(stage, ReceptionGap | Retransmit))
            && r.windows
                .back()
                .is_none_or(|w| us - w.trigger_us >= STALL_US)
        {
            push_bounded(
                &mut r.windows,
                Window {
                    trigger_us: us,
                    events: r.recent.iter().rev().take(BEFORE).rev().cloned().collect(),
                    tcp: r.tcp.iter().cloned().collect(),
                    remaining: AFTER,
                },
                WINDOWS,
            );
        }
        if let Some(w) = r.windows.back_mut()
            && w.remaining > 0
        {
            w.events.push(point.clone());
            w.remaining -= 1;
        }
        push_bounded(&mut r.recent, point, HISTORY);
    }
}

pub(crate) fn mark(direction: Direction, stage: Stage, len: usize, id: Option<u64>) {
    update(|s| s.record(direction, stage, len, id, 0));
}

pub(crate) fn queue(pending: usize, buffered: usize, parts: usize) {
    update(|s| {
        let r = &mut s.report;
        r.max_pending = r.max_pending.max(pending);
        r.max_buffered_bytes = r.max_buffered_bytes.max(buffered);
        r.max_queued_parts = r.max_queued_parts.max(parts);
    });
}

pub(super) fn progress(
    direction: Direction,
    stage: Stage,
    n: usize,
    requested: usize,
    id: Option<u64>,
) {
    update(|s| {
        let flow = match direction {
            Rx => &mut s.report.rx,
            Tx => &mut s.report.tx,
        };
        if stage == NetworkPartial {
            flow.network_write_bytes += n as u64;
        } else {
            flow.accepted_bytes += n as u64;
        }
        if n < requested {
            s.record(direction, stage, n, id, 0);
        }
    });
}

pub(crate) fn ack(id: u64, sent: tokio::time::Instant) {
    update(|s| s.record(Tx, Ack, 0, Some(id), sent.elapsed().as_micros() as u64));
}

#[cfg(test)]
mod tests;
