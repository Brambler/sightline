//! Where players go over a stretch of the demo, for an add-on (research
//! §28.6): positions and aim in as few rows as describe them. It reads the
//! demo and nothing else, so the user's playhead and view stay where they
//! are, whatever they are doing.
//!
//! A row is left out only where a straight line between the rows around it
//! misses nothing: at every tick in between, the player is within
//! [`Reach`] of it. So rows come closer together by themselves where
//! somebody turns, stops or peeks, and around the kills the reach is
//! smaller still.

use sightline_core::Tick;
use sightline_demo::{KillEvent, Timeline};
use sightline_remote::{
    MAX_TRACK_ROWS, MAX_TRACK_SECONDS, PlayerTrack, Refusal, RefusalKind as K, Track, TrackAsk,
};

use super::dispatch::{Ctx, bad, in_demo, player_index, refuse, team};
use super::moments::kill_info;

/// How far from the line between two rows a player may be.
#[derive(Clone, Copy)]
struct Reach {
    /// Source units.
    pos: f64,
    /// Degrees of pitch, and of yaw.
    angle: f64,
}

const USUAL: Reach = Reach {
    pos: 24.0,
    angle: 10.0,
};
const NEAR_KILL: Reach = Reach {
    pos: 8.0,
    angle: 4.0,
};
/// Seconds before and after a kill that count as near it.
const NEAR: f64 = 0.5;

/// Tick, x, y, z of the eyes, pitch, yaw: whole units and degrees.
type Row = [i64; 6];

/// One player alive at one tick, as the demo has them.
#[derive(Clone, Copy)]
struct At {
    tick: i64,
    eyes: [f64; 3],
    pitch: f64,
    /// Counted on from the tick before, so it never jumps at 180.
    yaw: f64,
}

/// The short way round, (-180, 180].
fn turn(deg: f64) -> f64 {
    let d = deg.rem_euclid(360.0);
    if d > 180.0 { d - 360.0 } else { d }
}

impl At {
    fn row(&self) -> Row {
        let [x, y, z] = self.eyes.map(|v| v.round() as i64);
        let [pitch, yaw] = [self.pitch, self.yaw].map(|v| v.round() as i64);
        [self.tick, x, y, z, pitch, yaw]
    }

    /// How far it is off the line from `a` to `b`, as a share of what
    /// `reach` allows: over 1 is too far. Read as the reader reads the rows,
    /// rounded.
    fn off(&self, a: &Row, b: &Row, reach: Reach) -> f64 {
        let share = (self.tick - a[0]) as f64 / (b[0] - a[0]).max(1) as f64;
        let on = |i: usize| a[i] as f64 + (b[i] - a[i]) as f64 * share;
        let d = [
            self.eyes[0] - on(1),
            self.eyes[1] - on(2),
            self.eyes[2] - on(3),
        ];
        let angle = (self.pitch - on(4)).abs().max((self.yaw - on(5)).abs());
        (d[0].hypot(d[1]).hypot(d[2]) / reach.pos).max(angle / reach.angle)
    }
}

/// The rows that describe `life`, `keep` (indices into it) among them.
/// `None` when that takes more than `most`.
fn rows(
    life: &[At],
    keep: &[usize],
    reach: impl Fn(i64) -> Reach,
    most: usize,
) -> Option<Vec<Row>> {
    let last = life.len().checked_sub(1)?;
    let mut kept: Vec<usize> = keep.iter().copied().chain([0, last]).collect();
    kept.sort_unstable();
    kept.dedup();
    // Each stretch is split where it is furthest off, until none is.
    let mut todo: Vec<(usize, usize)> = kept.windows(2).map(|w| (w[0], w[1])).collect();
    while let Some((a, b)) = todo.pop() {
        if kept.len() > most {
            return None;
        }
        let (ra, rb) = (life[a].row(), life[b].row());
        let worst = (a + 1..b)
            .map(|i| (i, life[i].off(&ra, &rb, reach(life[i].tick))))
            .max_by(|x, y| x.1.total_cmp(&y.1));
        if let Some((i, off)) = worst
            && off > 1.0
        {
            kept.push(i);
            todo.extend([(a, i), (i, b)]);
        }
    }
    (kept.len() <= most).then(|| {
        kept.sort_unstable();
        kept.into_iter().map(|i| life[i].row()).collect()
    })
}

