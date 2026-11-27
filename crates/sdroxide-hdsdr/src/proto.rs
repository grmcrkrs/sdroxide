//! Byte-level packets for the Xiegu G7250 network HDSDR mode.
//!
//! Recovered from the vendor ExtIO driver: every packet is
//! `AA 55 55 AA`, a big-endian u16 command, then the payload. Commands are
//! 0x101 discovery, 0x102 heartbeat, 0x103 SET_LO, 0x201 REPORT and 0x202 I/Q.

use std::net::Ipv4Addr;

pub const MAGIC: [u8; 4] = [0xaa, 0x55, 0x55, 0xaa];
pub const DISCOVERY_PORT: u16 = 50002;
pub const CMD_DISCOVERY: u16 = 0x101;
pub const CMD_HEARTBEAT: u16 = 0x102;
pub const CMD_SET_LO: u16 = 0x103;
pub const CMD_REPORT: u16 = 0x201;
pub const CMD_IQ: u16 = 0x202;
pub const SAMPLE_RATE_HZ: f64 = 48_000.0;
pub const IQ_PAYLOAD_LEN: usize = 768;
pub const IQ_COMPLEX_SAMPLES: usize = 192;
pub const MIN_LO_HZ: u64 = 100_000;
pub const MAX_LO_HZ: u64 = 56_000_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Packet {
    pub cmd: u16,
    pub payload: Vec<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Report {
    pub ip: Ipv4Addr,
    pub port: u16,
    pub device_id: u32,
}

pub fn encode(cmd: u16, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(6 + payload.len());
    out.extend_from_slice(&MAGIC);
    out.extend_from_slice(&cmd.to_be_bytes());
    out.extend_from_slice(payload);
    out
}

pub fn decode(buf: &[u8]) -> Option<Packet> {
    if buf.len() < 6 || buf[..4] != MAGIC {
        return None;
    }
    Some(Packet { cmd: u16::from_be_bytes([buf[4], buf[5]]), payload: buf[6..].to_vec() })
}

pub fn discovery_payload(pc_ip: Ipv4Addr, listen_port: u16) -> [u8; 6] {
    let mut out = [0u8; 6];
    out[..4].copy_from_slice(&pc_ip.octets());
    out[4..].copy_from_slice(&listen_port.to_be_bytes());
    out
}

pub fn parse_report(payload: &[u8]) -> Option<Report> {
    if payload.len() != 10 {
        return None;
    }
    Some(Report {
        ip: Ipv4Addr::new(payload[0], payload[1], payload[2], payload[3]),
        port: u16::from_be_bytes([payload[4], payload[5]]),
        device_id: u32::from_be_bytes([payload[6], payload[7], payload[8], payload[9]]),
    })
}

pub fn set_lo_payload(freq_hz: u64) -> [u8; 8] {
    freq_hz.to_be_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packet_round_trip_is_magic_cmd_be_payload() {
        let p = decode(&encode(CMD_IQ, &[1, 2, 3, 4])).unwrap();
        assert_eq!(p.cmd, CMD_IQ);
        assert_eq!(p.payload, vec![1, 2, 3, 4]);
        assert_eq!(MAGIC, [0xaa, 0x55, 0x55, 0xaa]);
    }

    #[test]
    fn discovery_payload_is_ip_then_network_port() {
        assert_eq!(
            discovery_payload(Ipv4Addr::new(192, 168, 1, 20), 50001),
            [192, 168, 1, 20, 0xc3, 0x51]
        );
    }

    #[test]
    fn report_payload_is_ip_port_be_device_id() {
        let payload = [192, 168, 1, 30, 0x13, 0x88, 0x12, 0x34, 0x56, 0x78];
        let r = parse_report(&payload).unwrap();
        assert_eq!(r.ip, Ipv4Addr::new(192, 168, 1, 30));
        assert_eq!(r.port, 5000);
        assert_eq!(r.device_id, 0x1234_5678);
        assert!(parse_report(&payload[..9]).is_none());
    }

    #[test]
    fn set_lo_is_big_endian_u64() {
        assert_eq!(set_lo_payload(14_074_000), [0, 0, 0, 0, 0x00, 0xd6, 0xc0, 0x90]);
        assert_eq!(IQ_PAYLOAD_LEN / 4, IQ_COMPLEX_SAMPLES);
    }
}
