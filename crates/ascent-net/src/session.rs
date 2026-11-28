//! The `/nettest` session: two machines exchange 20 Hz ship states and one reliable chat
//! event a second over a [`Link`], and report round-trip times, loss and event order.
//! The platform owns the socket and the clock: it calls [`Session::tick`] often, sends
//! what it returns, passes every datagram to [`Session::on_packet`], and writes out the
//! lines from [`Session::take_log`].
//!
//! Timeline: HELLO every 200 ms until the peer is heard, then DATA every 50 ms; after
//! `secs` seconds no new events, three more seconds to get the last ones acknowledged,
//! then BYE. With `secs == 0` the session runs until the peer says BYE (the side that
//! waits for a test machine).

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use crate::{kind, Link};

const SEND_MS: u32 = 50;
const HELLO_MS: u32 = 200;
const EVENT_MS: u32 = 1000;
const DRAIN_MS: u32 = 3000;
/// Size of the stand-in ship state: what a real one will be (docs/MULTIPLAYER.md).
const STATE_LEN: usize = 48;

pub struct Session {
    pub link: Link,
    name: String,
    secs: u32,
    start: u32,
    last_send: Option<u32>,
    last_event: u32,
    last_report: u32,
    events_sent: u32,
    peer_name: Option<String>,
    /// Peer chat numbers must arrive 1, 2, 3, ...
    peer_events: u32,
    order_errors: u32,
    peer_frame: u32,
    peer_bye: Option<u32>,
    stop_at: Option<u32>,
    byes: u32,
    log: Vec<String>,
}

impl Session {
    pub fn new(name: &str, secs: u32, now: u32) -> Session {
        let mut s = Session {
            link: Link::new(),
            name: name.into(),
            secs,
            start: now,
            last_send: None,
            last_event: now,
            last_report: now,
            events_sent: 0,
            peer_name: None,
            peer_events: 0,
            order_errors: 0,
            peer_frame: 0,
            peer_bye: None,
            stop_at: None,
            byes: 0,
            log: Vec::new(),
        };
        let until = if secs == 0 { String::from("until the peer says BYE") } else { format!("{secs} s") };
        s.log.push(format!("nettest: {name}, 20 Hz states of {STATE_LEN} bytes + 1 reliable event/s, {until}"));
        s
    }

    fn ms(&self, now: u32) -> u32 {
        now.wrapping_sub(self.start)
    }

    /// Packets to send now.
    pub fn tick(&mut self, now: u32) -> Vec<Vec<u8>> {
        let t = self.ms(now);
        let mut out = Vec::new();
        if self.finished() {
            return out;
        }
        // Winding down: BYE three times, 50 ms apart.
        if let Some(stop) = self.stop_at {
            if t >= stop {
                if self.last_send.map_or(true, |l| now.wrapping_sub(l) >= SEND_MS) {
                    out.push(self.link.build(now, kind::BYE, self.name.as_bytes()));
                    self.last_send = Some(now);
                    self.byes += 1;
                }
                return out;
            }
        }
        let running = self.stop_at.is_none() && self.peer_bye.is_none() && (self.secs == 0 || t < self.secs * 1000);
        if !running && self.stop_at.is_none() {
            self.stop_at = Some(if self.peer_bye.is_some() { t } else { t + DRAIN_MS });
            self.log.push(format!("{:6.1}s  stopping: {} events still unacknowledged", t as f32 / 1000.0, self.link.pending()));
        }
        if running && self.link.heard() && now.wrapping_sub(self.last_event) >= EVENT_MS {
            self.last_event = now;
            self.events_sent += 1;
            let e = format!("{} #{}", self.name, self.events_sent);
            self.link.queue(e.as_bytes());
        }
        let (k, every) = if self.link.heard() { (kind::DATA, SEND_MS) } else { (kind::HELLO, HELLO_MS) };
        if self.last_send.map_or(true, |l| now.wrapping_sub(l) >= every) {
            let p = if k == kind::HELLO { self.link.build(now, k, self.name.as_bytes()) } else { self.link.build(now, k, &state(t)) };
            out.push(p);
            self.last_send = Some(now);
        }
        if now.wrapping_sub(self.last_report) >= 1000 {
            self.last_report = now;
            self.report(t);
        }
        out
    }