/// The stretch asked for, and whose.
fn asked(q: &TrackAsk, cx: &Ctx, tl: &Timeline) -> Result<(i64, i64, Option<Vec<u16>>), Refusal> {
    let moment = match q.moment {
        None => None,
        Some(n) => Some(cx.all_moments().get(n as usize).ok_or_else(|| {
            Refusal::coded(K::NotFound, "no_moment", format!("There is no moment {n}."))
        })?),
    };
    let from = q.from.or(moment.map(|m| i64::from(m.start)));
    let to = q.to.or(moment.map(|m| i64::from(m.end)));
    let (Some(from), Some(to)) = (from, to) else {
        return bad("track", "Give a moment, or from and to.");
    };
    if from >= to {
        return bad("track", "from must be before to.");
    }
    in_demo(tl, from as f64)?;
    in_demo(tl, to as f64)?;
    let mut players = q
        .players
        .iter()
        .map(|p| player_index(tl, *p))
        .collect::<Result<Vec<_>, _>>()?;
    if let Some(m) = moment.filter(|_| players.is_empty()) {
        players.push(m.player);
        players.extend(m.kills.iter().filter_map(|&k| tl.kills[k].victim));
    }
    players.sort_unstable();
    players.dedup();
    Ok((from, to, (!players.is_empty()).then_some(players)))
}

fn too_much<T>(what: String) -> Result<T, Refusal> {
    refuse(K::Refused, "stretch", what)
}

