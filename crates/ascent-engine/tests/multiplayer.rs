//! Multiplayer (`net`): two games on level 1 in one process, states and events pumped
//! between them with 100 ms of latency and lost states, like two machines through
//! their proxies. Registered data only (`gamedata/`), skipped when absent. The wire
//! formats are tested without data.

use ascent_engine::api::Input;
use ascent_engine::game::Game;
use ascent_engine::net::{ship_flags, NetEvent, ShipState, SHIP_STATE_LEN};
use ascent_formats::gamedata::obj_type;
use ascent_render::math::{vec3, Vec3};

mod common;
use common::*;

const LATENCY: f32 = 0.1;
const DT: f32 = 1.0 / 30.0;

enum Packet {
    State(Vec<u8>),
    Event(Vec<u8>),
}

/// Two games and the wire between them.
struct Match {
    g: [Game; 2],
    input: [Input; 2],
    time: f32,
    next_state: f32,
    /// (delivery time, from, packet); in sending order.
    wire: Vec<(f32, usize, Packet)>,
    rng: u32,
    /// Lose this fraction of states (events are reliable: the net layer resends).
    loss: f32,
    /// Hold back events from this side (to see who decides what).
    hold_events: [bool; 2],
    held: Vec<(usize, Vec<u8>)>,
}

impl Match {
    fn new() -> Option<Match> {
        let d = load("gamedata", "registered")?;
        let (t, hog) = tables(&d);
        let name = level_names(&hog)[0].clone();
        let mut a = game(&t, &hog, &name);
        let mut b = game(&t, &hog, &name);
        a.mp_start(0, 2);
        b.mp_start(1, 2);
        Some(Match { g: [a, b], input: [Input::default(); 2], time: 0.0, next_state: 0.0, wire: Vec::new(), rng: 12345, loss: 0.1, hold_events: [false; 2], held: Vec::new() })
    }

    fn rand(&mut self) -> f32 {
        self.rng ^= self.rng << 13;
        self.rng ^= self.rng >> 17;
        self.rng ^= self.rng << 5;
        (self.rng >> 8) as f32 / (1 << 24) as f32
    }

    /// One frame on both machines, then what is due on the wire.
    fn frame(&mut self) {
        for i in 0..2 {
            let input = self.input[i];
            self.g[i].step(&input, DT);
        }
        self.time += DT;
        if self.time >= self.next_state {
            self.next_state += 0.05;
            for i in 0..2 {
                let mut b = Vec::new();
                self.g[i].mp_local_state().encode(&mut b);
                assert_eq!(b.len(), SHIP_STATE_LEN);
                if self.rand() >= self.loss {
                    let at = self.time + LATENCY + self.rand() * 0.03;
                    self.wire.push((at, i, Packet::State(b)));
                }
            }
        }
        for i in 0..2 {
            for e in self.g[i].mp_take_events() {
                let mut b = Vec::new();
                e.encode(&mut b);
                if self.hold_events[i] {
                    self.held.push((i, b));
                } else {
                    self.wire.push((self.time + LATENCY, i, Packet::Event(b)));
                }
            }
        }
        let now = self.time;
        let mut k = 0;
        while k < self.wire.len() {
            if self.wire[k].0 > now {
                k += 1;
                continue;
            }
            let (_, from, p) = self.wire.remove(k);
            let to = 1 - from;
            match p {
                Packet::State(b) => self.g[to].mp_remote_state(from as u8, &ShipState::decode(&b).unwrap()),
                Packet::Event(b) => self.g[to].mp_apply(from as u8, &NetEvent::decode(&b).unwrap()),
            }
        }
    }

    fn release_held(&mut self) {
        for (i, b) in std::mem::take(&mut self.held) {
            self.wire.push((self.time + LATENCY, i, Packet::Event(b)));
        }
    }

    fn run(&mut self, secs: f32) {
        for _ in 0..(secs / DT).round() as usize {
            self.frame();
        }
    }

    /// Where game `viewer` draws player `p`'s ship.
    fn seen(&self, viewer: usize, p: u8) -> Option<ascent_engine::Object> {
        self.g[viewer].mp_remote_obj(p).and_then(|id| self.g[viewer].objects.get(id).copied())
    }

