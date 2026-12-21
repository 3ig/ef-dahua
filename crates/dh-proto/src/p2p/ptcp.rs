//! The reliable stream under a P2P link: PseudoTCP over UDP.
//!
//! This is a state machine without I/O or clock. The owner feeds it received
//! packets and the current time in milliseconds, and sends what [`Ptcp::poll`]
//! returns. Loss recovery follows ordinary TCP practice (slow start, fast
//! retransmit, exponential backoff).

use std::collections::VecDeque;

use bytes::{Buf, BufMut, Bytes, BytesMut};

const HEADER_LEN: usize = 24;
const MAGIC: &[u8; 4] = b"PTCP";
const FLAG_CONTROL: u8 = 0x02;
const FLAG_RESET: u8 = 0x04;
/// Connect, then a window-scale option of length 1 and value 0.
const CONNECT: [u8; 4] = [0, 3, 1, 0];

/// Most data in one packet.
pub const MAX_SEGMENT: usize = 1292;
const RECEIVE_BUFFER: usize = 65535;
const SEND_BUFFER: usize = 256 * 1024;
const MAX_OUT_OF_ORDER: usize = 256;

const INITIAL_RTO: u64 = 3000;
const MIN_RTO: u64 = 250;
const MAX_RTO: u64 = 60_000;
const MAX_TIMEOUTS: u32 = 8;

/// `a - b` in sequence space.
fn diff(a: u32, b: u32) -> i32 {
    a.wrapping_sub(b) as i32
}

struct Segment {
    seq: u32,
    data: Bytes,
    control: bool,
}

pub struct Ptcp {
    // Sending. `segments` holds everything not yet acknowledged, front first;
    // those before `next` are in flight.
    segments: VecDeque<Segment>,
    next: usize,
    queued: usize,
    una: u32,
    end: u32,
    max_sent: u32,
    peer_window: u32,
    peer_scale: u8,
    cwnd: u32,
    ssthresh: u32,
    dup_acks: u32,
    recover: Option<u32>,
    resend_first: bool,
    srtt: Option<(u64, u64)>,
    rto: u64,
    timer: Option<u64>,
    timeouts: u32,
    // Receiving.
    rcv_next: u32,
    out_of_order: Vec<(u32, Bytes)>,
    ready: BytesMut,
    acks_due: usize,
    advertised: usize,
    peer_clock: u32,
    connected: bool,
    closed: bool,
}

impl Default for Ptcp {
    fn default() -> Self {
        Self::new()
    }
}

impl Ptcp {
    /// A new link. The first [`Ptcp::poll`] sends the connect packet.
    pub fn new() -> Self {
        let connect = Segment {
            seq: 0,
            data: Bytes::from_static(&CONNECT),
            control: true,
        };
        Self {
            segments: VecDeque::from([connect]),
            next: 0,
            queued: CONNECT.len(),
            una: 0,
            end: CONNECT.len() as u32,
            max_sent: 0,
            peer_window: 0,
            peer_scale: 0,
            cwnd: 4 * MAX_SEGMENT as u32,
            ssthresh: 65535,
            dup_acks: 0,
            recover: None,
            resend_first: false,
            srtt: None,
            rto: INITIAL_RTO,
            timer: None,
            timeouts: 0,
            rcv_next: 0,
            out_of_order: Vec::new(),
            ready: BytesMut::new(),
            acks_due: 0,
            advertised: RECEIVE_BUFFER,
            peer_clock: 0,
            connected: false,
            closed: false,
        }
    }

    /// The peer reset the link, or stopped acknowledging data.
    pub fn is_closed(&self) -> bool {
        self.closed
    }

    /// Whether the send buffer has room. [`Ptcp::write`] never refuses, so
    /// callers should check this first for bulk data.
    pub fn can_write(&self) -> bool {
        self.queued < SEND_BUFFER
    }