pub fn track(q: &TrackAsk, cx: &Ctx) -> Result<Track, Refusal> {
    let tl = cx.demo()?;
    let (from, to, who) = asked(q, cx, tl)?;
    let hz = tl.tick_rate().hz();
    let most = tl.tick_rate().ticks_in(f64::from(MAX_TRACK_SECONDS));
    if (to - from) as f64 > most {
        return too_much(format!(
            "That is {:.0} seconds; one reply covers up to {MAX_TRACK_SECONDS}.",
            (to - from) as f64 / hz
        ));
    }
    let listed = |p: Option<u16>| p.is_some_and(|p| who.as_ref().is_none_or(|w| w.contains(&p)));
    let kills: Vec<&KillEvent> = (tl.kills.iter())
        .filter(|k| (from..=to).contains(&i64::from(k.tick)))
        .filter(|k| listed(k.attacker) || listed(k.victim))
        .collect();
    let near = (NEAR * hz) as i64;
    let reach = |t: i64| {
        let close = (kills.iter()).any(|k| (i64::from(k.tick) - t).abs() <= near);
        if close { NEAR_KILL } else { USUAL }
    };

    // Everybody's lives in the stretch, tick by tick.
    let mut lives: Vec<(u16, Option<sightline_remote::Team>, Vec<At>)> = Vec::new();
    let mut open: Vec<Option<usize>> = vec![None; tl.players.len()];
    let mut poses = Vec::new();
    for t in from..=to {
        tl.players_at(Tick::new(t as f64), &mut poses);
        let mut alive = vec![false; open.len()];
        for p in poses.iter().filter(|p| p.alive && listed(Some(p.player))) {
            let i = usize::from(p.player);
            let Some(slot) = open.get_mut(i) else {
                continue;
            };
            alive[i] = true;
            // Sides are swapped without anybody dying.
            let side = team(p.team);
            let life = match *slot {
                Some(l) if lives[l].1 == side => l,
                _ => {
                    lives.push((p.player, side, Vec::new()));
                    lives.len() - 1
                }
            };
            *slot = Some(life);
            let so_far = &mut lives[life].2;
            let yaw = match so_far.last() {
                Some(before) => before.yaw + turn(p.angles.yaw - before.yaw),
                None => turn(p.angles.yaw),
            };
            so_far.push(At {
                tick: t,
                eyes: p.eye(),
                pitch: p.angles.pitch,
                yaw,
            });
        }
        for (slot, alive) in open.iter_mut().zip(alive) {
            if !alive {
                *slot = None;
            }
        }
    }

    let mut left = MAX_TRACK_ROWS;
    let mut players = Vec::new();
    for (player, team, life) in &lives {
        // The kills are rows of their own.
        let ticks = (kills.iter())
            .filter(|k| k.attacker == Some(*player) || k.victim == Some(*player))
            .map(|k| i64::from(k.tick));
        let keep: Vec<usize> = ticks
            .filter_map(|t| life.binary_search_by_key(&t, |a| a.tick).ok())
            .collect();
        let Some(rows) = rows(life, &keep, reach, left) else {
            return too_much(format!(
                "There is more movement in that stretch than one reply holds ({MAX_TRACK_ROWS} \
                 rows)."
            ));
        };
        left -= rows.len();
        players.push(PlayerTrack {
            player: *player,
            team: *team,
            rows,
        });
    }
    players.sort_by_key(|p| (p.player, p.rows.first().map(|r| r[0])));
    Ok(Track {
        guard: cx.guard(),
        from,
        to,
        columns: ["tick", "x", "y", "z", "pitch", "yaw"]
            .map(str::to_owned)
            .to_vec(),
        players,
        kills: kills.into_iter().map(|k| kill_info(tl, k)).collect(),
        precision: format!(
            "Eye positions. Between two rows a player is never more than {} units or {} degrees \
             off the straight line; within {NEAR} s of a kill, {} units or {} degrees. Yaw \
             counts on past 180 or -180 instead of jumping. A player's rows end where they die \
             or change sides.",
            USUAL.pos, USUAL.angle, NEAR_KILL.pos, NEAR_KILL.angle
        ),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A player who walks, stops and turns, and once looks 90 degrees left
    /// for 6 ticks.
    fn life() -> Vec<At> {
        let mut x = 0.0;
        (0..1000)
            .map(|t: i32| {
                x += if (300..500).contains(&t) { 0.0 } else { 3.9 };
                let sway = 30.0 * (f64::from(t) / 40.0).sin();
                let peek = if (400..406).contains(&t) { 90.0 } else { 0.0 };
                At {
                    tick: 5000 + i64::from(t),
                    eyes: [x, sway, 64.0],
                    pitch: 2.0,
                    // Around the back, where the demo's angle wraps.
                    yaw: 175.0 + sway / 2.0 + peek,
                }
            })
            .collect()
    }

    /// Where the reader of the rows believes the player is.
    fn read(rows: &[Row], tick: i64) -> ([f64; 3], f64) {
        let i = rows
            .partition_point(|r| r[0] <= tick)
            .clamp(1, rows.len() - 1);
        let (a, b) = (rows[i - 1], rows[i]);
        let s = (tick - a[0]) as f64 / (b[0] - a[0]) as f64;
        let on = |k: usize| a[k] as f64 * (1.0 - s) + b[k] as f64 * s;
        ([on(1), on(2), on(3)], on(5))
    }

    #[test]
    fn between_two_rows_nobody_is_further_off_than_it_says() {
        let life = life();
        let reach = |t: i64| {
            if (5600..5700).contains(&t) {
                NEAR_KILL
            } else {
                USUAL
            }
        };
        let rows = rows(&life, &[650], reach, 500).unwrap();
        assert!(rows.len() < 120, "{} rows", rows.len());
        assert_eq!((rows[0][0], rows[rows.len() - 1][0]), (5000, 5999));
        assert!(rows.iter().any(|r| r[0] == 5650), "asked for");
        for at in &life {
            let (p, yaw) = read(&rows, at.tick);
            let off = ((p[0] - at.eyes[0]).powi(2) + (p[1] - at.eyes[1]).powi(2)).sqrt();
            let r = reach(at.tick);
            assert!(off <= r.pos, "tick {}: {off}", at.tick);
            let a = (yaw - at.yaw).abs();
            assert!(a <= r.angle, "tick {}: {a} degrees", at.tick);
        }
        // The look aside is there, though it lasts 6 ticks.
        assert!(rows.iter().any(|r| (5400..5406).contains(&r[0])));
    }

    #[test]
    fn too_many_rows_are_refused_and_one_tick_is_one_row() {
        assert!(rows(&life(), &[], |_| USUAL, 5).is_none());
        assert!(rows(&life(), &[], |_| USUAL, 1).is_none());
        assert_eq!(rows(&life()[..1], &[0], |_| USUAL, 1).unwrap().len(), 1);
        assert!(rows(&[], &[], |_| USUAL, 9).is_none());
    }
}
