//! The reactor and the self-destruct countdown (track E) on real level data.

use ascent_engine::api::Event;
use ascent_engine::Input;
use ascent_formats::gamedata::obj_type;

mod common;
use common::*;

#[test]
fn countdown_runs_and_the_mine_blows() {
    for d in datasets() {
        let (t, hog) = tables(&d);
        let names = level_names(&hog);
        let mut g = game(&t, &hog, &names[0]);
        let id = g.reactor.id.expect("level 1 has a reactor");
        g.difficulty = 1; // rookie: 45 s
        let lives = g.player.lives;
        g.damage_reactor(id, 1e6);
        assert_eq!(g.reactor.countdown, Some(0.0), "{}", d.name);
        assert_eq!(g.reactor.total, 45.0);
        let input = Input::default();
        let (mut sounds, mut blew, mut ended, mut shown) = (Vec::new(), false, None, false);
        for _ in 0..60 * 30 {
            g.step(&input, 1.0 / 30.0);
            shown |= g.hud().countdown == 30;
            for e in g.drain_events() {
                match e {
                    Event::Sound { id, .. } => sounds.push(id),
                    Event::MineBlewUp => blew = true,
                    Event::LevelEnd { bonus, .. } => ended = Some(bonus),
                    _ => {}
                }
            }
            if blew {
                break;
            }
        }
        let at = g.time;
        assert!(shown, "{}: the HUD showed T-30 s", d.name);
        for s in [114, 113, 100, 105, 109, 33, 32] {
            assert!(sounds.contains(&s), "{}: sound {s} in {:?}", d.name, sounds);
        }
        assert!(blew, "{}: the mine blew", d.name);
        let bonus = ended.expect("the level ended");
        assert!(at > 49.0 && at < 50.0, "{}: ended at {at}", d.name);
        assert_eq!(bonus.total, 0, "{}: no bonus for dying in the blast", d.name);
        assert_eq!(g.player.lives, lives - 1);
    }
}

#[test]
fn a_hit_reactor_shoots_back() {
    for d in datasets() {
        let (t, hog) = tables(&d);
        let names = level_names(&hog);
        let mut g = game(&t, &hog, &names[0]);
        let id = g.reactor.id.expect("level 1 has a reactor");
        let r = *g.objects.get(id).unwrap();
        let center = g.mine.segs[usize::from(r.segment)].center;
        let pid = g.player_id;
        let p = g.objects.get_mut(pid).unwrap();
        p.pos = center;
        p.segment = r.segment;
        g.damage_reactor(id, 1.0);
        let input = Input::default();
        let mut shots = 0;
        for _ in 0..3 * 30 {
            g.step(&input, 1.0 / 30.0);
            shots += g.objects.iter().filter(|(_, o)| o.kind == obj_type::WEAPON && o.id == 6).count();
            g.drain_events().for_each(drop);
        }
        assert!(shots > 0, "{}: the reactor fired", d.name);
        assert!(g.reactor.countdown.is_none());
    }
}