    /// Moves B's ship `dist` units in front of A's (within the room), still.
    fn b_in_front_of_a(&mut self, dist: f32) {
        let a = *self.g[0].player_object();
        let hit = self.g[0].sweep(usize::from(a.segment), a.pos, a.pos + a.orient.f * 200.0, 5.0);
        let d = dist.min((hit.pos - a.pos).len() - 8.0);
        assert!(d > 12.0, "no room in front of start 0: {d}");
        let pos = a.pos + a.orient.f * d;
        let b = &mut self.g[1];
        let seg = b.mine.find_segment(pos, Some(usize::from(a.segment))).expect("segment") as u16;
        let pid = b.player_id;
        let o = b.objects.get_mut(pid).unwrap();
        o.pos = pos;
        o.segment = seg;
        o.phys.velocity = Vec3::ZERO;
    }

    fn powerups(&self, i: usize, kind: u8) -> usize {
        self.g[i].objects.iter().filter(|(_, o)| o.kind == obj_type::POWERUP && o.id == kind && !o.is_dead()).count()
    }
}

#[test]
fn anarchy_level_setup() {
    let Some(m) = Match::new() else { return };
    for g in &m.g {
        assert!(g.mp_active());
        assert!(g.starts.len() >= 2, "{} starts", g.starts.len());
        assert!(!g.objects.iter().any(|(_, o)| o.kind == obj_type::ROBOT || o.kind == obj_type::CNTRLCEN || o.kind == obj_type::HOSTAGE));
        assert_eq!(g.mp_scores(), &[(0, 0), (0, 0)]);
    }
    // Each ship on its own start.
    let (a, b) = (m.g[0].player_object().pos, m.g[1].player_object().pos);
    assert!((a - m.g[0].starts[0].0).len() < 1e-3 && (b - m.g[1].starts[1].0).len() < 1e-3);
    assert!((a - b).len() > 1.0);
}

#[test]
fn remote_ship_appears_and_moves_smoothly() {
    let Some((err, _)) = fly_and_watch(0.0) else { return };
    // Told the lag, B draws A's ship where it is now rather than where it was.
    let Some((err_lag, speed)) = fly_and_watch(LATENCY) else { return };
    assert!(err_lag < err * 0.6 && err_lag < speed * 0.08 + 1.0, "with lag {err_lag}, without {err}");
}

/// A flies forward and turns while B watches; the mean distance between B's copy
/// and A's ship, and A's top speed.
fn fly_and_watch(lag: f32) -> Option<(f32, f32)> {
    let mut m = Match::new()?;
    m.g[1].mp_set_lag(0, lag);
    assert!(m.seen(1, 0).is_none());
    m.run(0.3);
    let s = m.seen(1, 0).expect("B sees A's ship");
    assert_eq!(s.kind, obj_type::PLAYER);
    assert!(matches!(s.render, ascent_engine::Render::Model { .. }));
    assert!((s.pos - m.g[0].player_object().pos).len() < 1.0);
    // A flies forward and turns; B's copy follows within the latency's worth of
    // travel and without jumps.
    m.input[0].thrust = vec3(0.0, 0.0, 1.0);
    m.input[0].rotate = vec3(0.0, 0.3, 0.0);
    let mut prev = m.seen(1, 0).unwrap().pos;
    let mut prev_a = m.g[0].player_object().pos;
    let (mut worst_err, mut worst_jump, mut top_speed, mut sum_err) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
    for f in 0..90 {
        m.frame();
        let a = *m.g[0].player_object();
        let s = m.seen(1, 0).unwrap();
        let speed = a.phys.velocity.len();
        top_speed = top_speed.max(speed);
        if f > 15 {
            worst_err = worst_err.max((s.pos - a.pos).len());
            sum_err += (s.pos - a.pos).len() / 74.0;
        }
        // Frame step of the copy against the real ship's.
        worst_jump = worst_jump.max((s.pos - prev).len() - (a.pos - prev_a).len());
        prev = s.pos;
        prev_a = a.pos;
    }
    println!("lag {lag}: top speed {top_speed:.1}, error mean {sum_err:.2} worst {worst_err:.2}, worst extra step {worst_jump:.2}");
    assert!(top_speed > 20.0, "A didn't fly: {top_speed}");
    assert!(worst_err < top_speed * 0.2 + 2.0, "copy lags {worst_err} at {top_speed}");
    assert!(worst_jump < 2.0, "copy jumps {worst_jump}");
    Some((sum_err, top_speed))
}

