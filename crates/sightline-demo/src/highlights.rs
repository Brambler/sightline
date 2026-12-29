//! The highlight finder: a scan of a parsed [`Timeline`] that lists the
//! moments worth filming, best first (research §19.11).
//!
//! It is a plain function over the timeline that returns plain data: no UI,
//! no Bevy, nothing serialised, and no new field in [`Timeline`], so the demo
//! cache doesn't change. Everything comes from what the timeline already
//! stores: kills, each player's alive and airborne state per tick, and the
//! rounds with their winners.
//!
//! One [`Moment`] is one player's run of kills in one round, with every
//! [`Tag`] those kills earned. Which kills count:
//!
//! - Only kills with a player as attacker and as victim, from different
//!   teams. Team kills, suicides, world damage and the bomb never count
//!   (awpy names the weapon `world` or `planted_c4` for the last two).
//! - Only kills from the round going live (the end of freeze time) up to and
//!   including the tick the round was decided, so a kill in freeze time or
//!   after the round ended is left out. Kills in the demo can land there.
//!
//! Tags (decision of 2026-12-05, `docs/research.md` §19.11):
//!
//! | Tag | Rule |
//! |---|---|
//! | [`Tag::Ace`] | 5 enemies killed in the round |
//! | [`Tag::FourK`], [`Tag::ThreeK`] | exactly 4, exactly 3 |
//! | [`Tag::Clutch`] | last of their team alive against 2 or more, the round is won, and they killed someone after that |
//! | [`Tag::Quick`] | 2 or more kills within [`QUICK_SECONDS`] |
//! | [`Tag::Collateral`] | 2 kills on the same tick |
//! | [`Tag::Jump`] | the killer was off the ground at a kill |
//! | [`Tag::Knife`], [`Tag::Zeus`] | a kill with a knife, or with the Zeus |
//!
//! A moment's range is what a POV shot can show: [`LEAD_SECONDS`] before the
//! first kill (no earlier than the round going live or the player's spawn) to
//! [`TAIL_SECONDS`] after the last, or the tick before the player dies. Its
//! kills, tags and range come only from kills before the player's death in
//! that round (a kill on the death tick, or a grenade's after it, is left out).
//!
//! Ranking is by [`Moment::score`] (tier plus stacked bonuses, [`WEIGHTS`]),
//! then earlier tick, then player, so the order is the same every run.

use std::collections::{BTreeMap, BTreeSet};

use sightline_core::Tick;

use crate::timeline::{KillEvent, RoundSpan, Team, Timeline};

/// Enemies one player must kill in a round for an ace.
pub const ACE_KILLS: usize = 5;
/// Kills this close together (seconds, inclusive) are a quick multi-kill.
pub const QUICK_SECONDS: f64 = 3.0;
/// A moment starts this long before its first kill.
pub const LEAD_SECONDS: f64 = 3.0;
/// A moment ends this long after its last kill.
pub const TAIL_SECONDS: f64 = 1.5;
/// Enemies alive (at least) when the last of a team starts a clutch.
pub const CLUTCH_MIN_ENEMIES: usize = 2;
/// awpy's name for the Zeus x27 in a kill (`weapons.rs`: `CWeaponTaser` is
/// `taser`; not seen in the demos checked, research §19.11).
pub const ZEUS_WEAPON: &str = "taser";
/// Whether a run of kills that earned only Jump, Knife or Zeus (and nothing
/// that makes a multi-kill) is a moment of its own. On by owner's plan row
/// "Knife · 1 kill"; they rank last.
pub const LONE_MINOR_TAGS: bool = true;

/// What a moment is. Declared strongest first: the order is the display
/// order, and a moment's tags are sorted by it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Tag {
    Ace,
    FourK,
    Clutch,
    ThreeK,
    Collateral,
    Quick,
    Jump,
    Knife,
    Zeus,
}

impl Tag {
    /// Every tag, strongest first.
    pub const ALL: [Tag; 9] = [
        Tag::Ace,
        Tag::FourK,
        Tag::Clutch,
        Tag::ThreeK,
        Tag::Collateral,
        Tag::Quick,
        Tag::Jump,
        Tag::Knife,
        Tag::Zeus,
    ];

    /// The short name shown on a row or a filter chip.
    pub fn label(self) -> &'static str {
        match self {
            Tag::Ace => "Ace",
            Tag::FourK => "4k",
            Tag::Clutch => "Clutch",
            Tag::ThreeK => "3k",
            Tag::Collateral => "Collateral",
            Tag::Quick => "Quick",
            Tag::Jump => "Jump kill",
            Tag::Knife => "Knife",
            Tag::Zeus => "Zeus",
        }
    }

    /// Tags that are only an extra on a kill, not a multi-kill.
    fn is_minor(self) -> bool {
        matches!(self, Tag::Jump | Tag::Knife | Tag::Zeus)
    }
}

/// The one weight table: per tag, its tier (what a moment is worth when
/// this is its best tag) and its bonus (added for every tag it has).
/// Tiers are further apart than every bonus added together
/// ([`MAX_BONUS`]), so a stronger tier always ranks above a weaker one
/// however many tags the weaker has stacked. Change the numbers here.
pub const WEIGHTS: [(Tag, u32, u32); 9] = [
    // (tag, tier, bonus)
    (Tag::Ace, 7000, 0),
    (Tag::FourK, 6000, 0),
    (Tag::Clutch, 5000, 100),
    (Tag::ThreeK, 4000, 0),
    (Tag::Collateral, 3000, 150),
    (Tag::Quick, 2000, 100),
    (Tag::Jump, 1000, 100),
    (Tag::Knife, 0, 100),
    (Tag::Zeus, 0, 100),
];