    /// Queue data. Each call starts a new packet, which keeps messages aligned
    /// to packets as the vendor's own implementation does.
    pub fn write(&mut self, data: &[u8]) {
        for chunk in data.chunks(MAX_SEGMENT) {
            self.segments.push_back(Segment {
                seq: self.end,
                data: Bytes::copy_from_slice(chunk),
                control: false,
            });
            self.end = self.end.wrapping_add(chunk.len() as u32);
            self.queued += chunk.len();
        }
    }

    /// Take all data received in order. Not calling this closes the window.
    pub fn read(&mut self) -> BytesMut {
        let data = std::mem::take(&mut self.ready);
        if !data.is_empty() && self.advertised < RECEIVE_BUFFER / 2 {
            self.acks_due = self.acks_due.max(1);
        }
        data
    }

    /// When [`Ptcp::poll`] must next be called, even if nothing arrives.
    pub fn next_timeout(&self) -> Option<u64> {
        self.timer
    }

    fn window(&self) -> usize {
        RECEIVE_BUFFER.saturating_sub(self.ready.len())
    }

    fn in_flight(&self) -> u32 {
        let next = self.segments.get(self.next).map_or(self.end, |s| s.seq);
        next.wrapping_sub(self.una)
    }

    fn packet(&mut self, now: u64, seq: u32, flags: u8, data: &[u8]) -> Vec<u8> {
        self.advertised = self.window();
        let mut p = Vec::with_capacity(HEADER_LEN + data.len());
        p.put_slice(MAGIC);
        p.put_u32(seq);
        p.put_u32(self.rcv_next);
        p.put_u8(0);
        p.put_u8(flags);
        p.put_u16(self.advertised as u16);
        p.put_u32((now as u32).max(1)); // 0 means "no clock value"
        p.put_u32(self.peer_clock);
        p.put_slice(data);
        p
    }

    fn segment_packet(&mut self, now: u64, index: usize) -> Vec<u8> {
        let s = &self.segments[index];
        let (seq, data, flags) = (
            s.seq,
            s.data.clone(),
            if s.control { FLAG_CONTROL } else { 0 },
        );
        let end = seq.wrapping_add(data.len() as u32);
        if diff(end, self.max_sent) > 0 {
            self.max_sent = end;
        }
        self.packet(now, seq, flags, &data)
    }

    /// Packets to send now.
    pub fn poll(&mut self, now: u64) -> Vec<Vec<u8>> {
        let mut out = Vec::new();
        if self.closed {
            return out;
        }
        if self.timer.is_some_and(|t| now >= t) {
            self.timer = None;
            if self.next == 0 {
                // The peer's window is shut: an old, empty packet makes it
                // repeat its acknowledgement, with the current window.
                out.push(self.packet(now, self.una.wrapping_sub(1), 0, &[]));
            } else {
                self.timeouts += 1;
                if self.timeouts > MAX_TIMEOUTS {
                    self.closed = true;
                    return out;
                }
                self.ssthresh = (self.in_flight() / 2).max(2 * MAX_SEGMENT as u32);
                self.cwnd = MAX_SEGMENT as u32;
                self.recover = None;
                self.resend_first = false;
                self.dup_acks = 0;
                self.next = 0;
            }
            self.rto = (self.rto * 2).min(MAX_RTO);
        }
        let mut sent = false;
        if std::mem::take(&mut self.resend_first) && !self.segments.is_empty() {
            out.push(self.segment_packet(now, 0));
            self.next = self.next.max(1);
            sent = true;
        }
        while let Some(s) = self.segments.get(self.next) {
            if !s.control {
                let (flight, len) = (self.in_flight(), s.data.len() as u32);
                if !self.connected {
                    break;
                }
                if flight + len > self.cwnd.min(self.peer_window) {
                    if flight > 0 || self.peer_window == 0 {
                        break;
                    }
                    self.split(self.next, self.peer_window as usize);
                }
            }
            out.push(self.segment_packet(now, self.next));
            self.next += 1;
            sent = true;
        }
        if sent {
            self.acks_due = 0;
        }
        for _ in 0..std::mem::take(&mut self.acks_due).min(MAX_OUT_OF_ORDER) {
            let seq = self.segments.get(self.next).map_or(self.end, |s| s.seq);
            out.push(self.packet(now, seq, 0, &[]));
        }
        let waiting = self.next > 0 || (self.connected && !self.segments.is_empty());
        if waiting && self.timer.is_none() {
            self.timer = Some(now + self.rto);
        }
        out
    }

