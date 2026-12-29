//! Victim impact shots, the demo's side: what a [`Timeline`] knows about one
//! kill, as the [`Scene`] that `sightline_core::impact` places a camera in,
//! and which kill of a [`Moment`] is worth such a shot.
//!
//! Plain functions over the timeline, nothing serialised and no new field in
//! it, so the demo cache doesn't change.

use sightline_core::Tick;
use sightline_core::bvh::Bvh;
use sightline_core::impact::{Scene, Stand};

use crate::highlights::{Moment, ZEUS_WEAPON, is_knife};
use crate::timeline::{EffectKind, KillEvent, PlayerPose, Timeline};

/// Approximate radius of a smoke, Source units (visual only).
pub const SMOKE_RADIUS: f64 = 144.0;
/// The victim's speed is measured over this many ticks before their last
/// living one: [`PlayerPose::velocity`] looks either side of a tick and is
/// zero across a death.
const SPEED_TICKS: i32 = 8;
/// Ticks between the samples of [`Scene::lead_up`].
const LEAD_STEP: usize = 4;
/// How far before the kill the victim's last living tick is looked for.
const LIVING_TICKS: i32 = 8;
/// Further than this within [`SPEED_TICKS`] is a teleport, not a speed.
const TELEPORT: f64 = 256.0;

/// The kill of `victim` on exactly `tick`, as an index into
/// [`Timeline::kills`].
pub fn kill_at(tl: &Timeline, tick: i32, victim: u16) -> Option<usize> {
    let from = tl.kills.partition_point(|k| k.tick < tick);
    tl.kills[from..]
        .iter()
        .take_while(|k| k.tick == tick)
        .position(|k| k.victim == Some(victim))
        .map(|i| from + i)
}

/// Whether the kill came along a line from the killer to the victim: not the
/// world, the bomb, a grenade, fire or a suicide.
pub fn has_shot_line(k: &KillEvent) -> bool {
    // awpy's names (`stats.rs`, `is_utility_weapon`), and the grenades that
    // kill by hitting someone.
    const NO_LINE: [&str; 10] = [
        "world",
        "planted_c4",
        "hegrenade",
        "inferno",
        "molotov",
        "incgrenade",
        "incendiary",
        "flashbang",
        "smokegrenade",
        "decoy",
    ];
    k.attacker.is_some() && k.attacker != k.victim && !NO_LINE.iter().any(|w| k.weapon.contains(w))
}

/// What the demo knows about kill `k`, for a shot from `before` seconds
/// ahead of it that may last until `last` (where the body is gone or the
/// round over). `None` for a kill without a victim, or when the demo has no
/// living sample of them right before it.
pub fn scene<'a>(
    tl: &Timeline,
    k: usize,
    before: f64,
    last: i32,
    walls: Option<&'a Bvh>,
    aspect: f64,
) -> Option<Scene<'a>> {
    let kill = tl.kills.get(k)?;
    let victim = kill.victim?;
    let mut poses = Vec::new();
    let mut pose = |player: u16, tick: i32| {
        tl.players_at(Tick::from_int(tick), &mut poses);
        alive(&poses, player)
    };
    let (at, body) = (1..=LIVING_TICKS).find_map(|back| {
        let t = kill.tick.checked_sub(back)?;
        Some((t, pose(victim, t)?))
    })?;
    let life = tl.life_at(victim, Tick::from_int(at))?;
    let rate = tl.tick_rate();

    let earlier = at.saturating_sub(SPEED_TICKS).max(life.start);
    let velocity = pose(victim, earlier)
        .filter(|_| earlier < at)
        .map(|p| std::array::from_fn(|i| body.pos[i] - p.pos[i]))
        .filter(|d: &[f64; 3]| d.iter().map(|v| v * v).sum::<f64>() < TELEPORT * TELEPORT)
        .map_or([0.0; 3], |d| {
            d.map(|v| v * rate.hz() / f64::from(at - earlier))
        });

    let start = (kill.tick)
        .saturating_sub(rate.ticks_in(before).round() as i32)
        .max(life.start);
    let lead_up = (start..at)
        .step_by(LEAD_STEP)
        .filter_map(|t| Some(stand(t, &pose(victim, t)?)))
        .collect();

    let killer = kill
        .attacker
        .filter(|_| has_shot_line(kill))
        .and_then(|a| pose(a, at))
        .map(|p| p.eye());
    tl.players_at(Tick::from_int(at), &mut poses);
    Some(Scene {
        kill: kill.tick,
        rate,
        first: life.start,
        last,
        victim: stand(at, &body),
        lead_up,
        velocity,
        airborne: body.airborne,
        facing: body.angles.yaw,
        killer,
        others: poses
            .iter()
            .filter(|p| p.alive && p.player != victim)
            .map(|p| p.pos)
            .collect(),
        smokes: tl
            .effects_at(Tick::from_int(kill.tick))
            .filter(|e| e.kind == EffectKind::Smoke)
            .map(|e| (e.pos.map(f64::from), SMOKE_RADIUS))
            .collect(),
        walls,
        aspect,
    })
}