#[test]
fn shot_hits_decided_by_target_then_kill_and_respawn() {
    let Some(mut m) = Match::new() else { return };
    m.b_in_front_of_a(30.0);
    m.run(0.5);
    let sb = m.seen(0, 1).expect("A sees B");
    assert!((sb.pos - m.g[1].player_object().pos).len() < 1.0);

    // A fires; B's events are held: the hit is B's machine's alone.
    m.hold_events[1] = true;
    m.input[0].fire_primary = true;
    m.run(0.1);
    m.input[0].fire_primary = false;
    m.run(0.6);
    let b_shields = m.g[1].player.shields;
    assert!(b_shields < 100.0, "B not hit: {b_shields}");
    assert_eq!(m.g[0].player.shields, 100.0, "A hurt");
    assert_eq!(m.seen(0, 1).unwrap().shields, 100.0, "A decided B's damage");
    assert!(m.held.iter().any(|(_, b)| matches!(NetEvent::decode(b), Some(NetEvent::Damage { target: 1, from: 0, .. }))));
    m.hold_events[1] = false;
    m.release_held();
    m.run(0.3);
    let seen = m.seen(0, 1).unwrap().shields;
    assert!((seen - b_shields).abs() < 0.01, "A sees B at {seen}, B has {b_shields}");

    // The kill: B on its last shield points.
    m.g[1].player.shields = 3.0;
    // B carries its two starting concussion missiles (MISSILE_1 powerups when it dies).
    let eggs_before = (m.powerups(0, 10), m.powerups(1, 10));
    m.input[0].fire_primary = true;
    m.run(0.1);
    m.input[0].fire_primary = false;
    m.run(0.6);
    assert!(m.g[1].player.dead, "B survived");
    for i in 0..2 {
        assert_eq!(m.g[i].mp_scores(), &[(1, 0), (0, 1)], "scores on {i}");
    }
    assert_eq!(m.seen(0, 1).unwrap().kind, obj_type::GHOST);

    // Blown up after 2 s (its concussion missiles drop, on both machines), back
    // after 5 s at a start (not invulnerable: Descent 1 clears it on every new ship).
    m.run(2.0);
    assert!(m.g[1].player_exploded());
    assert!(matches!(m.seen(0, 1).unwrap().render, ascent_engine::Render::None));
    assert_eq!(m.powerups(1, 10), eggs_before.1 + 2, "B's drop");
    assert_eq!(m.powerups(0, 10), eggs_before.0 + 2, "B's drop on A");
    m.run(3.5);
    let b = &m.g[1];
    assert!(!b.player.dead && b.player.invulnerable <= 0.0, "B not respawned, or invulnerable");
    assert!(b.starts.iter().any(|s| (s.0 - b.player_object().pos).len() < 5.0));
    assert_eq!(b.player.lives, 3, "a life lost in anarchy");
    m.run(0.4);
    let s = m.seen(0, 1).unwrap();
    assert_eq!(s.kind, obj_type::PLAYER);
    assert!(matches!(s.render, ascent_engine::Render::Model { .. }));
    assert!((s.pos - m.g[1].player_object().pos).len() < 2.0);
    assert!(m.g[0].mp_remote(1).and_then(|r| r.state).is_some_and(|s| s.flags & ship_flags::INVULNERABLE == 0));

    // A suicide costs a kill.
    m.g[0].damage_player(500.0);
    m.run(0.5);
    for i in 0..2 {
        assert_eq!(m.g[i].mp_scores(), &[(0, 1), (0, 1)], "scores on {i}");
    }
}

#[test]
fn single_player_has_no_match() {
    let Some(d) = load("gamedata", "registered") else { return };
    let (t, hog) = tables(&d);
    let mut g = game(&t, &hog, &level_names(&hog)[0]);
    assert!(!g.mp_active() && g.mp_scores().is_empty());
    assert!(g.objects.iter().any(|(_, o)| o.kind == obj_type::ROBOT));
    g.mp_apply(1, &NetEvent::Death { player: 1, killer: 0 });
    g.step(&Input { fire_primary: true, ..Default::default() }, 0.5);
    assert!(g.mp_take_events().is_empty());
}

#[test]
fn old_states_are_ignored() {
    let Some(mut m) = Match::new() else { return };
    m.run(0.3);
    let mut s = m.g[0].mp_local_state();
    s.time_ms = s.time_ms.wrapping_sub(200);
    s.pos[0] += 30.0;
    let before = m.seen(1, 0).unwrap().pos;
    m.g[1].mp_remote_state(0, &s);
    m.g[1].step(&Input::default(), 1.0 / 60.0);
    assert!((m.seen(1, 0).unwrap().pos - before).len() < 1.0);
}