/// A clutch's bonus grows by this much per enemy it was against, up to
/// [`MAX_CLUTCH_ENEMIES`].
pub const CLUTCH_PER_ENEMY: u32 = 40;
pub const MAX_CLUTCH_ENEMIES: u8 = 5;

/// The most bonus points a moment can have: every tag, a clutch against
/// [`MAX_CLUTCH_ENEMIES`].
pub const MAX_BONUS: u32 = {
    let mut sum = CLUTCH_PER_ENEMY * MAX_CLUTCH_ENEMIES as u32;
    let mut i = 0;
    while i < WEIGHTS.len() {
        sum += WEIGHTS[i].2;
        i += 1;
    }
    sum
};

fn tier(tag: Tag) -> u32 {
    WEIGHTS.iter().find(|w| w.0 == tag).map_or(0, |w| w.1)
}

fn bonus(tag: Tag) -> u32 {
    WEIGHTS.iter().find(|w| w.0 == tag).map_or(0, |w| w.2)
}

/// One player's run of kills in one round.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Moment {
    /// Index into [`Timeline::players`].
    pub player: u16,
    pub team: Team,
    /// [`RoundSpan::num`].
    pub round: i32,
    /// Indices into [`Timeline::kills`], in order. Never empty.
    pub kills: Vec<usize>,
    /// Sorted strongest first ([`Tag`]'s order). Never empty.
    pub tags: Vec<Tag>,
    /// For a [`Tag::Clutch`], the enemies alive when they became the last
    /// of their team.
    pub clutch_vs: Option<u8>,
    /// First tick a shot of this moment can show.
    pub start: i32,
    /// Last tick a shot of this moment can show.
    pub end: i32,
    pub score: u32,
}

impl Moment {
    /// The strongest tag: what the moment is called.
    pub fn headline(&self) -> Tag {
        self.tags[0]
    }

    pub fn has(&self, tag: Tag) -> bool {
        self.tags.contains(&tag)
    }

    /// Index of the first kill, in [`Timeline::kills`].
    pub fn first_kill(&self) -> usize {
        self.kills[0]
    }
}

/// Every moment in the demo, best first: by score, then earlier start, then
/// player, then round.
pub fn find(tl: &Timeline) -> Vec<Moment> {
    let mut out = Vec::new();
    // Rounds go forward and never share a tick. A round is counted only from
    // the tick after the last one counted was decided, and skipped when
    // nothing of it is left or its range is inverted (a repeat, an overlap,
    // one out of order), so each kill is credited to one round at most and
    // what is kept stays linear in the number of kills, whatever the file
    // says.
    let mut decided: Option<i32> = None;
    // The kills by tick, once (a stable sort: the file's order among kills
    // on one tick), so each round finds its own by binary search instead of
    // scanning every kill: rounds times kills grew quadratically.
    let mut by_tick: Vec<usize> = (0..tl.kills.len()).collect();
    by_tick.sort_by_key(|&i| tl.kills[i].tick);
    for round in &tl.rounds {
        let mut live = live_start(tl, round);
        if let Some(d) = decided {
            // Starts after the last round counted; a round that goes live
            // too early (no freeze end or start, so the demo's first tick)
            // keeps the kills after it.
            let Some(after) = d.checked_add(1) else { break };
            live = live.max(after);
        }
        if live > round.end_tick {
            continue;
        }
        decided = Some(round.end_tick);
        let from = by_tick.partition_point(|&i| tl.kills[i].tick < live);
        let to = by_tick.partition_point(|&i| tl.kills[i].tick <= round.end_tick);
        // In the file's order, as the moments were always built.
        let mut window = by_tick[from..to.max(from)].to_vec();
        window.sort_unstable();
        round_moments(tl, round, live, window, &mut out);
    }
    out.sort_by_key(|m| (std::cmp::Reverse(m.score), m.start, m.player, m.round));
    out
}

/// The tick a round goes live: the end of freeze time, else its start, else
/// the demo's first tick (a demo that starts mid-round).
fn live_start(tl: &Timeline, r: &RoundSpan) -> i32 {
    r.freeze_end_tick
        .or(r.start_tick)
        .or_else(|| tl.tick_range().map(|(lo, _)| lo.0 as i32))
        .unwrap_or(0)
}

/// `(attacker, victim)` of a kill that counts: two players on different
/// known teams, one not the other, not world damage or the bomb.
fn credited(k: &KillEvent) -> Option<(u16, u16)> {
    let (a, v) = (k.attacker?, k.victim?);
    let known = |t: Team| t != Team::None;
    (a != v
        && known(k.attacker_team)
        && known(k.victim_team)
        && k.attacker_team != k.victim_team
        && k.weapon != "world"
        && k.weapon != "planted_c4")
        .then_some((a, v))
}

/// awpy's own test for a melee kill (`datasets.rs`, `mark_knife_rounds`).
pub(crate) fn is_knife(weapon: &str) -> bool {
    weapon.contains("knife") || weapon.contains("bayonet")
}

fn side(team: Team) -> Option<usize> {
    match team {
        Team::T => Some(0),
        Team::Ct => Some(1),
        Team::None => None,
    }
}

/// A player who became the last of their team alive against enough enemies:
/// `(player, team, enemies, index of the kill that left them alone)`.
type Alone = (u16, Team, u8, usize);