    pub fn on_packet(&mut self, now: u32, p: &[u8]) {
        let t = self.ms(now);
        let Some(r) = self.link.receive(now, p) else {
            self.log.push(format!("{:6.1}s  ignored a {}-byte datagram that isn't ours", t as f32 / 1000.0, p.len()));
            return;
        };
        match r.kind {
            kind::HELLO | kind::BYE => {
                if let Some(n) = r.state.as_deref() {
                    let n = String::from_utf8_lossy(n).into_owned();
                    if self.peer_name.is_none() {
                        self.log.push(format!("{:6.1}s  heard {n}", t as f32 / 1000.0));
                        self.peer_name = Some(n);
                    }
                }
                if r.kind == kind::BYE && self.peer_bye.is_none() {
                    self.peer_bye = Some(t);
                    self.log.push(format!("{:6.1}s  peer said BYE", t as f32 / 1000.0));
                }
            }
            _ => {
                if self.peer_name.is_none() {
                    self.peer_name = Some(String::from("(peer)"));
                    self.log.push(format!("{:6.1}s  heard the peer (data)", t as f32 / 1000.0));
                }
                if let Some(s) = r.state.as_deref().filter(|s| s.len() >= 4) {
                    self.peer_frame = u32::from_le_bytes([s[0], s[1], s[2], s[3]]);
                }
            }
        }
        for e in r.events {
            let text = String::from_utf8_lossy(&e).into_owned();
            let n: u32 = text.rsplit('#').next().and_then(|x| x.parse().ok()).unwrap_or(0);
            let ok = n == self.peer_events + 1;
            if !ok {
                self.order_errors += 1;
            }
            self.peer_events = n;
            self.log.push(format!("{:6.1}s  event \"{text}\"{}", t as f32 / 1000.0, if ok { "" } else { "  OUT OF ORDER" }));
        }
    }

    fn report(&mut self, t: u32) {
        let s = self.link.stats;
        self.log.push(format!(
            "{:6.1}s  sent {} recv {} acked {} lost {} late {} dup {} | rtt {}/{}/{}/{} ms last/min/avg/max | events out {} pending {} resends {} in {} | peer frame {}",
            t as f32 / 1000.0,
            s.sent,
            s.received,
            s.acked,
            s.lost,
            s.late,
            s.duplicates,
            s.rtt_last,
            s.rtt_min,
            s.rtt_avg(),
            s.rtt_max,
            self.events_sent,
            self.link.pending(),
            s.event_resends,
            self.peer_events,
            self.peer_frame,
        ));
    }

    pub fn finished(&self) -> bool {
        self.byes >= 3
    }

    pub fn take_log(&mut self) -> Vec<String> {
        core::mem::take(&mut self.log)
    }

    /// The verdict and its lines.
    pub fn summary(&mut self, now: u32) -> (bool, Vec<String>) {
        let t = self.ms(now);
        self.report(t);
        let s = self.link.stats;
        let heard = self.peer_name.is_some();
        let acked_all = self.link.pending() == 0 || self.peer_bye.is_some();
        let pass = heard && s.rtt_n > 0 && self.order_errors == 0 && self.peer_events > 0 && acked_all && s.bad_packets == 0;
        let mut l = self.take_log();
        l.push(format!("peer: {}", self.peer_name.as_deref().unwrap_or("never heard")));
        l.push(format!("packets: sent {} received {} acknowledged {} lost {} (our side)", s.sent, s.received, s.acked, s.lost));
        l.push(format!("round trip: min {} avg {} max {} ms over {} samples", s.rtt_min, s.rtt_avg(), s.rtt_max, s.rtt_n));
        l.push(format!(
            "events: sent {}, still unacknowledged {}, resends {}; received {} in order, {} out of order",
            self.events_sent,
            self.link.pending(),
            s.event_resends,
            self.peer_events,
            self.order_errors
        ));
        l.push(format!("nettest: {}", if pass { "PASS" } else { "FAIL" }));
        (pass, l)
    }
}

/// A stand-in ship state: frame number, a position moving round a square, padding to the
/// real state's size.
fn state(t: u32) -> [u8; STATE_LEN] {
    let mut s = [0u8; STATE_LEN];
    let frame = t / SEND_MS;
    let side = (t / 2000) % 4;
    let along = ((t % 2000) * 40 / 2000) as i32;
    let (x, z) = match side {
        0 => (along, 0),
        1 => (40, along),
        2 => (40 - along, 40),
        _ => (0, 40 - along),
    };
    s[0..4].copy_from_slice(&frame.to_le_bytes());
    s[4..8].copy_from_slice(&(x << 16).to_le_bytes());
    s[12..16].copy_from_slice(&(z << 16).to_le_bytes());
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_sessions_pass_over_a_clean_wire() {
        let mut a = Session::new("laptop", 5, 1000);
        let mut b = Session::new("phobos", 0, 1000);
        for now in 1000..12_000u32 {
            for p in a.tick(now) {
                b.on_packet(now + 2, &p);
            }
            for p in b.tick(now) {
                a.on_packet(now + 2, &p);
            }
            if a.finished() && b.finished() {
                break;
            }
        }
        let (pa, la) = a.summary(12_000);
        let (pb, lb) = b.summary(12_000);
        assert!(pa, "{la:#?}");
        assert!(pb, "{lb:#?}");
    }
}
