//! The map's swinging doors (`CPropDoorRotating`) in a demo: where each
//! stands, how it is turned, and when it isn't there (research §38, doors).
//!
//! Read in a pass of its own over the demo and never kept on disk: the
//! timeline and its cache know nothing of doors.
//!
//! Every round makes new entities at the same places, and an entity's number
//! can come back for another door. So a door is known by where it stands.
//!
//! All or nothing: a door that isn't in the list is one that isn't there, so
//! with any doubt [`read`] fails instead of leaving one out.

use std::collections::{BTreeMap, HashSet};
use std::path::Path;

use anyhow::{Result, anyhow, ensure};
use awpy::{Context, FieldValue, Parser};

const CLASS: &str = "CPropDoorRotating";
/// Who recorded a demo that holds the whole map (`CDemoFileHeader`'s
/// `client_name`). One from a player's own view lacks what was out of sight.
const WHOLE_MAP: &str = "SourceTV Demo";

/// One door, by place, over the whole demo.
#[derive(Clone, Debug, PartialEq)]
pub struct Door {
    /// Where it is hinged, Source units.
    pub at: [f32; 3],
    /// When it is there, in order.
    stretches: Vec<Stretch>,
}

/// From the first tick it is there to the last.
#[derive(Clone, Debug, PartialEq)]
struct Stretch {
    first: i32,
    last: i32,
    /// Yaw in degrees, not wrapped, at each tick where it changed and the
    /// one before; between them a straight line. Two at one tick: a new door
    /// has taken the old one's place, which is no swing.
    turns: Vec<(i32, f64)>,
}

impl Door {
    /// Its yaw in degrees at a tick, not wrapped. `None` while it isn't there.
    pub fn yaw_at(&self, tick: f64) -> Option<f64> {
        let i = self
            .stretches
            .partition_point(|s| f64::from(s.first) <= tick);
        let s = &self.stretches[i.checked_sub(1)?];
        // The next tick is the first without it.
        if tick >= f64::from(s.last) + 1.0 {
            return None;
        }
        let i = s.turns.partition_point(|t| f64::from(t.0) <= tick);
        let (from, a) = s.turns[i.checked_sub(1)?];
        let Some(&(to, b)) = s.turns.get(i) else {
            return Some(a);
        };
        let part = (tick - f64::from(from)) / f64::from(to - from);
        Some(a + (b - a) * part)
    }
}

/// One door in one tick.
#[derive(Clone, Copy, Debug)]
struct Seen {
    tick: i32,
    /// The entity's number and how often that was given out.
    id: (i32, u32),
    at: [f32; 3],
    yaw: f32,
}

/// Every door of a demo, by place. Takes seconds.
pub fn read(demo: &Path) -> Result<Vec<Door>> {
    let awpy = |e| anyhow!("awpy doors: {e}");
    let parser = Parser::from_file(demo).map_err(awpy)?;
    let header = parser.file_header().map_err(awpy)?;
    ensure!(
        header.client_name.as_deref() == Some(WHOLE_MAP),
        "the demo may not hold the whole map"
    );
    let only: HashSet<&str> = HashSet::from([CLASS]);
    let parts = parser.map_segments(true, |segment| {
        let (mut ticks, mut seen, mut clear) = (Vec::new(), Vec::new(), true);
        let on_tick = |c: &Context| {
            ticks.push(c.tick());
            clear &= look(c, &mut seen).is_some();
        };
        match segment {
            None => parser.run_to_end_filtered(&only, on_tick)?,
            Some((start, end)) => parser.decode_segment(start, end, &only, on_tick)?,
        }
        Ok((ticks, seen, clear))
    });
    let (mut ticks, mut seen) = (Vec::new(), Vec::new());
    for (t, s, clear) in parts.map_err(awpy)? {
        ensure!(clear, "a door in the demo can't be read");
        ticks.extend(t);
        seen.extend(s);
    }
    sort_out(ticks, &seen)
}

