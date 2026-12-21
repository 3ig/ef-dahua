//! Hole-punching probes: STUN messages with every byte complemented.

use std::net::{Ipv4Addr, SocketAddrV4};

const COOKIE: [u8; 4] = [0x21, 0x12, 0xA4, 0x42];
const REQUEST: u16 = 0x0001;
const RESPONSE: u16 = 0x0101;
const ATTR_ADDRESS: u16 = 0x0004;
const ATTR_ID_RESPONSE: u16 = 0x8029;
const ATTR_ID_REQUEST: u16 = 0x802A;

pub type TransactionId = [u8; 12];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Probe {
    pub is_response: bool,
    pub transaction: TransactionId,
    /// The sender's `Identify` bytes.
    pub identify: Option<[u8; 8]>,
    pub address: Option<SocketAddrV4>,
}

impl Probe {
    pub fn encode(&self) -> Vec<u8> {
        let (kind, id_attr) = if self.is_response {
            (RESPONSE, ATTR_ID_RESPONSE)
        } else {
            (REQUEST, ATTR_ID_REQUEST)
        };
        let mut attrs = Vec::new();
        let mut push = |t: u16, v: &[u8]| {
            attrs.extend(t.to_be_bytes());
            attrs.extend((v.len() as u16).to_be_bytes());
            attrs.extend(v);
        };
        if let Some(id) = &self.identify {
            push(id_attr, id);
        }
        if let Some(a) = &self.address {
            let mut v = vec![0, 1];
            v.extend(a.port().to_be_bytes());
            v.extend(a.ip().octets());
            push(ATTR_ADDRESS, &v);
        }
        let mut out = kind.to_be_bytes().to_vec();
        out.extend((attrs.len() as u16).to_be_bytes());
        out.extend(COOKIE);
        out.extend(self.transaction);
        out.extend(attrs);
        out.iter_mut().for_each(|b| *b = !*b);
        out
    }

    /// Returns `None` for anything that is not a well-formed probe.
    pub fn decode(datagram: &[u8]) -> Option<Self> {
        let d: Vec<u8> = datagram.iter().map(|b| !b).collect();
        let u16_at = |i: usize| u16::from_be_bytes([d[i], d[i + 1]]);
        if d.len() < 20 || d[4..8] != COOKIE || d.len() != 20 + u16_at(2) as usize {
            return None;
        }
        let is_response = match u16_at(0) {
            REQUEST => false,
            RESPONSE => true,
            _ => return None,
        };
        let mut out = Self {
            is_response,
            transaction: d[8..20].try_into().ok()?,
            identify: None,
            address: None,
        };
        let mut at = 20;
        while at + 4 <= d.len() {
            let (kind, len) = (u16_at(at), u16_at(at + 2) as usize);
            let v = d.get(at + 4..at + 4 + len)?;
            match kind {
                ATTR_ID_REQUEST | ATTR_ID_RESPONSE => out.identify = v.try_into().ok(),
                ATTR_ADDRESS if len == 8 => {
                    let ip = Ipv4Addr::new(v[4], v[5], v[6], v[7]);
                    let port = u16::from_be_bytes([v[2], v[3]]);
                    out.address = Some(SocketAddrV4::new(ip, port));
                }
                _ => {}
            }
            // Attributes are padded to a multiple of four bytes.
            at += 4 + len.next_multiple_of(4);
        }
        Some(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_and_round_trip() {
        let p = Probe {
            is_response: false,
            transaction: [7; 12],
            identify: Some([1, 2, 3, 4, 5, 6, 7, 8]),
            address: Some("10.0.0.2:513".parse().unwrap()),
        };
        let wire = p.encode();
        let plain: Vec<u8> = wire.iter().map(|b| !b).collect();
        assert_eq!(plain[..8], [0, 1, 0, 24, 0x21, 0x12, 0xA4, 0x42]);
        assert_eq!(plain[20..24], [0x80, 0x2A, 0, 8]);
        assert_eq!(plain[32..], [0, 4, 0, 8, 0, 1, 2, 1, 10, 0, 0, 2]);
        assert_eq!(Probe::decode(&wire), Some(p.clone()));

        // The device's short response is 32 bytes.
        let r = Probe {
            is_response: true,
            address: None,
            ..p
        };
        assert_eq!(r.encode().len(), 32);
        assert_eq!(Probe::decode(&r.encode()), Some(r));
    }

    #[test]
    fn rejects_garbage() {
        let good = Probe {
            is_response: true,
            transaction: [0; 12],
            identify: Some([0; 8]),
            address: None,
        }
        .encode();
        for n in 0..good.len() {
            assert_eq!(Probe::decode(&good[..n]), None);
        }
        assert_eq!(Probe::decode(&[0u8; 64]), None);
    }
}