fn alive(poses: &[PlayerPose], player: u16) -> Option<PlayerPose> {
    poses
        .iter()
        .find(|p| p.player == player && p.alive)
        .copied()
}

fn stand(tick: i32, p: &PlayerPose) -> Stand {
    Stand {
        tick: f64::from(tick),
        feet: p.pos,
        eye: p.eye_height,
    }
}

/// The kill of `m` most worth an impact shot, as an index into
/// [`Timeline::kills`]: a Zeus or knife kill, else a headshot, else any other
/// shot; the last of its kind. At most one per moment, and `None` when all of
/// its kills were grenades or fire.
pub fn suggest(tl: &Timeline, m: &Moment) -> Option<usize> {
    m.kills
        .iter()
        .filter_map(|&i| {
            let k = tl.kills.get(i)?;
            (k.victim.is_some() && has_shot_line(k)).then_some((worth(k), k.tick, i))
        })
        .max()
        .map(|(_, _, i)| i)
}

fn worth(k: &KillEvent) -> u8 {
    if k.weapon == ZEUS_WEAPON || is_knife(&k.weapon) {
        2
    } else {
        u8::from(k.headshot)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::timeline::{
        AreaEffect, DemoInfo, NO_AGENT, Player, PlayerSample, STANDING_EYE, Team,
    };

    const KILL: i32 = 200;

    fn sample(player: u16, tick: i32) -> PlayerSample {
        // 0 the killer, 1 the victim running along +y, 2 a bystander.
        let pos = match player {
            0 => [-500.0, 0.0, 0.0],
            1 => [0.0, 2.0 * tick as f32, 16.0],
            _ => [300.0, 300.0, 0.0],
        };
        PlayerSample {
            player,
            team: if player == 0 { Team::T } else { Team::Ct },
            alive: player != 1 || (20..KILL).contains(&tick),
            pos,
            pitch: 0.0,
            yaw: 30.0,
            body_yaw: 0.0,
            agent: NO_AGENT,
            weapon: crate::weapon::NO_WEAPON,
            crouched: false,
            airborne: player == 1,
            eye_height: STANDING_EYE,
        }
    }

    fn event(tick: i32, attacker: Option<u16>, victim: u16, weapon: &str) -> KillEvent {
        KillEvent {
            tick,
            attacker,
            victim: Some(victim),
            attacker_team: Team::T,
            victim_team: Team::Ct,
            weapon: weapon.to_owned(),
            headshot: false,
        }
    }

    fn timeline(kills: Vec<KillEvent>) -> Timeline {
        let rows = (0..=400)
            .flat_map(|t| (0..3).map(move |p| (t, sample(p, t))))
            .collect();
        let players = (0..3)
            .map(|i| Player {
                name: format!("p{i}"),
                // A bot: impact shots need no SteamID.
                steamid: None,
                crosshair: None,
            })
            .collect();
        let effect = |kind, start_tick, end_tick| AreaEffect {
            kind,
            team: Team::T,
            start_tick,
            end_tick,
            pos: [10.0, 20.0, 0.0],
        };
        let effects = vec![
            effect(EffectKind::Smoke, 100, 300),
            effect(EffectKind::Smoke, 0, 150),
            effect(EffectKind::Fire, 100, 300),
        ];
        Timeline::new(DemoInfo::default(), players, rows, vec![], effects, vec![]).with_kills(kills)
    }

    fn of(weapon: &str, attacker: Option<u16>, before: f64) -> Scene<'static> {
        let tl = timeline(vec![event(KILL, attacker, 1, weapon)]);
        scene(&tl, 0, before, 380, None, 16.0 / 9.0).unwrap()
    }

    #[test]
    fn a_scene_is_read_from_the_last_living_tick() {
        let s = of("ak47", Some(0), 0.5);
        assert_eq!((s.kill, s.first, s.last), (KILL, 20, 380));
        assert_eq!(s.victim.tick, 199.0);
        assert_eq!(s.victim.feet, [0.0, 398.0, 16.0]);
        // Two units a tick along +y, though the pose at the death says zero.
        let hz = s.rate.hz();
        assert!((s.velocity[1] - 2.0 * hz).abs() < 1e-6, "{:?}", s.velocity);
        assert_eq!((s.velocity[0], s.velocity[2]), (0.0, 0.0));
        assert!(s.airborne);
        assert_eq!(s.facing, 30.0);
        assert_eq!(s.killer.unwrap()[0], -500.0);
        assert!(s.killer.unwrap()[2] > 60.0, "the eye, not the feet");
        assert_eq!(s.others.len(), 2, "the killer and the bystander");
        assert_eq!(s.smokes, vec![([10.0, 20.0, 0.0], SMOKE_RADIUS)]);
        // The lead-up starts where the shot does and ends before the kill.
        let first = f64::from(KILL) - (0.5 * hz).round();
        assert_eq!(s.lead_up[0].tick, first);
        assert!(s.lead_up.windows(2).all(|w| w[1].tick - w[0].tick == 4.0));
        assert!(s.lead_up.last().unwrap().tick < 199.0);
    }

    #[test]
    fn the_lead_up_stays_inside_the_victims_life() {
        let s = of("ak47", Some(0), 100.0);
        assert_eq!(s.lead_up[0].tick, 20.0);
        assert!(s.lead_up.iter().all(|b| b.feet[1] > 0.0));
    }

    #[test]
    fn only_shots_have_a_line() {
        for w in ["ak47", "taser", "knife_karambit", "awp"] {
            assert!(of(w, Some(0), 0.5).killer.is_some(), "{w}");
        }
        for w in ["hegrenade", "inferno", "planted_c4", "world", "molotov"] {
            assert!(of(w, Some(0), 0.5).killer.is_none(), "{w}");
        }
        assert!(of("ak47", None, 0.5).killer.is_none());
        assert!(of("ak47", Some(1), 0.5).killer.is_none(), "a suicide");
    }

    #[test]
    fn no_scene_without_a_living_victim() {
        let mut gone = event(KILL, Some(0), 1, "ak47");
        gone.victim = None;
        // Long dead at 300, and no such kill as the last.
        let tl = timeline(vec![gone, event(300, Some(0), 1, "ak47")]);
        for k in 0..3 {
            assert!(scene(&tl, k, 0.5, 380, None, 1.0).is_none(), "{k}");
        }
    }

    #[test]
    fn two_deaths_on_one_tick_are_told_apart() {
        let tl = timeline(vec![
            event(100, Some(0), 1, "ak47"),
            event(KILL, Some(0), 1, "awp"),
            event(KILL, Some(0), 2, "awp"),
        ]);
        assert_eq!(kill_at(&tl, KILL, 1), Some(1));
        assert_eq!(kill_at(&tl, KILL, 2), Some(2));
        assert_eq!(kill_at(&tl, KILL, 0), None);
        assert_eq!(kill_at(&tl, KILL + 1, 1), None);
    }

    #[test]
    fn the_suggestion_is_one_strong_kill() {
        let head = |tick, weapon: &str| KillEvent {
            headshot: true,
            ..event(tick, Some(0), 1, weapon)
        };
        let ak = |tick| event(tick, Some(0), 1, "ak47");
        let pick = |kills: Vec<KillEvent>| {
            let m = Moment {
                player: 0,
                team: Team::T,
                round: 1,
                kills: (0..kills.len()).collect(),
                tags: vec![crate::highlights::Tag::ThreeK],
                clutch_vs: None,
                start: 0,
                end: 400,
                score: 1,
            };
            suggest(&timeline(kills), &m)
        };
        assert_eq!(pick(vec![ak(10), ak(20), ak(30)]), Some(2));
        assert_eq!(pick(vec![ak(10), head(20, "ak47"), ak(30)]), Some(1));
        let zeus = event(10, Some(0), 1, ZEUS_WEAPON);
        assert_eq!(pick(vec![zeus, head(20, "ak47"), ak(30)]), Some(0));
        let knife = event(10, Some(0), 1, "knife_butterfly");
        assert_eq!(pick(vec![knife, head(20, "ak47")]), Some(0));
        let fire = event(30, Some(0), 1, "inferno");
        assert_eq!(pick(vec![ak(10), fire.clone()]), Some(0));
        assert_eq!(pick(vec![fire]), None);
    }
}
