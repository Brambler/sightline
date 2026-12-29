//! How long the search for an impact shot's camera takes on a map the size
//! of a real one (docs/research.md §40). The map is made up here: rolling
//! ground, buildings with walls and rooms, and round props standing close
//! together, as finely cut as asked.
//!
//! ```text
//! cargo run --release -p sightline-core --example impact_timing [-- <million triangles>]
//! ```

use std::time::{Duration, Instant};

use sightline_core::TickRate;
use sightline_core::bvh::{Budget, Bvh, Tri, V3};
use sightline_core::impact::{NoShot, REQUEST_WORK, Scene, Stand, Wish, find};
use sightline_core::wall::WALL;

/// Half the map's side, units.
const HALF: f32 = 4096.0;

struct Rng(u64);

impl Rng {
    /// 0 to 1.
    fn next(&mut self) -> f32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 40) as f32 / (1u64 << 24) as f32
    }

    fn within(&mut self, lo: f32, hi: f32) -> f32 {
        lo + (hi - lo) * self.next()
    }
}

fn ground(x: f32, y: f32) -> f32 {
    24.0 * (x / 700.0).sin() * (y / 900.0).cos()
}

/// `f` over the unit square, cut into `n` by `m` squares.
fn sheet(out: &mut Vec<Tri>, n: usize, m: usize, f: impl Fn(f32, f32) -> V3) {
    let at = |i: usize, j: usize| f(i as f32 / n as f32, j as f32 / m as f32);
    for i in 0..n {
        for j in 0..m {
            let (a, b, c, d) = (at(i, j), at(i + 1, j), at(i + 1, j + 1), at(i, j + 1));
            out.extend([[a, b, c], [a, c, d]]);
        }
    }
}

/// A closed box cut into squares of about `cell`.
fn block(out: &mut Vec<Tri>, lo: V3, hi: V3, cell: f32) {
    let n = |k: usize| ((hi[k] - lo[k]) / cell).ceil().max(1.0) as usize;
    for (k, u, v) in [(0, 1, 2), (1, 2, 0), (2, 0, 1)] {
        for side in [lo[k], hi[k]] {
            sheet(out, n(u), n(v), |s, t| {
                let mut p = [side; 3];
                p[u] = lo[u] + (hi[u] - lo[u]) * s;
                p[v] = lo[v] + (hi[v] - lo[v]) * t;
                p
            });
        }
    }
}

/// Four walls `room` from the middle to their inside, open along x or not.
fn walls(out: &mut Vec<Tri>, at: V3, room: f32, length: f32, closed: bool, cell: f32) {
    let [x, y, z] = at;
    let (lo, hi) = (z - 40.0, z + 160.0);
    for s in [-1.0, 1.0] {
        let (a, b) = (y + s * room, y + s * (room + 10.0));
        let (a, b) = (a.min(b), a.max(b));
        block(out, [x - length, a, lo], [x + length, b, hi], cell);
        if closed {
            let (a, b) = (x + s * room, x + s * (room + 10.0));
            let (a, b) = (a.min(b), a.max(b));
            block(out, [a, y - room, lo], [b, y + room, hi], cell);
        }
    }
}

const STREET: [f32; 2] = [0.0, 0.0];
const CORRIDOR: [f32; 2] = [1500.0, 1500.0];
const CLOSET: [f32; 2] = [-1500.0, 1500.0];

fn town(want: usize) -> Vec<Tri> {
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    let mut out = Vec::with_capacity(want + 200_000);
    // A third is ground, a third walls, the rest props.
    let n = ((want / 6) as f32).sqrt() as usize;
    sheet(&mut out, n, n, |s, t| {
        let (x, y) = (HALF * (2.0 * s - 1.0), HALF * (2.0 * t - 1.0));
        [x, y, ground(x, y)]
    });
    let floor = |p: [f32; 2]| [p[0], p[1], ground(p[0], p[1])];
    walls(&mut out, floor(CORRIDOR), 50.0, 600.0, false, 2.0);
    walls(&mut out, floor(CLOSET), 40.0, 50.0, true, 1.0);
    // Nothing else stands right at the three named places.
    let free = |x: f32, y: f32, room: f32| {
        [STREET, CORRIDOR, CLOSET]
            .iter()
            .all(|p| (p[0] - x).hypot(p[1] - y) > room)
    };
    while out.len() < want * 2 / 3 {
        let (x, y) = (rng.within(-HALF, HALF), rng.within(-HALF, HALF));
        let room = rng.within(40.0, 300.0);
        if free(x, y, 900.0) {
            let closed = rng.next() < 0.5;
            walls(&mut out, floor([x, y]), room, room, closed, 6.0);
        }
    }
    while out.len() < want {
        let (x, y) = (rng.within(-HALF, HALF), rng.within(-HALF, HALF));
        let r = rng.within(6.0, 40.0);
        if free(x, y, 160.0 + r) {
            let z = ground(x, y) + r * 0.8;
            sheet(&mut out, 24, 12, |s, t| {
                let (a, b) = (std::f32::consts::TAU * s, std::f32::consts::PI * t);
                [
                    x + r * a.cos() * b.sin(),
                    y + r * a.sin() * b.sin(),
                    z + r * b.cos(),
                ]
            });
        }
    }
    out
}