/// Who was left alone against how many, from the players alive when the
/// round went live and the round's kills (all of them, team kills too).
fn lone_survivors(tl: &Timeline, live: i32, window: &[usize]) -> Vec<Alone> {
    let mut poses = Vec::new();
    tl.players_at(Tick::from_int(live), &mut poses);
    let mut alive: [BTreeSet<u16>; 2] = [BTreeSet::new(), BTreeSet::new()];
    for p in poses.iter().filter(|p| p.alive) {
        if let Some(s) = side(p.team) {
            alive[s].insert(p.player);
        }
    }
    let mut out = Vec::new();
    for &i in window {
        let k = &tl.kills[i];
        let (Some(v), Some(s)) = (k.victim, side(k.victim_team)) else {
            continue;
        };
        if !alive[s].remove(&v) || alive[s].len() != 1 {
            continue;
        }
        let enemies = alive[1 - s].len();
        if enemies >= CLUTCH_MIN_ENEMIES {
            let last = *alive[s].first().expect("one left");
            let team = if s == 0 { Team::T } else { Team::Ct };
            out.push((last, team, u8::try_from(enemies).unwrap_or(u8::MAX), i));
        }
    }
    out
}

/// The moments of round `r`, live from `live`, from `window`: the indices
/// of every kill of the round, from going live to the round being decided,
/// ascending.
fn round_moments(
    tl: &Timeline,
    r: &RoundSpan,
    live: i32,
    window: Vec<usize>,
    out: &mut Vec<Moment>,
) {
    let mut runs: BTreeMap<u16, Vec<usize>> = BTreeMap::new();
    for &i in &window {
        if let Some((a, _)) = credited(&tl.kills[i]) {
            runs.entry(a).or_default().push(i);
        }
    }
    if runs.is_empty() {
        return;
    }
    let alone: Vec<Alone> = lone_survivors(tl, live, &window)
        .into_iter()
        .filter(|a| r.winner != Team::None && a.1 == r.winner)
        .collect();
    for (player, kills) in runs {
        // A moment's shot is cut to the player's life, so only kills before
        // their death in this round count (not a grenade's or fire's kill
        // after it, nor a kill on the death tick itself).
        let death = window
            .iter()
            .map(|&i| &tl.kills[i])
            .filter(|k| k.victim == Some(player))
            .map(|k| k.tick)
            .min();
        let kills: Vec<usize> = kills
            .into_iter()
            .filter(|&i| death.is_none_or(|d| tl.kills[i].tick < d))
            .collect();
        let clutch = alone.iter().find(|a| a.0 == player).map(|a| (a.3, a.2));
        if let Some(m) = moment(tl, r, live, player, kills, clutch) {
            out.push(m);
        }
    }
}