    /// Cut a segment in two so that the first part has `len` bytes.
    fn split(&mut self, index: usize, len: usize) {
        let s = &mut self.segments[index];
        if len >= s.data.len() {
            return;
        }
        let rest = Segment {
            seq: s.seq.wrapping_add(len as u32),
            data: s.data.split_off(len),
            control: false,
        };
        self.segments.insert(index + 1, rest);
    }

    /// Process one received packet. Malformed packets are ignored.
    pub fn handle(&mut self, now: u64, packet: &[u8]) {
        if self.closed || packet.len() < HEADER_LEN || &packet[..4] != MAGIC {
            return;
        }
        let word = |i: usize| u32::from_be_bytes(packet[i..i + 4].try_into().expect("four bytes"));
        let (seq, ack, clock, echo) = (word(4), word(8), word(16), word(20));
        let (options, flags) = (packet[12], packet[13]);
        let window = u32::from(u16::from_be_bytes([packet[14], packet[15]]));
        let mut data = &packet[HEADER_LEN..];
        if options != 0 {
            // Missing-range option: a length byte, then that many bytes.
            let Some(rest) = data.first().and_then(|n| data.get(1 + *n as usize..)) else {
                return;
            };
            data = rest;
        }
        if diff(ack, self.max_sent) > 0 {
            return;
        }
        if flags & FLAG_RESET != 0 {
            self.closed = true;
            return;
        }
        if diff(seq, self.rcv_next) <= 0 {
            self.peer_clock = clock;
        }
        self.handle_data(seq, flags & FLAG_CONTROL != 0, data);
        self.handle_ack(now, ack, echo, window << self.peer_scale, data.is_empty());
    }

    fn handle_ack(&mut self, now: u64, ack: u32, echo: u32, window: u32, empty: bool) {
        let mss = MAX_SEGMENT as u32;
        let advance = diff(ack, self.una);
        if advance < 0 {
            return;
        }
        if advance == 0 {
            if empty && self.next > 0 && window == self.peer_window && self.recover.is_none() {
                self.dup_acks += 1;
                if self.dup_acks == 3 {
                    self.ssthresh = (self.in_flight() / 2).max(2 * mss);
                    self.cwnd = self.ssthresh;
                    self.recover = Some(self.max_sent);
                    self.resend_first = true;
                }
            }
            self.peer_window = window;
            return;
        }

        if echo != 0 {
            let rtt = u64::from((now as u32).wrapping_sub(echo));
            if rtt < MAX_RTO {
                let (srtt, var) = match self.srtt {
                    None => (rtt, rtt / 2),
                    Some((s, v)) => ((7 * s + rtt) / 8, (3 * v + s.abs_diff(rtt)) / 4),
                };
                self.srtt = Some((srtt, var));
                self.rto = (srtt + 4 * var).clamp(MIN_RTO, MAX_RTO);
            }
        }
        let mut left = advance as usize;
        self.queued -= left;
        while left > 0 {
            let first = self
                .segments
                .front_mut()
                .expect("acknowledged data was queued");
            if first.data.len() > left {
                first.data.advance(left);
                first.seq = ack;
                break;
            }
            left -= first.data.len();
            self.segments.pop_front();
            self.next = self.next.saturating_sub(1);
        }
        self.una = ack;
        self.peer_window = window;
        self.dup_acks = 0;
        self.timeouts = 0;
        self.timer = (self.next > 0).then_some(now + self.rto);
        match self.recover {
            // A partial acknowledgement exposes the next hole.
            Some(r) if diff(ack, r) < 0 => self.resend_first = true,
            Some(_) => self.recover = None,
            None if self.cwnd < self.ssthresh => self.cwnd += mss.min(advance as u32),
            None => self.cwnd = (self.cwnd + (mss * mss / self.cwnd).max(1)).min(1 << 20),
        }
    }

