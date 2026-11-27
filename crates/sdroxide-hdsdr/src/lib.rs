//! Native Xiegu G7250 client for the radio's network HDSDR mode.
//!
//! The wire protocol is small and recovered from the vendor ExtIO driver: UDP
//! discovery on port 50002, a REPORT naming the radio's I/Q endpoint, then a
//! 774-byte frame every 4 ms carrying 192 interleaved int16 I/Q pairs at
//! 48 kSps. sdroxide turns that into the usual wideband `Complex32` stream.

mod proto;

use std::net::{IpAddr, Ipv4Addr, SocketAddr, ToSocketAddrs, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crossbeam_channel::{Sender, unbounded};
use rtrb::{Consumer, Producer, RingBuffer};
use sdroxide_types::HdsdrConfig;

pub use proto::{IQ_COMPLEX_SAMPLES, IQ_PAYLOAD_LEN, SAMPLE_RATE_HZ};

const DISCOVERY_EVERY: Duration = Duration::from_secs(5);
const HEARTBEAT_EVERY: Duration = Duration::from_secs(5);
const IQ_TIMEOUT: Duration = Duration::from_secs(10);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const RECV_TIMEOUT: Duration = Duration::from_millis(100);

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("HDSDR socket error: {0}")]
    Io(#[from] std::io::Error),
    #[error("HDSDR discovery timed out")]
    Timeout,
    #[error("HDSDR stream closed")]
    Closed,
    #[error("HDSDR protocol error: {0}")]
    Proto(String),
}

pub type Result<T> = std::result::Result<T, Error>;

enum Ctrl {
    Center(f64),
}

struct Shared {
    alive: AtomicBool,
    connected: AtomicBool,
    rx_paused: AtomicBool,
    last_rx: Mutex<Instant>,
    device_id: Mutex<u32>,
}

pub struct HdsdrHandle {
    rx: Consumer<f32>,
    ctrl: Sender<Ctrl>,
    shared: Arc<Shared>,
    join: Option<JoinHandle<()>>,
}