/// The moment a player's run of kills makes, if it earned a tag.
/// `clutch` is `(index of the kill that left them alone, enemies then)`.
fn moment(
    tl: &Timeline,
    r: &RoundSpan,
    live: i32,
    player: u16,
    kills: Vec<usize>,
    clutch: Option<(usize, u8)>,
) -> Option<Moment> {
    let rate = tl.tick_rate();
    let of = |i: usize| &tl.kills[i];
    // And only kills inside the life the first one falls in, as recorded
    // (the shot's own cut); none left, no moment.
    let life = tl.life_at(player, Tick::from_int(of(*kills.first()?).tick));
    let kills: Vec<usize> = kills
        .into_iter()
        .filter(|&i| life.is_none_or(|l| of(i).tick <= l.end))
        .collect();
    if kills.is_empty() {
        return None;
    }
    let ticks: Vec<i32> = kills.iter().map(|&i| of(i).tick).collect();
    let victims: BTreeSet<u16> = kills.iter().filter_map(|&i| of(i).victim).collect();
    let mut tags = Vec::new();
    match victims.len() {
        n if n >= ACE_KILLS => tags.push(Tag::Ace),
        4 => tags.push(Tag::FourK),
        3 => tags.push(Tag::ThreeK),
        _ => {}
    }
    // Tick arithmetic is done in f64, which holds every i32 exactly, and
    // brought back with `as i32` (saturating), so no tick in a file can
    // overflow it.
    let quick = rate.ticks_in(QUICK_SECONDS);
    if ticks
        .windows(2)
        .any(|w| f64::from(w[1]) - f64::from(w[0]) <= quick)
    {
        tags.push(Tag::Quick);
    }
    if ticks.windows(2).any(|w| w[0] == w[1]) {
        tags.push(Tag::Collateral);
    }
    let clutch = clutch.filter(|&(after, _)| kills.iter().any(|&k| k > after));
    if clutch.is_some() {
        tags.push(Tag::Clutch);
    }
    let mut poses = Vec::new();
    let airborne = |tick: i32, poses: &mut Vec<_>| {
        tl.players_at(Tick::from_int(tick), poses);
        poses
            .iter()
            .any(|p: &crate::PlayerPose| p.player == player && p.airborne)
    };
    if ticks.iter().any(|&t| airborne(t, &mut poses)) {
        tags.push(Tag::Jump);
    }
    if kills.iter().any(|&i| is_knife(&of(i).weapon)) {
        tags.push(Tag::Knife);
    }
    if kills.iter().any(|&i| of(i).weapon == ZEUS_WEAPON) {
        tags.push(Tag::Zeus);
    }
    tags.sort();
    if tags.is_empty() || (!LONE_MINOR_TAGS && tags.iter().all(|t| t.is_minor())) {
        return None;
    }

    let clutch_vs = clutch.map(|c| c.1);
    let (first, last) = (ticks[0], ticks[ticks.len() - 1]);
    let floor = life.map_or(live, |l| live.max(l.start));
    let start = ((f64::from(first) - rate.ticks_in(LEAD_SECONDS)).round() as i32)
        .max(floor)
        .min(first);
    let mut end = (f64::from(last) + rate.ticks_in(TAIL_SECONDS)).round() as i32;
    if let Some(l) = life {
        end = end.min(l.end);
    }
    // Not into the next round's freeze time.
    if let Some(next) = r.official_end_tick {
        end = end.min(next.saturating_sub(1));
    }
    let end = end.max(last);
    let score = tier(tags[0])
        + tags.iter().map(|&t| bonus(t)).sum::<u32>()
        + clutch_vs.map_or(0, |n| {
            u32::from(n.min(MAX_CLUTCH_ENEMIES)) * CLUTCH_PER_ENEMY
        });
    Some(Moment {
        player,
        team: of(kills[0]).attacker_team,
        round: r.num,
        kills,
        tags,
        clutch_vs,
        start,
        end,
        score,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::timeline::{DemoInfo, NO_AGENT, Player, PlayerSample, STANDING_EYE};

    /// Players 0..5 are T, 5..10 are CT.
    fn team(p: u16) -> Team {
        if p < 5 { Team::T } else { Team::Ct }
    }

    fn round(num: i32, live: i32, end: i32, winner: Team) -> RoundSpan {
        RoundSpan {
            num,
            start_tick: Some(live - 100),
            freeze_end_tick: Some(live),
            end_tick: end,
            official_end_tick: Some(end + 400),
            winner,
        }
    }

    fn kill(tick: i32, attacker: Option<u16>, victim: u16, weapon: &str) -> KillEvent {
        KillEvent {
            tick,
            attacker,
            victim: Some(victim),
            attacker_team: attacker.map_or(Team::None, team),
            victim_team: team(victim),
            weapon: weapon.to_owned(),
            headshot: false,
        }
    }

    /// A made-up demo: ten players sampled every 10 ticks, dead from the
    /// tick a kill names them until the next round goes live.
    struct Scene {
        rounds: Vec<RoundSpan>,
        kills: Vec<KillEvent>,
        airborne: Vec<(u16, i32)>,
    }

    impl Scene {
        /// One round, live at 500, decided at 5000.
        fn new(winner: Team) -> Self {
            Self {
                rounds: vec![round(1, 500, 5000, winner)],
                kills: Vec::new(),
                airborne: Vec::new(),
            }
        }

        fn kill(mut self, tick: i32, a: u16, v: u16, weapon: &str) -> Self {
            self.kills.push(kill(tick, Some(a), v, weapon));
            self
        }

        fn ak(self, tick: i32, a: u16, v: u16) -> Self {
            self.kill(tick, a, v, "ak47")
        }

        fn round_of(&self, t: i32) -> Option<usize> {
            self.rounds
                .iter()
                .rposition(|r| r.freeze_end_tick.is_some_and(|f| f <= t))
        }

        fn build(&self) -> Timeline {
            let last = self.rounds.iter().map(|r| r.end_tick + 500).max().unwrap();
            let mut rows = Vec::new();
            for t in (0..=last).step_by(10) {
                for p in 0..10u16 {
                    let dead = self.kills.iter().any(|k| {
                        k.victim == Some(p)
                            && k.tick <= t
                            && self.round_of(k.tick) == self.round_of(t)
                    });
                    rows.push((
                        t,
                        PlayerSample {
                            player: p,
                            team: team(p),
                            alive: !dead,
                            pos: [0.0; 3],
                            pitch: 0.0,
                            yaw: 0.0,
                            body_yaw: 0.0,
                            agent: NO_AGENT,
                            weapon: crate::weapon::NO_WEAPON,
                            crouched: false,
                            airborne: self.airborne.contains(&(p, t)),
                            eye_height: STANDING_EYE,
                        },
                    ));
                }
            }
            let players = (0..10u32)
                .map(|i| Player {
                    name: format!("p{i}"),
                    steamid: Some(u64::from(i) + 1),
                    crosshair: None,
                })
                .collect();
            Timeline::new(
                DemoInfo::default(),
                players,
                rows,
                vec![],
                vec![],
                self.rounds.clone(),
            )
            .with_kills(self.kills.clone())
        }

        fn find(&self) -> Vec<Moment> {
            find(&self.build())
        }
    }

    /// A timeline with no player samples, ten players, and these rounds and
    /// kills (player 0, a T, on the CTs 5..10 in turn).
    fn bare(rounds: Vec<RoundSpan>, ticks: &[i32]) -> Timeline {
        let players = (0..10u32)
            .map(|i| Player {
                name: format!("p{i}"),
                steamid: Some(u64::from(i) + 1),
                crosshair: None,
            })
            .collect();
        let kills = ticks
            .iter()
            .enumerate()
            .map(|(i, &t)| kill(t, Some(0), 5 + (i % 5) as u16, "ak47"))
            .collect();
        Timeline::new(DemoInfo::default(), players, vec![], vec![], vec![], rounds)
            .with_kills(kills)
    }

    #[test]
    fn ticks_at_the_ends_of_i32_never_overflow() {
        let whole = RoundSpan {
            num: 1,
            start_tick: Some(i32::MIN),
            freeze_end_tick: Some(i32::MIN),
            end_tick: i32::MAX,
            official_end_tick: Some(i32::MIN),
            winner: Team::T,
        };
        for ticks in [
            [i32::MIN, i32::MIN, i32::MAX],
            [i32::MIN, i32::MAX, i32::MAX],
            [i32::MIN, 0, i32::MAX],
        ] {
            for official in [Some(i32::MIN), Some(i32::MAX), None] {
                let r = RoundSpan {
                    official_end_tick: official,
                    ..whole
                };
                let ms = find(&bare(vec![r], &ticks));
                assert_eq!(ms.len(), 1, "{ticks:?}");
                let m = &ms[0];
                assert!(m.has(Tag::ThreeK), "{ticks:?}: {m:?}");
                assert!(m.start <= ticks[0] && m.end >= ticks[2], "{ticks:?}: {m:?}");
            }
        }
    }

    #[test]
    fn every_kill_is_credited_to_one_round_at_most() {
        let ticks: Vec<i32> = (0..1000).map(|i| 1000 + i * 10).collect();
        let r = |live: i32, end: i32| RoundSpan {
            num: 1,
            start_tick: Some(live),
            freeze_end_tick: Some(live),
            end_tick: end,
            official_end_tick: Some(end),
            winner: Team::T,
        };
        let mut rounds = vec![r(500, 20_000)];
        // The same round again and again, rounds overlapping it, one inside
        // it, one inverted, and one out of order before it.
        rounds.extend(std::iter::repeat_n(r(500, 20_000), 2000));
        rounds.extend((1..500).map(|i| r(500 + i, 20_000 + i)));
        rounds.push(r(600, 700));
        rounds.push(r(30_000, 25_000));
        rounds.push(r(0, 400));
        let tl = bare(rounds, &ticks);
        let ms = find(&tl);
        let credited: usize = ms.iter().map(|m| m.kills.len()).sum();
        assert!(credited <= tl.kills.len(), "{credited} kill indices kept");
        assert_eq!(ms.len(), 1);
        assert_eq!(ms[0].kills.len(), 1000);
        // A later round that doesn't overlap still counts.
        let mut rounds = vec![r(500, 5_000), r(500, 5_000), r(5_001, 20_000)];
        rounds[2].num = 2;
        let ms = find(&bare(rounds, &ticks));
        assert_eq!(ms.len(), 2);
        let credited: usize = ms.iter().map(|m| m.kills.len()).sum();
        assert_eq!(credited, 1000);
    }

    /// Each round's kills are found by search, not by a pass over every kill
    /// per round: linear-ish in rounds plus kills, sorted or not (the cache
    /// builds a timeline whose kills nobody sorted).
    #[test]
    fn finding_moments_does_not_scan_every_kill_per_round() {
        let r = |num: i32| RoundSpan {
            num,
            start_tick: Some(num * 100),
            freeze_end_tick: Some(num * 100),
            end_tick: num * 100 + 99,
            official_end_tick: Some(num * 100 + 99),
            winner: Team::T,
        };
        let rounds: Vec<RoundSpan> = (0..20_000).map(r).collect();
        // Five kills a round, 100,000 in all: an ace each round.
        let ticks: Vec<i32> = (0..100_000).map(|i| (i / 5) * 100 + 10 + i % 5).collect();
        let mut tl = bare(rounds, &ticks);
        for reverse in [false, true] {
            if reverse {
                tl.kills.reverse();
            }
            let started = std::time::Instant::now();
            let ms = find(&tl);
            let took = started.elapsed();
            assert!(took < std::time::Duration::from_millis(500), "{took:?}");
            assert_eq!(ms.len(), 20_000, "reversed {reverse}");
            assert!(ms.iter().all(|m| m.kills.len() == 5 && m.has(Tag::Ace)));
        }
    }

    fn tags_of(ms: &[Moment], player: u16) -> Vec<Tag> {
        ms.iter()
            .find(|m| m.player == player)
            .map(|m| m.tags.clone())
            .unwrap_or_default()
    }

    /// `n` kills by player 0 on CT players 5.., `gap` ticks apart from 1000.
    fn run(n: u16, gap: i32) -> Scene {
        (0..n).fold(Scene::new(Team::T), |s, i| {
            s.ak(1000 + i32::from(i) * gap, 0, 5 + i)
        })
    }

    #[test]
    fn ace_is_five_enemies() {
        let ms = run(5, 300).find();
        assert_eq!(ms.len(), 1);
        assert_eq!(ms[0].tags, [Tag::Ace]);
        assert_eq!(ms[0].headline(), Tag::Ace);
        assert_eq!(ms[0].kills.len(), 5);
        assert_eq!((ms[0].player, ms[0].team, ms[0].round), (0, Team::T, 1));
    }

    #[test]
    fn four_and_three_kills_are_exclusive_tiers() {
        assert_eq!(tags_of(&run(4, 300).find(), 0), [Tag::FourK]);
        assert_eq!(tags_of(&run(3, 300).find(), 0), [Tag::ThreeK]);
        // Two kills far apart earn nothing at all.
        assert!(run(2, 300).find().is_empty());
        assert!(run(1, 300).find().is_empty());
    }

    #[test]
    fn quick_multi_kill_is_within_three_seconds() {
        let secs = TickRateTest::ticks(QUICK_SECONDS);
        // Exactly 3 s apart counts; one tick more does not.
        assert_eq!(tags_of(&run(2, secs).find(), 0), [Tag::Quick]);
        assert!(run(2, secs + 1).find().is_empty());
        // Any pair of the run counts: slow, then fast.
        let s = Scene::new(Team::T)
            .ak(1000, 0, 5)
            .ak(2000, 0, 6)
            .ak(2100, 0, 7);
        assert_eq!(tags_of(&s.find(), 0), [Tag::ThreeK, Tag::Quick]);
    }

    struct TickRateTest;
    impl TickRateTest {
        fn ticks(seconds: f64) -> i32 {
            sightline_core::TickRate::default().ticks_in(seconds) as i32
        }
    }

    #[test]
    fn collateral_is_two_kills_on_one_tick() {
        let s = Scene::new(Team::T).ak(1000, 0, 5).ak(1000, 0, 6);
        assert_eq!(tags_of(&s.find(), 0), [Tag::Collateral, Tag::Quick]);
        // Different tick, far apart: nothing.
        let s = Scene::new(Team::T).ak(1000, 0, 5).ak(2000, 0, 6);
        assert!(s.find().is_empty());
    }

    #[test]
    fn clutch_is_last_alive_against_two_and_won() {
        // CT kills T 1..=4, leaving player 0 against five CT; 0 kills two.
        let base = |winner| {
            Scene::new(winner)
                .ak(1000, 5, 1)
                .ak(1100, 5, 2)
                .ak(1200, 6, 3)
                .ak(1300, 6, 4)
                .ak(2000, 0, 5)
                .ak(2500, 0, 6)
        };
        let ms = base(Team::T).find();
        let m = ms.iter().find(|m| m.player == 0).unwrap();
        assert_eq!(m.tags, [Tag::Clutch]);
        assert_eq!(m.clutch_vs, Some(5));
        // The CT players' own kills (4 of T) are a 4k for player 5 + 6 as
        // two kills each: quick pairs only.
        assert_eq!(tags_of(&ms, 5), [Tag::Quick]);
        // The round is lost: no clutch, and two slow kills are nothing.
        assert!(
            !base(Team::Ct)
                .find()
                .iter()
                .any(|m| m.player == 0 || m.has(Tag::Clutch))
        );
    }

    #[test]
    fn a_clutch_needs_a_kill_after_and_two_enemies() {
        // 0 kills before the others die, then nothing: no moment.
        let s = Scene::new(Team::T)
            .ak(600, 0, 5)
            .ak(1000, 6, 1)
            .ak(1100, 6, 2)
            .ak(1200, 6, 3)
            .ak(1300, 6, 4);
        assert!(!s.find().iter().any(|m| m.player == 0));
        // A 1v1: the last enemy is not "two or more".
        let s = Scene::new(Team::T)
            .ak(600, 0, 5)
            .ak(650, 0, 6)
            .ak(700, 0, 7)
            .ak(750, 0, 8)
            .ak(1000, 9, 1)
            .ak(1100, 9, 2)
            .ak(1200, 9, 3)
            .ak(1300, 9, 4)
            .ak(2000, 0, 9);
        let ms = s.find();
        assert!(!ms.iter().any(|m| m.has(Tag::Clutch)));
        // 0 has five kills over the round: an ace, not a clutch.
        assert_eq!(tags_of(&ms, 0)[0], Tag::Ace);
    }

    #[test]
    fn the_clutching_team_is_the_one_that_won_even_when_ct() {
        // Sides swap between halves: here CT's player 9 is alone against
        // five T and the CT win.
        let s = Scene::new(Team::Ct)
            .ak(1000, 0, 5)
            .ak(1100, 0, 6)
            .ak(1200, 1, 7)
            .ak(1300, 1, 8)
            .ak(2000, 9, 0)
            .ak(2600, 9, 1);
        let ms = s.find();
        let m = ms.iter().find(|m| m.player == 9).unwrap();
        assert_eq!((m.tags.clone(), m.clutch_vs), (vec![Tag::Clutch], Some(5)));
        assert_eq!(m.team, Team::Ct);
    }

    #[test]
    fn jump_kill_needs_the_attacker_off_the_ground() {
        let mut s = Scene::new(Team::T).ak(1000, 0, 5);
        assert!(s.find().is_empty());
        s.airborne.push((0, 1000));
        // Someone else airborne at that tick doesn't count.
        s.airborne.push((1, 1000));
        let ms = s.find();
        assert_eq!(ms.len(), 1);
        assert_eq!(ms[0].tags, [Tag::Jump]);
    }

    #[test]
    fn knife_and_zeus_are_tags() {
        let s = Scene::new(Team::T).kill(1000, 0, 5, "knife_survival_bowie");
        assert_eq!(tags_of(&s.find(), 0), [Tag::Knife]);
        let s = Scene::new(Team::T).kill(1000, 0, 5, "bayonet");
        assert_eq!(tags_of(&s.find(), 0), [Tag::Knife]);
        let s = Scene::new(Team::T).kill(1000, 0, 5, ZEUS_WEAPON);
        assert_eq!(tags_of(&s.find(), 0), [Tag::Zeus]);
        // Stacked on a multi-kill, they are extra tags, not a second moment.
        let s = Scene::new(Team::T)
            .ak(1000, 0, 5)
            .ak(1100, 0, 6)
            .kill(1200, 0, 7, "knife")
            .kill(1300, 0, 8, ZEUS_WEAPON);
        let ms = s.find();
        assert_eq!(ms.len(), 1);
        assert_eq!(ms[0].tags, [Tag::FourK, Tag::Quick, Tag::Knife, Tag::Zeus]);
    }

    #[test]
    fn team_kills_world_kills_and_the_bomb_never_count() {
        let team_kill = |s: Scene| s.ak(1000, 0, 1).ak(1050, 0, 2).ak(1100, 0, 3);
        assert!(team_kill(Scene::new(Team::T)).find().is_empty());
        // Suicide, fall damage (awpy: weapon world, attacker the victim).
        let s = Scene::new(Team::T).kill(1000, 0, 0, "world");
        assert!(s.find().is_empty());
        // No attacker: the bomb, or the world.
        let mut s = Scene::new(Team::T);
        s.kills.push(kill(1000, None, 5, "planted_c4"));
        s.kills.push(kill(1050, None, 6, "world"));
        assert!(s.find().is_empty());
        // A team kill in the middle of a run is not a kill of the run.
        let s = Scene::new(Team::T)
            .ak(1000, 0, 5)
            .ak(1050, 0, 1)
            .ak(1100, 0, 6)
            .ak(2000, 0, 7);
        assert_eq!(s.find()[0].kills.len(), 3);
        assert_eq!(s.find()[0].tags, [Tag::ThreeK, Tag::Quick]);
        // A grenade or fire kill with a player behind it does count.
        let s = Scene::new(Team::T)
            .kill(1000, 0, 5, "hegrenade")
            .kill(1050, 0, 6, "inferno");
        assert_eq!(tags_of(&s.find(), 0), [Tag::Quick]);
    }

    #[test]
    fn kills_after_the_round_or_in_freeze_time_dont_count() {
        // Live at 500, decided at 5000. Two kills inside, one before live,
        // one after the decision: only the two count, a quick pair.
        let s = Scene::new(Team::T)
            .ak(400, 0, 5)
            .ak(1000, 0, 6)
            .ak(1050, 0, 7)
            .ak(5001, 0, 8);
        let ms = s.find();
        assert_eq!(ms.len(), 1);
        assert_eq!(ms[0].kills.len(), 2);
        assert_eq!(ms[0].tags, [Tag::Quick]);
        // The deciding kill, on the decision tick itself, does count.
        let s = Scene::new(Team::T)
            .ak(500, 0, 5)
            .ak(2000, 0, 6)
            .ak(5000, 0, 7);
        assert_eq!(s.find()[0].kills.len(), 3);
        assert_eq!(s.find()[0].tags, [Tag::ThreeK]);
    }

    #[test]
    fn rounds_are_separate_runs() {
        // Two kills in round 1 and two in round 2 by the same player are
        // two runs of two, not a 4k.
        let mut s = Scene::new(Team::T).ak(1000, 0, 5).ak(1050, 0, 6);
        s.rounds.push(round(2, 7000, 9000, Team::T));
        let s = s.ak(7500, 0, 7).ak(7550, 0, 8);
        let ms = s.find();
        assert_eq!(ms.len(), 2);
        assert!(
            ms.iter()
                .all(|m| m.tags == [Tag::Quick] && m.kills.len() == 2)
        );
        let rounds: Vec<i32> = {
            let mut r: Vec<_> = ms.iter().map(|m| m.round).collect();
            r.sort_unstable();
            r
        };
        assert_eq!(rounds, [1, 2]);
        // Kills between a round's end and the next round going live are in
        // neither round.
        let mut s = Scene::new(Team::T).ak(1000, 0, 5);
        s.rounds.push(round(2, 7000, 9000, Team::T));
        let s = s.ak(6500, 0, 6);
        assert!(s.find().is_empty());
    }

    #[test]
    fn a_moment_runs_three_seconds_before_to_one_and_a_half_after() {
        let (lead, tail) = (
            TickRateTest::ticks(LEAD_SECONDS),
            TickRateTest::ticks(TAIL_SECONDS),
        );
        let s = Scene::new(Team::T).ak(2000, 0, 5).ak(2100, 0, 6);
        let m = &s.find()[0];
        assert_eq!((m.start, m.end), (2000 - lead, 2100 + tail));
        // Not before the round goes live.
        let s = Scene::new(Team::T).ak(600, 0, 5).ak(650, 0, 6);
        assert_eq!(s.find()[0].start, 500);
    }

    #[test]
    fn a_moment_stops_the_tick_before_the_player_dies() {
        let s = Scene::new(Team::T)
            .ak(2000, 0, 5)
            .ak(2100, 0, 6)
            .ak(2150, 5, 0);
        let ms = s.find();
        let m = ms.iter().find(|m| m.player == 0).unwrap();
        assert_eq!(m.end, 2149);
    }

    /// A POV or follow shot of a moment is cut to the player's life, so a
    /// moment holds only kills before the player's death in that round (a
    /// grenade's kill after it, or a kill on the death tick, is left out),
    /// and its range never runs past the tick before the death.
    #[test]
    fn a_moment_holds_only_kills_its_player_lives_to_see() {
        assert_eq!(sightline_core::TickRate::default().ticks_in(1.0), 64.0);
        // Player 0's moments, each checked to end before the death at `death`
        // with every kill before it.
        let of_player_0 = |s: Scene, death: i32| {
            let tl = s.build();
            let ms: Vec<Moment> = find(&tl).into_iter().filter(|m| m.player == 0).collect();
            for m in &ms {
                assert!(m.end < death, "{m:?}");
                assert!(m.kills.iter().all(|&i| tl.kills[i].tick < death), "{m:?}");
            }
            ms
        };
        // Kills at 1000, dies at 1020, the HE kills at 1064: one kill in
        // the life, so no quick pair and no moment for player 0.
        let s = Scene::new(Team::T)
            .ak(1000, 0, 5)
            .ak(1020, 6, 0)
            .kill(1064, 0, 7, "hegrenade");
        assert!(of_player_0(s, 1020).is_empty());
        // Two kills in the life make the moment; the HE's doesn't join it.
        let s = Scene::new(Team::T)
            .ak(1000, 0, 5)
            .ak(1010, 0, 8)
            .ak(1020, 6, 0)
            .kill(1064, 0, 7, "hegrenade");
        let ms = of_player_0(s, 1020);
        assert_eq!(ms.len(), 1, "{ms:?}");
        assert_eq!(ms[0].kills.len(), 2, "{ms:?}");
        assert_eq!(ms[0].tags, [Tag::Quick]);
        assert_eq!(ms[0].end, 1019);
        // A kill on the death tick itself (a trade) can't be shown either.
        let s = Scene::new(Team::T)
            .ak(1000, 0, 5)
            .ak(1020, 0, 8)
            .ak(1020, 6, 0);
        assert!(of_player_0(s, 1020).is_empty());
    }

    #[test]
    fn ranking_puts_ace_over_4k_over_clutch_over_3k_and_so_on() {
        // Round 1: an ace by 0. Round 2: a 4k by 1. Round 3: a clutch by 9.
        // Round 4: a 3k by 2. Round 5: collateral by 3. Round 6: quick by 4.
        // Round 7: a jump kill by 0. Round 8: a knife kill by 1.
        let mut s = Scene::new(Team::T);
        s.rounds.clear();
        for n in 0..8 {
            s.rounds
                .push(round(n + 1, 1000 + n * 10000, 5000 + n * 10000, Team::T));
        }
        let at = |n: i32, d: i32| 1500 + n * 10000 + d;
        for i in 0..5 {
            s = s.ak(at(0, i * 300), 0, 5 + i as u16);
        }
        for i in 0..4 {
            s = s.ak(at(1, i * 300), 1, 5 + i as u16);
        }
        s = s
            .ak(at(2, 0), 5, 1)
            .ak(at(2, 100), 5, 2)
            .ak(at(2, 200), 6, 3)
            .ak(at(2, 300), 6, 4)
            .ak(at(2, 900), 0, 5)
            .ak(at(2, 1500), 0, 6);
        for i in 0..3 {
            s = s.ak(at(3, i * 300), 2, 5 + i as u16);
        }
        s = s.ak(at(4, 0), 3, 5).ak(at(4, 0), 3, 6);
        s = s.ak(at(5, 0), 4, 5).ak(at(5, 100), 4, 6);
        s = s.ak(at(6, 0), 0, 5);
        s.airborne.push((0, at(6, 0)));
        s = s.kill(at(7, 0), 1, 5, "knife");
        let ms = s.find();
        let order: Vec<(i32, Tag)> = ms.iter().map(|m| (m.round, m.headline())).collect();
        // The player-5/6 kills in round 3 make their own quick pairs, which
        // rank with the quick moments: check the strong tiers first.
        let strong: Vec<_> = order
            .iter()
            .copied()
            .filter(|(_, t)| !matches!(t, Tag::Quick | Tag::Jump | Tag::Knife))
            .collect();
        assert_eq!(
            strong,
            [
                (1, Tag::Ace),
                (2, Tag::FourK),
                (3, Tag::Clutch),
                (4, Tag::ThreeK),
                (5, Tag::Collateral),
            ]
        );
        // Scores never go up down the list, and the minor tags rank last.
        assert!(ms.windows(2).all(|w| w[0].score >= w[1].score));
        assert_eq!(order.last().unwrap(), &(8, Tag::Knife));
    }

    #[test]
    fn stacked_bonuses_never_lift_a_weaker_tier_over_a_stronger_one() {
        // Tiers sorted strongest first, and every gap beats all the bonus
        // points one moment can carry.
        let tiers: Vec<u32> = Tag::ALL.iter().map(|&t| tier(t)).collect();
        assert!(tiers.windows(2).all(|w| w[0] >= w[1]));
        for pair in tiers.windows(2) {
            if pair[0] != pair[1] {
                assert!(pair[0] - pair[1] > MAX_BONUS, "{pair:?} vs {MAX_BONUS}");
            }
        }
        // A 3k with every tag it can stack still ranks under a lone clutch.
        let stacked = tier(Tag::ThreeK)
            + [
                Tag::Collateral,
                Tag::Quick,
                Tag::Jump,
                Tag::Knife,
                Tag::Zeus,
            ]
            .iter()
            .map(|&t| bonus(t))
            .sum::<u32>();
        assert!(stacked < tier(Tag::Clutch));
        // The table lists the tags in the enum's order.
        assert_eq!(WEIGHTS.map(|w| w.0), Tag::ALL);
    }

    #[test]
    fn ties_break_by_earlier_start_then_player() {
        // Two identical quick pairs (players 1 and 0) at the same ticks,
        // then one earlier.
        let s = Scene::new(Team::T)
            .ak(3000, 1, 5)
            .ak(3050, 1, 6)
            .ak(3000, 0, 7)
            .ak(3050, 0, 8)
            .ak(2000, 2, 9)
            .ak(2050, 2, 5);
        let ms = s.find();
        assert!(ms.iter().all(|m| m.score == ms[0].score));
        assert_eq!(ms.iter().map(|m| m.player).collect::<Vec<_>>(), [2, 0, 1]);
        // And the same every time.
        assert_eq!(ms, s.find());
    }

    #[test]
    fn an_empty_timeline_has_no_moments() {
        assert!(find(&Timeline::default()).is_empty());
        assert!(Scene::new(Team::T).find().is_empty());
    }
}