/// Large thin triangles through one another: every box in the tree overlaps
/// nearly all the others, so it can't rule anything out.
fn tangle(want: usize) -> Vec<Tri> {
    let mut rng = Rng(0xD1B5_4A32_D192_ED03);
    (0..want)
        .map(|_| {
            let mut p = || {
                [
                    rng.within(-HALF, HALF),
                    rng.within(-HALF, HALF),
                    rng.within(-HALF, HALF),
                ]
            };
            let (a, b) = (p(), p());
            [a, b, [b[0] + 0.01, b[1], b[2]]]
        })
        .collect()
}

/// Someone running at `at`, shot along +x.
fn scene(walls: &Bvh, at: [f32; 2]) -> Scene<'_> {
    let feet = [at[0], at[1], ground(at[0], at[1])].map(f64::from);
    let stand = |tick| Stand {
        tick,
        feet,
        eye: 64.0,
    };
    Scene {
        kill: 1000,
        rate: TickRate::CS2_DEMO,
        first: 0,
        last: 10_000,
        victim: stand(999.0),
        lead_up: (0..32).map(|i| stand(f64::from(968 + i))).collect(),
        velocity: [120.0, 60.0, 0.0],
        airborne: false,
        facing: 180.0,
        killer: Some([feet[0] - 500.0, feet[1], feet[2] + 64.0]),
        others: vec![],
        smokes: vec![],
        walls: Some(walls),
        aspect: 16.0 / 9.0,
    }
}

struct Took {
    time: Duration,
    work: u64,
    said: String,
}

fn time(walls: &Bvh, at: [f32; 2]) -> Took {
    let s = scene(walls, at);
    let mut budget = Budget::new(REQUEST_WORK, None);
    let start = Instant::now();
    let shot = find(&s, &Wish::default(), &mut budget);
    Took {
        time: start.elapsed(),
        work: budget.spent(),
        said: match shot {
            Ok(s) => format!("{} u at {}°", s.camera.distance, s.camera.angle),
            Err(NoShot::NoPlace(p)) => format!("no place ({p:?})"),
            Err(e) => format!("{e:?}"),
        },
    }
}

fn say(name: &str, t: &Took) {
    let ms = t.time.as_secs_f64() * 1000.0;
    println!("  {name:<26} {ms:>9.3} ms  {:>9} work  {}", t.work, t.said);
}

fn build(name: &str, tris: Vec<Tri>) -> Bvh {
    let n = tris.len();
    let kinds = vec![WALL; n];
    let start = Instant::now();
    let walls = Bvh::build(tris, kinds);
    println!("{name}: {n} triangles, tree built in {:?}", start.elapsed());
    walls
}

fn main() {
    let millions: f64 = std::env::args()
        .nth(1)
        .map_or(6.0, |a| a.parse().expect("a number of million triangles"));
    let want = (millions * 1e6) as usize;

    let walls = build("Town", town(want));
    for (name, at) in [
        ("usual: a street", STREET),
        ("tight: a corridor", CORRIDOR),
        ("no place: a closet", CLOSET),
    ] {
        // The first of each has nothing of the tree in the CPU's cache.
        say(&format!("{name}, first"), &time(&walls, at));
        say(&format!("{name}, again"), &time(&walls, at));
    }
    let mut rng = Rng(7);
    let mut all: Vec<Took> = (0..5000)
        .map(|_| {
            let mut p = || rng.within(-HALF * 0.95, HALF * 0.95);
            time(&walls, [p(), p()])
        })
        .collect();
    let without = all
        .iter()
        .filter(|t| t.said.starts_with("no place"))
        .count();
    let spent = all.iter().filter(|t| t.said == "TooMuch").count();
    println!(
        "  {} kills anywhere: {without} without a place, {spent} out of work",
        all.len()
    );
    all.sort_by_key(|t| t.time);
    say("half of them within", &all[all.len() / 2]);
    say("99 of 100 within", &all[all.len() * 99 / 100]);
    say("the slowest", &all[all.len() - 1]);
    drop(walls);

    // The most a request can take: all the work it is allowed.
    let walls = build("Tangle", tangle(want));
    say("all the work allowed", &time(&walls, STREET));
}