    fn handle_data(&mut self, seq: u32, control: bool, data: &[u8]) {
        let offset = diff(seq, self.rcv_next);
        if data.is_empty() {
            if offset < 0 {
                self.acks_due = self.acks_due.max(1);
            }
            return;
        }
        if control {
            if offset == 0 && !self.connected {
                self.connected = true;
                self.rcv_next = self.rcv_next.wrapping_add(data.len() as u32);
                if let [0, 3, 1, scale, ..] = data {
                    self.peer_scale = (*scale).min(14);
                }
                self.drain_out_of_order();
            }
            self.acks_due = self.acks_due.max(1);
            return;
        }
        if offset > 0 {
            // One acknowledgement per packet, so the peer sees duplicates.
            self.acks_due += 1;
            let fits = offset as usize + data.len() <= self.window();
            let known = self.out_of_order.iter().any(|(s, _)| *s == seq);
            if fits && !known && self.out_of_order.len() < MAX_OUT_OF_ORDER {
                self.out_of_order.push((seq, Bytes::copy_from_slice(data)));
            }
            return;
        }
        self.acks_due = self.acks_due.max(1);
        if self.connected {
            self.accept(seq, data);
            self.drain_out_of_order();
        }
    }

    /// Append the new part of data that starts at or before `rcv_next`.
    fn accept(&mut self, seq: u32, data: &[u8]) {
        let skip = self.rcv_next.wrapping_sub(seq) as usize;
        if skip < data.len() {
            let new = &data[skip..];
            let new = &new[..new.len().min(self.window())];
            self.ready.extend_from_slice(new);
            self.rcv_next = self.rcv_next.wrapping_add(new.len() as u32);
        }
    }