impl HdsdrHandle {
    pub fn connect(cfg: &HdsdrConfig, center_hz: f64, timeout: Duration) -> Result<Self> {
        let (prod, cons) = RingBuffer::<f32>::new(262_144);
        let (ctrl_tx, ctrl_rx) = unbounded();
        let shared = Arc::new(Shared {
            alive: AtomicBool::new(true),
            connected: AtomicBool::new(false),
            rx_paused: AtomicBool::new(false),
            last_rx: Mutex::new(Instant::now()),
            device_id: Mutex::new(0),
        });
        let thread_shared = Arc::clone(&shared);
        let cfg = cfg.clone();
        let join = std::thread::Builder::new()
            .name("hdsdr-udp".into())
            .spawn(move || udp_thread(cfg, center_hz, prod, ctrl_rx, thread_shared))?;
        let deadline = Instant::now() + timeout.min(CONNECT_TIMEOUT);
        while Instant::now() < deadline {
            if !shared.alive.load(Ordering::Relaxed) {
                return Err(Error::Closed);
            }
            if shared.connected.load(Ordering::Relaxed) {
                return Ok(Self { rx: cons, ctrl: ctrl_tx, shared, join: Some(join) });
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        shared.alive.store(false, Ordering::Relaxed);
        let _ = join.join();
        Err(Error::Timeout)
    }

    pub fn is_alive(&self) -> bool {
        self.shared.alive.load(Ordering::Relaxed)
    }

    pub fn is_connected(&self) -> bool {
        self.shared.connected.load(Ordering::Relaxed)
    }

    pub fn device_id(&self) -> u32 {
        *self.shared.device_id.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn set_rx_paused(&self, paused: bool) {
        self.shared.rx_paused.store(paused, Ordering::Relaxed);
    }

    pub fn set_center_hz(&self, hz: f64) {
        let _ = self.ctrl.send(Ctrl::Center(hz));
    }

    pub fn silent_for(&self) -> Duration {
        self.shared.last_rx.lock().map(|t| t.elapsed()).unwrap_or_default()
    }

    pub fn rx_read(&mut self, out: &mut [f32]) -> usize {
        let take = self.rx.slots().min(out.len()) & !1;
        let mut n = 0;
        while n < take {
            match self.rx.pop() {
                Ok(v) => {
                    out[n] = v;
                    n += 1;
                }
                Err(_) => break,
            }
        }
        n
    }

    pub fn release(mut self) {
        self.shared.alive.store(false, Ordering::Relaxed);
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

fn udp_thread(
    cfg: HdsdrConfig,
    mut center_hz: f64,
    mut ring: Producer<f32>,
    ctrl: crossbeam_channel::Receiver<Ctrl>,
    shared: Arc<Shared>,
) {
    let result = (|| -> Result<()> {
        let listen = bind_listen(&cfg)?;
        listen.set_read_timeout(Some(RECV_TIMEOUT))?;
        let send = UdpSocket::bind("0.0.0.0:0")?;
        send.set_broadcast(true)?;

        let mut radio: Option<SocketAddr> = None;
        let mut last_discover = Instant::now() - DISCOVERY_EVERY;
        let mut last_heartbeat = Instant::now();
        let started = Instant::now();
        let _ = started;
        let mut buf = [0u8; 2048];

        while shared.alive.load(Ordering::Relaxed) {
            let mut latest = None;
            while let Ok(Ctrl::Center(hz)) = ctrl.try_recv() {
                latest = Some(hz);
            }
            if let Some(hz) = latest {
                center_hz = hz;
                if let Some(addr) = radio {
                    send_set_lo(&send, addr, center_hz)?;
                }
            }

            match listen.recv_from(&mut buf) {
                Ok((n, src)) => {
                    let Some(pkt) = proto::decode(&buf[..n]) else { continue };
                    match pkt.cmd {
                        proto::CMD_REPORT if radio.is_none() => {
                            let Some(report) = proto::parse_report(&pkt.payload) else { continue };
                            if report.ip.is_unspecified() || report.port == 0 {
                                continue;
                            }
                            let learned = SocketAddr::new(IpAddr::V4(report.ip), report.port);
                            // The radio's I/Q endpoint is what REPORT names; the UDP
                            // source only has to be the same host.
                            if src.ip() != IpAddr::V4(report.ip) {
                                tracing::warn!(
                                    "HDSDR REPORT ip {} differs from source {src}",
                                    report.ip
                                );
                            }
                            radio = Some(learned);
                            *shared.device_id.lock().unwrap_or_else(|e| e.into_inner()) =
                                report.device_id;
                            shared.connected.store(true, Ordering::Relaxed);
                            last_heartbeat = Instant::now();
                            *shared.last_rx.lock().unwrap_or_else(|e| e.into_inner()) =
                                Instant::now();
                            send_set_lo(&send, learned, center_hz)?;
                            tracing::info!(
                                "HDSDR radio discovered: {learned} (device_id=0x{:08x})",
                                report.device_id
                            );
                        }
                        proto::CMD_IQ => {
                            let Some(addr) = radio else { continue };
                            // The vendor driver checks the source IP, not the
                            // source port: REPORT names the radio's I/Q port,
                            // but the stream may come from another socket.
                            if src.ip() != addr.ip() || pkt.payload.len() != IQ_PAYLOAD_LEN {
                                continue;
                            }
                            push_iq(
                                &mut ring,
                                &pkt.payload,
                                shared.rx_paused.load(Ordering::Relaxed),
                            );
                            *shared.last_rx.lock().unwrap_or_else(|e| e.into_inner()) =
                                Instant::now();
                        }
                        _ => {}
                    }
                }
                Err(e)
                    if e.kind() == std::io::ErrorKind::WouldBlock
                        || e.kind() == std::io::ErrorKind::TimedOut => {}
                Err(e) => return Err(e.into()),
            }

            let now = Instant::now();
            if let Some(addr) = radio {
                if shared.last_rx.lock().unwrap_or_else(|e| e.into_inner()).elapsed() > IQ_TIMEOUT {
                    tracing::warn!("HDSDR I/Q timeout; rediscovering");
                    radio = None;
                    shared.connected.store(false, Ordering::Relaxed);
                } else if now.duration_since(last_heartbeat) >= HEARTBEAT_EVERY {
                    send_packet(&send, addr, proto::CMD_HEARTBEAT, &[])?;
                    last_heartbeat = now;
                }
            } else if now.duration_since(last_discover) >= DISCOVERY_EVERY {
                send_discovery(&listen, &send, &cfg)?;
                last_discover = now;
            }
        }
        Ok(())
    })();
    shared.alive.store(false, Ordering::Relaxed);
    shared.connected.store(false, Ordering::Relaxed);
    if let Err(e) = result {
        tracing::warn!("HDSDR UDP thread ended: {e}");
    }
}

fn bind_listen(cfg: &HdsdrConfig) -> Result<UdpSocket> {
    let port = if cfg.listen_port == 0 { 0 } else { cfg.listen_port };
    UdpSocket::bind((Ipv4Addr::UNSPECIFIED, port)).map_err(Error::from)
}

/// The PC's source address toward the radio, so the discovery packet can name
/// it. The radio uses this address to aim its REPORT and I/Q stream back, so
/// `0.0.0.0` — what an unconfigured probe would yield — is worse than nothing:
/// the stream goes nowhere and the link flaps connect-timeout-rediscover.
/// UDP `connect` sends nothing; it just picks the route, and `local_addr` then
/// names the interface the radio would see. Falls back to unspecified when it
/// cannot be told, preserving the old broadcast-only behaviour.
fn probe_source_ip(cfg: &HdsdrConfig) -> Ipv4Addr {
    let target = if cfg.address.trim().is_empty() {
        SocketAddr::new(IpAddr::V4(Ipv4Addr::BROADCAST), proto::DISCOVERY_PORT)
    } else {
        match cfg.address.to_socket_addrs().ok().and_then(|mut a| a.next()) {
            Some(mut addr) => {
                if addr.port() == 0 {
                    addr.set_port(proto::DISCOVERY_PORT);
                }
                addr
            }
            None => SocketAddr::new(IpAddr::V4(Ipv4Addr::BROADCAST), proto::DISCOVERY_PORT),
        }
    };
    let Ok(probe) = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)) else {
        return Ipv4Addr::UNSPECIFIED;
    };
    let _ = probe.set_broadcast(true);
    if probe.connect(target).is_err() {
        return Ipv4Addr::UNSPECIFIED;
    }
    match probe.local_addr().map(|a| a.ip()) {
        Ok(IpAddr::V4(v4)) if !v4.is_unspecified() => v4,
        _ => Ipv4Addr::UNSPECIFIED,
    }
}

fn send_discovery(listen: &UdpSocket, send: &UdpSocket, cfg: &HdsdrConfig) -> Result<()> {
    let payload = proto::discovery_payload(probe_source_ip(cfg), listen.local_addr()?.port());
    let packet = proto::encode(proto::CMD_DISCOVERY, &payload);
    let bcast = SocketAddr::new(IpAddr::V4(Ipv4Addr::BROADCAST), proto::DISCOVERY_PORT);
    // The listen socket is bound to the port the radio will answer; the send
    // socket is ephemeral and already broadcast-enabled.
    send.send_to(&packet, bcast)?;
    if !cfg.address.trim().is_empty() {
        if let Ok(mut addrs) = cfg.address.to_socket_addrs() {
            if let Some(mut addr) = addrs.next() {
                if addr.port() == 0 {
                    addr.set_port(proto::DISCOVERY_PORT);
                }
                let _ = send.send_to(&packet, addr);
            }
        }
    }
    Ok(())
}

fn send_set_lo(send: &UdpSocket, addr: SocketAddr, hz: f64) -> Result<()> {
    let hz = hz.round().clamp(proto::MIN_LO_HZ as f64, proto::MAX_LO_HZ as f64) as u64;
    send_packet(send, addr, proto::CMD_SET_LO, &proto::set_lo_payload(hz))
}

fn send_packet(send: &UdpSocket, addr: SocketAddr, cmd: u16, payload: &[u8]) -> Result<()> {
    send.send_to(&proto::encode(cmd, payload), addr)?;
    Ok(())
}

fn push_iq(rx: &mut Producer<f32>, payload: &[u8], paused: bool) {
    let mut tmp = Vec::with_capacity(IQ_COMPLEX_SAMPLES * 2);
    for c in payload.chunks_exact(4) {
        let i = i16::from_le_bytes([c[0], c[1]]) as f32 / 32768.0;
        let q = i16::from_le_bytes([c[2], c[3]]) as f32 / 32768.0;
        tmp.push(i);
        tmp.push(q);
    }
    let Ok(mut chunk) = rx.write_chunk(tmp.len()) else {
        tracing::debug!("HDSDR I/Q ring full (paused={paused})");
        return;
    };
    let (head, tail) = chunk.as_mut_slices();
    head.copy_from_slice(&tmp[..head.len()]);
    tail.copy_from_slice(&tmp[head.len()..]);
    chunk.commit_all();
}