/// `None` when a door is there and can't be read, or CS2 has no such class
/// any more.
fn look(c: &Context, seen: &mut Vec<Seen>) -> Option<()> {
    let fields = c.serializers().get(CLASS)?;
    let key = |f: &str| fields.resolve_field_key(&format!("CBodyComponent.m_skeletonInstance.{f}"));
    let origin = ["X", "Y", "Z"].map(|x| {
        (
            key(&format!("m_vecOrigin.m_cell{x}")),
            key(&format!("m_vecOrigin.m_vec{x}")),
        )
    });
    let turned = key("m_angRotation");
    for (_, e) in c.entities().iter() {
        if e.class_name.as_ref() != CLASS {
            continue;
        }
        let mut at = [0.0; 3];
        for (v, (cell, rest)) in at.iter_mut().zip(origin) {
            let Some(FieldValue::F32(f)) = e.field_value(rest) else {
                return None;
            };
            // Cells of 512 units, and 32 is the map's middle.
            let cell: i64 = e.try_get(cell).ok()??;
            *v = (cell as f32 - 32.0) * 512.0 + f;
        }
        let Some(FieldValue::QAngle(a)) = e.field_value(turned) else {
            return None;
        };
        let (tick, id, yaw) = (c.tick(), (e.index, e.serial), a[1]);
        let whole = e.active && yaw.is_finite() && at.iter().all(|v| v.is_finite());
        seen.push(whole.then_some(Seen { tick, id, at, yaw })?);
    }
    Some(())
}

/// `ticks` are all the demo has, so that a door that is missing in one can be
/// told from a tick that isn't there.
fn sort_out(mut ticks: Vec<i32>, seen: &[Seen]) -> Result<Vec<Door>> {
    ticks.sort_unstable();
    ticks.dedup();
    let mut places: BTreeMap<[i32; 3], Vec<Seen>> = BTreeMap::new();
    for s in seen {
        let place = s.at.map(|v| (v * 8.0).round() as i32);
        places.entry(place).or_default().push(*s);
    }
    let mut doors = Vec::new();
    for mut all in places.into_values() {
        // Parts of the demo that were read side by side can share a tick.
        all.sort_by_key(|s| s.tick);
        let clash = |w: &[Seen]| w[0].tick == w[1].tick && w[0].yaw != w[1].yaw;
        ensure!(!all.windows(2).any(clash), "two doors stand in one place");
        all.dedup_by_key(|s| s.tick);
        let mut stretches: Vec<Stretch> = Vec::new();
        let mut yaw = f64::from(all[0].yaw);
        let mut id = all[0].id;
        for s in &all {
            let before = yaw;
            // The short way round from the last one.
            yaw += (f64::from(s.yaw) - before + 180.0).rem_euclid(360.0) - 180.0;
            let i = ticks.partition_point(|t| *t < s.tick);
            let previous = i.checked_sub(1).map(|i| ticks[i]);
            match stretches.last_mut().filter(|l| Some(l.last) == previous) {
                Some(l) => {
                    if (yaw - before).abs() > 1e-6 {
                        if l.turns.last().is_some_and(|t| t.0 != l.last) {
                            l.turns.push((l.last, before));
                        }
                        if s.id != id {
                            l.turns.push((s.tick, before));
                        }
                        l.turns.push((s.tick, yaw));
                    }
                    l.last = s.tick;
                }
                None => stretches.push(Stretch {
                    first: s.tick,
                    last: s.tick,
                    turns: vec![(s.tick, yaw)],
                }),
            }
            id = s.id;
        }
        let at = all[0].at;
        doors.push(Door { at, stretches });
    }
    Ok(doors)
}