// ---------------------------------------------------------------------- wire formats

fn state() -> ShipState {
    let r = vec3(0.6, 0.0, -0.8);
    let u = vec3(0.0, 1.0, 0.0);
    let f = r.cross(u);
    ShipState {
        segment: 123,
        pos: [10.5, -200.25, 3000.0],
        orient: [[r.x, r.y, r.z], [u.x, u.y, u.z], [f.x, f.y, f.z]],
        vel: [1.0, -2.5, 60.0],
        rotvel: [0.1, -0.25, 0.0],
        flags: ship_flags::THRUSTING | ship_flags::INVULNERABLE,
        weapon: 0x12,
        shields: 87,
        time_ms: 0xdead_beef,
    }
}

#[test]
fn ship_state_round_trip() {
    let s = state();
    let mut b = Vec::new();
    s.encode(&mut b);
    assert_eq!(b.len(), SHIP_STATE_LEN);
    assert!(b.len() <= 64);
    let d = ShipState::decode(&b).unwrap();
    assert_eq!((d.segment, d.pos, d.vel, d.flags, d.weapon, d.shields, d.time_ms), (s.segment, s.pos, s.vel, s.flags, s.weapon, s.shields, s.time_ms));
    for k in 0..3 {
        for j in 0..3 {
            assert!((d.orient[k][j] - s.orient[k][j]).abs() < 1e-3, "orient {:?} vs {:?}", d.orient, s.orient);
        }
        assert!((d.rotvel[k] - s.rotvel[k]).abs() < 1e-3);
    }
    assert!(ShipState::decode(&b[..SHIP_STATE_LEN - 1]).is_none());
}

fn events() -> Vec<NetEvent> {
    vec![
        NetEvent::Fire { weapon: 0x20 | 3, pos: [1.0, 2.0, 3.0], dir: [0.0, 0.0, 1.0], segment: 7, shot_id: 65535 },
        NetEvent::Damage { target: 1, from: 0, amount: 12.5, weapon: 255 },
        NetEvent::Death { player: 1, killer: 1 },
        NetEvent::Respawn { player: 7, start: 3 },
        NetEvent::Powerup { kind: 11, segment: 900, pos: [-1.0, 0.5, 100.0], picked: true },
        NetEvent::Chat { text: "taco é".into() },
        NetEvent::Score { player: 2, kills: -3, deaths: 400 },
    ]
}

#[test]
fn net_event_round_trip() {
    for e in events() {
        let mut b = Vec::new();
        e.encode(&mut b);
        assert!(b.len() <= 64 || matches!(e, NetEvent::Chat { .. }));
        assert_eq!(NetEvent::decode(&b), Some(e.clone()), "{b:?}");
        for n in 0..b.len() {
            assert!(NetEvent::decode(&b[..n]).is_none(), "{e:?} cut at {n}");
        }
    }
    // Long chat is cut at a character boundary.
    let mut b = Vec::new();
    NetEvent::Chat { text: "é".repeat(150) }.encode(&mut b);
    assert!(matches!(NetEvent::decode(&b), Some(NetEvent::Chat { text }) if text.len() == 200));
}

#[test]
fn garbage_never_panics() {
    let mut x: u32 = 0x1234_5678;
    let mut next = || {
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        x
    };
    let mut valid = Vec::new();
    for e in events() {
        let mut b = Vec::new();
        e.encode(&mut b);
        valid.push(b);
    }
    let mut s = Vec::new();
    state().encode(&mut s);
    valid.push(s);
    for i in 0..200_000 {
        let mut b: Vec<u8> = if i % 2 == 0 {
            let n = (next() % 80) as usize;
            (0..n).map(|_| next() as u8).collect()
        } else {
            // A valid message with a few bytes flipped.
            let mut b = valid[(next() as usize) % valid.len()].clone();
            for _ in 0..1 + next() % 3 {
                let k = (next() as usize) % b.len();
                b[k] ^= next() as u8 | 1;
            }
            b
        };
        if i % 7 == 0 {
            b.truncate((next() as usize) % (b.len() + 1));
        }
        let _ = NetEvent::decode(&b);
        if let Some(s) = ShipState::decode(&b) {
            assert!(s.pos.iter().chain(s.vel.iter()).all(|v| v.is_finite()));
            assert!(s.orient.iter().flatten().all(|v| v.is_finite()));
        }
    }
}