    fn drain_out_of_order(&mut self) {
        while let Some(i) = self
            .out_of_order
            .iter()
            .position(|(s, _)| diff(*s, self.rcv_next) <= 0)
        {
            let (seq, data) = self.out_of_order.swap_remove(i);
            self.accept(seq, &data);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Small deterministic generator, so failures repeat.
    struct Rng(u64);
    impl Rng {
        fn below(&mut self, n: u64) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0 % n
        }
    }

    /// Run a transfer in both directions over a lossy, reordering network.
    fn transfer(size: usize, loss_percent: u64, seed: u64) -> u64 {
        let mut rng = Rng(seed);
        let want: Vec<u8> = (0..size).map(|i| (i * 7 + i / 251) as u8).collect();
        let mut ends = [Ptcp::new(), Ptcp::new()];
        let mut written = [0usize; 2];
        let mut got = [Vec::new(), Vec::new()];
        let mut wire: Vec<(u64, usize, Vec<u8>)> = Vec::new();
        let mut now = 0;
        while got.iter().any(|g| g.len() < size) {
            assert!(
                now < 3_600_000,
                "stalled at {} and {}",
                got[0].len(),
                got[1].len()
            );
            for i in 0..2 {
                while written[i] < size && ends[i].can_write() {
                    let n = (size - written[i]).min(1 + rng.below(3000) as usize);
                    ends[i].write(&want[written[i]..written[i] + n]);
                    written[i] += n;
                }
                for p in ends[i].poll(now) {
                    if rng.below(100) >= loss_percent {
                        wire.push((now + 20 + rng.below(10), 1 - i, p));
                    }
                }
                assert!(!ends[i].is_closed());
            }
            now += 1;
            let (due, later) = wire.into_iter().partition(|(t, _, _)| *t <= now);
            wire = later;
            let due: Vec<(u64, usize, Vec<u8>)> = due;
            for (_, to, p) in due {
                ends[to].handle(now, &p);
            }
            for i in 0..2 {
                // Read only sometimes, to exercise a closing window.
                if rng.below(4) == 0 {
                    got[i].extend_from_slice(&ends[i].read());
                }
            }
        }
        assert!(got.iter().all(|g| *g == want));
        now
    }

    #[test]
    fn transfers_without_loss() {
        transfer(1_000_000, 0, 1);
    }

    #[test]
    fn transfers_with_loss_and_reordering() {
        for seed in 1..6 {
            transfer(200_000, 5, seed);
        }
        transfer(50_000, 25, 9);
    }

    #[test]
    fn connect_packet_layout() {
        let p = Ptcp::new().poll(5);
        assert_eq!(p.len(), 1);
        let mut want = b"PTCP".to_vec();
        want.extend([0; 8]);
        want.extend([0, 2, 0xFF, 0xFF, 0, 0, 0, 5, 0, 0, 0, 0, 0, 3, 1, 0]);
        assert_eq!(p[0], want);
    }

    fn connected_pair() -> (Ptcp, Ptcp) {
        let (mut a, mut b) = (Ptcp::new(), Ptcp::new());
        for _ in 0..3 {
            a.poll(1).iter().for_each(|p| b.handle(1, p));
            b.poll(1).iter().for_each(|p| a.handle(1, p));
        }
        (a, b)
    }

    #[test]
    fn skips_the_missing_range_option() {
        let (mut a, mut b) = connected_pair();
        a.write(b"hello");
        let mut p = a.poll(2).remove(0);
        p[12] = 1;
        let block = [10, 0, 8, 0, 0, 0, 0, 1, 0, 2, 0];
        p.splice(24..24, block);
        b.handle(2, &p);
        assert_eq!(&b.read()[..], b"hello");
    }

    #[test]
    fn a_shut_window_reopens() {
        let (mut a, mut b) = connected_pair();
        a.write(&vec![1; 100_000]);
        let (mut now, mut got) = (2, 0);
        while now < 20_000 {
            a.poll(now).iter().for_each(|p| b.handle(now, p));
            if now > 10_000 {
                got += b.read().len();
            }
            // Lose every window update sent while reading resumes.
            let replies = b.poll(now);
            if !(10_000..10_050).contains(&now) {
                replies.iter().for_each(|p| a.handle(now, p));
            }
            now += 1;
        }
        assert_eq!(got, 100_000);
    }

    #[test]
    fn gives_up_on_a_silent_peer_and_obeys_reset() {
        let mut a = Ptcp::new();
        let mut now = 0;
        while !a.is_closed() {
            a.poll(now);
            now = a.next_timeout().unwrap_or(now);
        }
        assert!(now > 60_000);

        let (mut a, mut b) = connected_pair();
        b.write(b"x");
        let mut p = b.poll(2).remove(0);
        p[13] = FLAG_RESET;
        a.handle(2, &p);
        assert!(a.is_closed());
    }

    #[test]
    fn random_packets_do_not_panic() {
        let mut rng = Rng(42);
        let (mut a, _) = connected_pair();
        a.write(&[1; 5000]);
        for now in 0..200_000u64 {
            let mut p = b"PTCP".to_vec();
            let len = rng.below(60) as usize;
            p.extend((0..len).map(|_| {
                if rng.below(2) == 0 {
                    0
                } else {
                    rng.below(256) as u8
                }
            }));
            if p.len() > 13 {
                p[13] &= !FLAG_RESET;
            }
            a.handle(now, &p);
            a.poll(now);
            a.read();
        }
    }
}