/// Doors for tests elsewhere: at `at`, one `(tick, yaw)` for every tick it is
/// there, in a demo with every tick in `ticks`.
pub fn made_up(at: [f32; 3], ticks: std::ops::RangeInclusive<i32>, yaws: &[(i32, f32)]) -> Door {
    let seen: Vec<_> = yaws
        .iter()
        .map(|&(tick, yaw)| Seen {
            tick,
            id: (1, 1),
            at,
            yaw,
        })
        .collect();
    sort_out(ticks.collect(), &seen).unwrap().remove(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    const AT: [f32; 3] = [100.5, -20.25, 8.0];

    #[test]
    fn a_door_swings_in_a_straight_line_and_stays() {
        // Shut at -180 until tick 10, then 3 degrees a tick to -210, which
        // the demo writes as 150.
        let yaws: Vec<_> = (1..=40)
            .map(|t| match t {
                ..=10 => (t, -180.0),
                11..=20 => (t, 180.0 - 3.0 * (t - 10) as f32),
                _ => (t, 150.0),
            })
            .collect();
        let d = made_up(AT, 1..=40, &yaws);
        assert_eq!(d.at, AT);
        let at = |t: f64| d.yaw_at(t).unwrap();
        assert_eq!(
            (at(1.0), at(10.0), at(20.0), at(40.9)),
            (-180.0, -180.0, -210.0, -210.0)
        );
        assert!((at(12.5) + 187.5).abs() < 1e-9, "{}", at(12.5));
        assert_eq!((d.yaw_at(0.5), d.yaw_at(41.0)), (None, None));
    }

    #[test]
    fn a_door_that_goes_comes_back_with_the_next_round() {
        let yaws: Vec<_> = (1..=60)
            .filter(|t| !(21..=40).contains(t))
            .map(|t| (t, if t <= 20 { 90.0 } else { 0.0 }))
            .collect();
        let d = made_up(AT, 1..=60, &yaws);
        assert_eq!(d.yaw_at(20.9), Some(90.0));
        assert_eq!((d.yaw_at(21.0), d.yaw_at(40.9)), (None, None));
        assert_eq!(d.yaw_at(41.0), Some(0.0));
    }

    /// Some demos have only every second tick: that is no gap, and a swing
    /// is no staircase.
    #[test]
    fn a_tick_the_demo_leaves_out_is_no_gap() {
        let seen: Vec<_> = (0..20)
            .map(|n| Seen {
                tick: n * 2,
                id: (1, 1),
                at: AT,
                yaw: 6.0 * n as f32,
            })
            .collect();
        let d = sort_out((0..20).map(|n| n * 2).collect(), &seen);
        let d = d.unwrap().remove(0);
        assert_eq!(d.stretches.len(), 1);
        assert_eq!(d.yaw_at(5.0), Some(15.0));
    }

    /// An open door makes way for the next round's shut one within a tick.
    #[test]
    fn a_new_door_in_its_place_is_no_swing() {
        let seen: Vec<_> = (1..=20)
            .map(|tick| Seen {
                tick,
                id: (7, u32::from(tick > 10)),
                at: AT,
                yaw: if tick > 10 { 0.0 } else { 90.0 },
            })
            .collect();
        let d = sort_out((1..=20).collect(), &seen).unwrap().remove(0);
        assert_eq!((d.yaw_at(10.0), d.yaw_at(10.9)), (Some(90.0), Some(90.0)));
        assert_eq!((d.yaw_at(11.0), d.yaw_at(20.0)), (Some(0.0), Some(0.0)));
    }

    /// Two doors, told apart by place, whatever order they were read in.
    #[test]
    fn doors_go_by_place() {
        let mut seen = Vec::new();
        for tick in (1..=10).rev() {
            for (x, yaw) in [(0.0, 0.0), (120.0, 90.0)] {
                let at = [x, 0.0, 0.0];
                let id = (x as i32, 1);
                seen.push(Seen { tick, id, at, yaw });
            }
        }
        // Read twice where two parts meet.
        seen.push(seen[0]);
        let doors = sort_out((1..=10).collect(), &seen).unwrap();
        assert_eq!(doors.len(), 2);
        assert_eq!(
            (doors[0].yaw_at(5.0), doors[1].yaw_at(5.0)),
            (Some(0.0), Some(90.0))
        );
        // Another one in the same place: nobody can tell which is drawn.
        seen.push(Seen {
            yaw: 5.0,
            ..seen[0]
        });
        assert!(sort_out((1..=10).collect(), &seen).is_err());
    }

    /// `SIGHTLINE_TEST_DEMO`: prints counts and times only.
    #[test]
    #[ignore = "needs SIGHTLINE_TEST_DEMO"]
    fn the_doors_of_a_real_demo() {
        let demo = std::env::var_os("SIGHTLINE_TEST_DEMO").expect("set SIGHTLINE_TEST_DEMO");
        let t = std::time::Instant::now();
        let doors = read(Path::new(&demo)).unwrap();
        println!(
            "{} doors in {:.2} s",
            doors.len(),
            t.elapsed().as_secs_f64()
        );
        for d in &doors {
            let turns: usize = d.stretches.iter().map(|s| s.turns.len()).sum();
            let first = &d.stretches[0];
            println!(
                "{:?}: {} stretches from {} to {}, {turns} turns, first {:?}",
                d.at,
                d.stretches.len(),
                first.first,
                d.stretches.last().unwrap().last,
                &first.turns[..first.turns.len().min(6)]
            );
        }
    }
}
