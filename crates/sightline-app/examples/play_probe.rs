//! Play in CS2 end to end, without the UI (research §27.5): drives
//! `sightline_hlae::preview::Session`, the resident script Sightline ships,
//! through Plays, live look changes, Stop, a second demo, a Play cut at the
//! demo's end, and CS2 closed by hand mid-Play. Dev only.
//!
//! **This launches CS2** through HLAE (`Session::command_line`: windowed
//! 1280x720, `-insecure`). Tell the owner first. It also takes CS2's
//! screenshots (left in the output folder; they show the map and players, so
//! never publish them) and closes CS2 the way a user would (`taskkill`
//! without `/F`).
//!
//! ```text
//! cargo run -p sightline-app --example play_probe -- <demo.dem> [--demo2 <other.dem>] [--out <dir>]
//! cargo run -p sightline-app --example play_probe -- <demo.dem> --body [--out <dir>]
//! cargo run -p sightline-app --example play_probe -- <demo.dem> --write-project <file.sightline> [--path]
//! ```
//!
//! `--body` plays one follow shot through a kill instead (research §30): it
//! stays on the victim's body after the death, with custom names on the
//! victim and the killer and the Frag clip look (kill feed shown).
//! Screenshots before the death, after it (the camera should move with the
//! falling body) and, for comparison, the same shot without the body (the
//! held view after the death). Then the killer's POV through the kill with
//! the names (Frag clip's kill feed shows only the shot player's kills) and
//! without them (the players' own names again: the first names were
//! removed), then Stop and Quit. It fails on a `bodylost` answer.
//!
//! `--out` must be missing, empty or an earlier run's (it holds
//! `.sightline-play-probe`); the run clears it, keeping `guard-kept-*`.
//!
//! `--write-project` only writes a test project (a camera path and a POV
//! shot, the shot selected unless `--path`) for `sightline --play-in-cs2`,
//! and launches nothing.
//!
//! Prints no player name, SteamID or demo file name.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, bail};
use sightline_core::names::PlayerNames;
use sightline_core::time::{Tick, TickRate};
use sightline_core::visuals::{Exposure, Sky, built_in_presets};
use sightline_core::{
    BodyMount, CameraKey, CameraPath, FollowCamera, PovShot, VisualSettings, Visuals,
};
use sightline_demo::cache::{default_cache_dir, load_or_parse};
use sightline_demo::timeline::{PlayerPose, Timeline};
use sightline_hlae::guard::{
    SettingsGuard, clear_pending, default_pending_dir, recover_before_launch, touch_pending,
};
use sightline_hlae::launch::{InstallPaths, Installs, cs2_pids, cs2_running, launch_with, quiet};
use sightline_hlae::output::strip_verbatim;
use sightline_hlae::preview::{
    Ack, Message, PreviewOptions, Session, live_path, live_shot, new_session_dir, play_path,
    play_shot, sessions_root,
};
use sightline_hlae::render::RenderSettings;

struct Probe {
    s: Session,
    out: PathBuf,
    t0: Instant,
    demo: PathBuf,
    range: (Tick, Tick),
    rate: TickRate,
    render: RenderSettings,
    opts: PreviewOptions,
    names: PlayerNames,
    failures: Vec<String>,
    /// The Play or Stop in force, whose files stay (`Session::prune`).
    play: u64,
    /// Our CS2's process id once seen (0 until then). CS2 is only ever
    /// closed by it, never by name: that could be a CS2 the user started.
    pid: Arc<AtomicU32>,
}

/// Close our CS2 (`taskkill /PID`, with `/F` when `force`). False when its
/// process id was never seen, so nothing was asked to close.
fn close_ours(pid: &AtomicU32, force: bool) -> bool {
    let pid = pid.load(Ordering::SeqCst);
    if pid == 0 {
        return false;
    }
    let pid = pid.to_string();
    let mut kill = quiet("taskkill");
    if force {
        kill.arg("/F");
    }
    let _ = kill.args(["/PID", &pid]).status();
    true
}

impl Probe {
    fn note(&self, m: impl AsRef<str>) {
        println!(
            "[{:>6.1} s] {}",
            self.t0.elapsed().as_secs_f64(),
            m.as_ref()
        );
    }

    fn send(&mut self, what: &str, m: &Message) -> Result<u64> {
        let n = self.s.send(m)?;
        if !matches!(m, Message::Look(_)) {
            self.play = n;
        }
        self.note(format!("msg {n}: {what}"));
        Ok(n)
    }

    /// Wait for any of `want` (or a problem) on message `n`.
    fn wait(&mut self, n: u64, want: &[Ack], secs: u64) -> Option<Ack> {
        let began = Instant::now();
        while began.elapsed() < Duration::from_secs(secs) {
            let acks = self.s.acks(n);
            if let Some(a) = acks.iter().find(|a| want.contains(a) || a.is_problem()) {
                self.note(format!(
                    "  msg {n}: {} after {:.2} s (answers: {})",
                    a.word(),
                    began.elapsed().as_secs_f64(),
                    acks.iter().map(|a| a.word()).collect::<Vec<_>>().join(", ")
                ));
                // Close to the app's rule once a message has an answer; the
                // app keeps the Play CS2 has taken (and the last one sent),
                // the probe the last Play or Stop it sent.
                self.s.prune(n, &[self.play]);
                return Some(*a);
            }
            if !cs2_running() {
                self.note("  CS2 is gone");
                return None;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let acks = self.s.acks(n);
        self.note(format!(
            "  msg {n}: no {:?} within {secs} s (answers: {})",
            want.iter().map(|a| a.word()).collect::<Vec<_>>(),
            acks.iter().map(|a| a.word()).collect::<Vec<_>>().join(", ")
        ));
        None
    }

    fn expect(&mut self, n: u64, want: Ack, secs: u64) {
        if self.wait(n, &[want], secs) != Some(want) {
            self.failures
                .push(format!("msg {n}: expected {}", want.word()));
        }
    }

    fn play_path(&mut self, what: &str, p: &CameraPath, demo: Option<&Path>) -> Result<u64> {
        let campath = self.s.write_campath(p, self.rate)?;
        let demo = demo.unwrap_or(&self.demo).to_path_buf();
        let play = play_path(
            p,
            campath,
            self.rate,
            &demo,
            self.range,
            &self.render,
            &self.opts,
            &self.names,
        )?;
        self.send(what, &Message::Play(Box::new(play)))
    }

    fn play_shot(&mut self, what: &str, shot: &PovShot) -> Result<u64> {
        let play = play_shot(
            shot,
            self.rate,
            &self.demo,
            self.range,
            &self.render,
            &self.opts,
            &self.names,
        )?;
        self.send(what, &Message::Play(Box::new(play)))
    }

    fn shot(&self, name: &str) {
        let out = self.out.join(format!("{name}.png"));
        let r = powershell(
            &self.out,
            "shot",
            SHOT,
            &[out.to_string_lossy().into_owned()],
        );
        self.note(format!("  screenshot {name}: {r}"));
    }

    fn hold(&self, secs: f64) {
        std::thread::sleep(Duration::from_secs_f64(secs));
    }
}

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(demo) = args.first() else {
        bail!("usage: play_probe <demo.dem> [--demo2 <other.dem>] [--out <dir>]");
    };
    let flag = |f: &str| {
        args.iter()
            .position(|a| a == f)
            .and_then(|i| args.get(i + 1))
    };
    let demo = strip_verbatim(&std::fs::canonicalize(demo).context("demo")?);
    let demo2 = flag("--demo2")
        .map(std::fs::canonicalize)
        .transpose()
        .context("demo2")?
        .map(|p| strip_verbatim(&p));
    let out = flag("--out")
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::temp_dir().join("Sightline").join("play-probe"));
    if cs2_running() {
        bail!("CS2 is already running; close it first");
    }
    let tl = load_or_parse(&demo, default_cache_dir().as_deref())?.timeline;
    let range = tl.tick_range().context("empty demo")?;
    let rate = tl.tick_rate();
    let (steamid, a) = pick(&tl)?;
    let path = path_from(&tl, "Probe path", a, 6)?;
    let body = args
        .iter()
        .any(|x| x == "--body")
        .then(|| pick_kill(&tl))
        .transpose()?;
    println!("demo loaded: window from tick {a}, demo ends {}", range.1.0);
    if let Some(file) = flag("--write-project") {
        return write_project(
            Path::new(file),
            &demo,
            path,
            steamid,
            a,
            args.iter().any(|x| x == "--path"),
        );
    }

    // Put back what an earlier run or an earlier Sightline left before
    // anything is cleared or copied, as the app does on every launch.
    recover_before_launch(&default_pending_dir())?;
    prepare_out(&out)?;
    let out = strip_verbatim(&std::fs::canonicalize(&out)?);
    let installs = Installs::locate(&InstallPaths::default())?;
    let before = settings_files(&installs.steam_dir);
    let guard = SettingsGuard::snapshot(&installs.steam_dir)?;
    // The real persisted guard, into the probe's folder (not Sightline's).
    let pending = out.join("guard");
    guard.persist(&pending, "preview", None)?;
    println!("{} settings files kept on disk", guard.len());

    // The app's own per-launch session folder.
    let s = Session::create(&new_session_dir(&sessions_root()))?;
    println!(
        "session folder: preview\\{}",
        s.dir.file_name().unwrap_or_default().to_string_lossy()
    );
    let cmd = s.command_line(1280, 720)?;
    println!("launching CS2 through HLAE");
    // After a failure that left CS2 open, the copy stays in the output folder.
    launch_with(&installs, &cmd, None, &pending)
        .context("run play_probe again with the same --out once CS2 has closed")?;
    // Tell the copy on disk CS2 is still running, as the app does, so files
    // CS2 writes as it quits never look like the user's own later edits.
    let stop_touch = Arc::new(AtomicBool::new(false));
    // No CS2 ran before the launch (`recover_before_launch` refuses), so the
    // first one seen is ours.
    let our_pid = Arc::new(AtomicU32::new(0));
    let toucher = {
        let (stop, pending, ours) = (stop_touch.clone(), pending.clone(), our_pid.clone());
        std::thread::spawn(move || {
            let mut last = None::<Instant>;
            while !stop.load(Ordering::SeqCst) {
                if last.is_none_or(|l| l.elapsed() >= TOUCH)
                    && let Ok(pids) = cs2_pids()
                    && let Some(&pid) = pids.first()
                {
                    let _ = ours.compare_exchange(0, pid, Ordering::SeqCst, Ordering::SeqCst);
                    last = Some(Instant::now());
                    let _ = touch_pending(&pending, Some(pid));
                }
                std::thread::sleep(Duration::from_millis(500));
            }
        })
    };
    let mut p = Probe {
        s,
        out: out.clone(),
        t0: Instant::now(),
        demo: demo.clone(),
        range,
        rate,
        render: RenderSettings::default(),
        opts: PreviewOptions::default(),
        names: PlayerNames::default(),
        failures: Vec::new(),
        play: 0,
        pid: our_pid.clone(),
    };
    let run = match body {
        Some(kill) => run_body(&mut p, kill),
        None => run(&mut p, &path, steamid, a, demo2.as_deref()),
    };
    if let Err(e) = &run {
        p.note(format!("run stopped: {e:#}"));
        p.failures.push(format!("the run stopped: {e:#}"));
    }
    // Close CS2 like a user would if the run didn't.
    if cs2_running() && close_ours(&our_pid, false) {
        let began = Instant::now();
        while cs2_running() && began.elapsed() < Duration::from_secs(30) {
            std::thread::sleep(Duration::from_millis(250));
        }
        if cs2_running() && close_ours(&our_pid, true) {
            let began = Instant::now();
            while cs2_running() && began.elapsed() < Duration::from_secs(15) {
                std::thread::sleep(Duration::from_millis(250));
            }
        }
    }
    // Only once CS2 is known to be gone: a CS2 still quitting would write
    // its files over the ones put back.
    if !cs2_pids().is_ok_and(|p| p.is_empty()) {
        stop_touch.store(true, Ordering::SeqCst);
        let _ = toucher.join();
        bail!(
            "CS2 didn't close; settings not checked. The copy stays in {} and is put back \
             by the next run with the same --out",
            pending.display()
        );
    }
    stop_touch.store(true, Ordering::SeqCst);
    let _ = toucher.join();
    // Removed once CS2 has closed, as the app does (it names SteamIDs).
    let session = p.s.dir.clone();
    let _ = std::fs::remove_dir_all(&session);
    println!("session folder removed: {}", !session.exists());
    if session.exists() {
        p.failures.push("the session folder is still there".into());
    }
    // What CS2 wrote back, by key name only.
    for (path, bytes) in &before {
        let now = std::fs::read(path).unwrap_or_default();
        if now != *bytes {
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            println!("  CS2 rewrote {name}: keys {:?}", changed_keys(bytes, &now));
        }
    }
    // This session's own snapshot goes back, as the app's session thread
    // puts it back once its CS2 has closed; the copy on disk goes only then.
    let restored = guard.restore(true)?;
    println!("put back {} settings file(s)", restored.len());
    clear_pending(&pending)?;
    let mut same = 0;
    for (path, bytes) in &before {
        if std::fs::read(path).ok().as_deref() == Some(bytes.as_slice()) {
            same += 1;
        } else {
            p.failures
                .push("a settings file differs from before launch".into());
        }
    }
    println!(
        "settings: {same} of {} files as before launch",
        before.len()
    );
    if p.failures.is_empty() {
        println!("PASS");
        Ok(())
    } else {
        println!("FAILURES:");
        for f in &p.failures {
            println!("  {f}");
        }
        bail!("{} failure(s)", p.failures.len())
    }
}

/// How often the copy on disk is told CS2 is still running (the app's
/// session thread does the same).
const TOUCH: Duration = Duration::from_secs(10);

/// Marks a folder as play_probe's output, so a later run may clear it.
const MARKER: &str = ".sightline-play-probe";

/// Make `out` ready for a run. Only a missing or empty folder, or one an
/// earlier run made (it holds [`MARKER`]), is used; anything else is
/// refused, never cleared. A snapshot an earlier run left in `out\guard` is
/// put back before the folder is cleared, and copies it kept
/// (`guard-kept-*`) stay.
fn prepare_out(out: &Path) -> Result<()> {
    if out.exists() {
        let mut entries =
            std::fs::read_dir(out).with_context(|| format!("reading {}", out.display()))?;
        if entries.next().is_some() && !out.join(MARKER).is_file() {
            bail!(
                "{} isn't empty and wasn't made by play_probe; choose another --out",
                out.display()
            );
        }
        recover_before_launch(&out.join("guard"))?;
        for e in std::fs::read_dir(out)? {
            let e = e?;
            if e.file_name().to_string_lossy().starts_with("guard-kept-") {
                continue;
            }
            let p = e.path();
            if e.file_type()?.is_dir() {
                std::fs::remove_dir_all(&p)
            } else {
                std::fs::remove_file(&p)
            }
            .with_context(|| format!("clearing {}", p.display()))?;
        }
    }
    std::fs::create_dir_all(out)?;
    std::fs::write(
        out.join(MARKER),
        "play_probe's output; the next run clears this folder\n",
    )?;
    Ok(())
}

/// A kill for `--body`: victim and killer with SteamIDs, the victim alive
/// at least 4 s before it and the round going on at least 5 s after it.
#[derive(Clone, Copy)]
struct Kill {
    tick: i32,
    victim: u64,
    killer: u64,
}

fn pick_kill(tl: &Timeline) -> Result<Kill> {
    let hz = tl.tick_rate().hz();
    let secs = |s: f64| (s * hz).round() as i32;
    tl.kills
        .iter()
        .filter(|k| k.attacker != k.victim)
        .find_map(|k| {
            let id = |i: Option<u16>| i.and_then(|i| tl.players[usize::from(i)].steamid);
            let (victim, killer) = (id(k.victim)?, id(k.attacker)?);
            let life = tl.life_at(k.victim?, Tick(f64::from(k.tick - 1)))?;
            let round = tl.rounds.iter().find(|r| r.end_tick >= k.tick)?;
            let ends = round.official_end_tick.unwrap_or(round.end_tick);
            (life.start <= k.tick - secs(4.0) && ends >= k.tick + secs(5.0)).then_some(Kill {
                tick: k.tick,
                victim,
                killer,
            })
        })
        .context("no kill with a SteamID victim and killer away from a round's end")
}

/// `--body`: a follow shot that stays on the body through a kill.
fn run_body(p: &mut Probe, kill: Kill) -> Result<()> {
    wait_ready(p)?;
    let hz = p.rate.hz();
    let presets = built_in_presets();
    let frag = presets[1].settings.clone();
    p.names = PlayerNames::default();
    p.names.set(kill.victim, "Probe Victim");
    p.names.set(kill.killer, "#Probe // Killer");
    let start = Tick(f64::from(kill.tick) - 3.0 * hz);
    let end = Tick(f64::from(kill.tick) + 4.0 * hz);
    let mut follow = PovShot::new("Probe body", kill.victim, start, end);
    follow.visuals = Some(own(frag.clone()));
    follow.follow = Some(FollowCamera {
        body: Some(BodyMount::Back),
        ..FollowCamera::default()
    });
    let mut held = follow.clone();
    if let Some(f) = &mut held.follow {
        f.body = None;
    }
    // Frag clip's kill feed shows only the shot player's kills, so the
    // names are checked from the killer's eyes: with the names, then
    // without (the kill feed then draws the players' own names, so the
    // first Play's names were removed).
    let mut pov = PovShot::new("Probe names", kill.killer, start, end);
    pov.visuals = Some(own(frag));
    let named = p.names.clone();
    // From "playing" (the seek landed, at the pre-roll), the kill is this
    // many seconds of 1x playback away.
    let to_kill = 3.0 + sightline_hlae::preview::PREROLL_SECS;
    for (label, shot, names) in [
        ("body", &follow, &named),
        ("held", &held, &named),
        ("names", &pov, &named),
        ("unnamed", &pov, &PlayerNames::default()),
    ] {
        p.names = names.clone();
        let n = p.play_shot(&format!("through a kill: {label}"), shot)?;
        if p.wait(n, &[Ack::Playing], 120) != Some(Ack::Playing) {
            p.failures.push(format!("{label}: the Play never started"));
            continue;
        }
        let began = Instant::now();
        let at = |s: f64| {
            let left = s - began.elapsed().as_secs_f64();
            if left > 0.0 {
                std::thread::sleep(Duration::from_secs_f64(left));
            }
        };
        at(to_kill - 0.6);
        p.shot(&format!("{label}-0-alive"));
        at(to_kill + 0.6);
        p.shot(&format!("{label}-1-killfeed"));
        at(to_kill + 1.6);
        p.shot(&format!("{label}-2-after"));
        at(to_kill + 2.8);
        p.shot(&format!("{label}-3-later"));
        let acks = p.s.acks(n);
        p.note(format!(
            "  msg {n} answers: {}",
            acks.iter().map(|a| a.word()).collect::<Vec<_>>().join(", ")
        ));
        if acks.contains(&Ack::BodyLost) {
            p.failures.push(format!("{label}: the body was lost"));
        }
    }
    let n = p.send("stop", &Message::Stop)?;
    p.expect(n, Ack::Stopped, 30);
    p.hold(1.0);
    p.shot("4-stopped");
    let n = p.send("quit", &Message::Quit)?;
    p.expect(n, Ack::Quitting, 30);
    let began = Instant::now();
    while cs2_running() && began.elapsed() < Duration::from_secs(60) {
        std::thread::sleep(Duration::from_millis(250));
    }
    p.note(format!("CS2 closed by the script: {}", !cs2_running()));
    Ok(())
}

fn wait_ready(p: &mut Probe) -> Result<()> {
    let began = Instant::now();
    while !p.s.ready() {
        if began.elapsed() > Duration::from_secs(90) {
            bail!("the resident script never said ready");
        }
        if began.elapsed() > Duration::from_secs(20) && !cs2_running() {
            bail!("CS2 didn't start");
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    p.note(format!(
        "script ready; CS2 pid known: {}",
        cs2_pids().is_ok_and(|p| !p.is_empty())
    ));
    Ok(())
}

fn run(p: &mut Probe, path: &CameraPath, steamid: u64, a: i32, demo2: Option<&Path>) -> Result<()> {
    let began = Instant::now();
    while !p.s.ready() {
        if began.elapsed() > Duration::from_secs(90) {
            bail!("the resident script never said ready");
        }
        if began.elapsed() > Duration::from_secs(20) && !cs2_running() {
            bail!("CS2 didn't start");
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    p.note(format!(
        "script ready; CS2 pid known: {}",
        cs2_pids().is_ok_and(|p| !p.is_empty())
    ));
    let presets = built_in_presets();
    let clean = presets[0].settings.clone();
    let frag = presets[1].settings.clone();
    let game = presets[2].settings.clone();

    // 1. A path while the demo isn't playing yet: playdemo, then the Play.
    let mut path = path.clone();
    path.visuals = Some(own(clean.clone()));
    let n = p.play_path("path, Clean, demo not loaded", &path, None)?;
    p.expect(n, Ack::Playing, 120);
    p.hold(2.0);
    p.shot("1-path-clean");

    // 2. Live look: sky off, no fog, fixed exposure, no post-processing.
    let world = VisualSettings {
        sky: Sky::Off,
        no_fog: true,
        exposure: Exposure::Fixed(2.0),
        no_post_processing: true,
        ..clean.clone()
    };
    path.visuals = Some(own(world.clone()));
    let look = live_path(&path, &p.render, &p.opts, &p.names);
    let n = p.send(
        "live look: sky off, no fog, exposure 2",
        &Message::Look(Box::new(look)),
    )?;
    p.expect(n, Ack::LookApplied, 5);
    p.hold(1.0);
    p.shot("2-path-world-live");

    // 3. Live look back to the game's HUD.
    path.visuals = Some(own(game.clone()));
    let look = live_path(&path, &p.render, &p.opts, &p.names);
    let n = p.send("live look: Game HUD", &Message::Look(Box::new(look)))?;
    p.expect(n, Ack::LookApplied, 5);
    p.hold(1.0);
    p.shot("3-path-gamehud-live");

    // 4. A POV shot, Frag clip, FOV 100, then a live FOV change.
    let mut shot = PovShot::new(
        "Probe POV",
        steamid,
        Tick::from_int(a + 640),
        Tick::from_int(a + 640 + 64 * 12),
    );
    shot.fov = Some(100.0);
    shot.visuals = Some(own(frag.clone()));
    let n = p.play_shot("POV, Frag clip, FOV 100", &shot)?;
    p.expect(n, Ack::Playing, 30);
    p.expect(n, Ack::OnPlayer, 10);
    p.hold(1.5);
    p.shot("4-pov-frag");
    shot.fov = Some(70.0);
    let look = live_shot(&shot, &p.render, &p.opts, &p.names);
    let n = p.send("live look: POV FOV 70", &Message::Look(Box::new(look)))?;
    p.expect(n, Ack::LookApplied, 5);
    p.hold(1.0);
    p.shot("5-pov-fov70-live");

    // 5. A follow shot, then a live framing change.
    shot.fov = None;
    shot.follow = Some(FollowCamera::default());
    shot.visuals = Some(own(clean.clone()));
    let n = p.play_shot("follow, Clean", &shot)?;
    p.expect(n, Ack::Playing, 30);
    p.hold(2.0);
    p.shot("6-follow");
    if let Some(f) = &mut shot.follow {
        f.back *= 2.5;
        f.up += 40.0;
    }
    let look = live_shot(&shot, &p.render, &p.opts, &p.names);
    let n = p.send(
        "live look: follow camera further back and up",
        &Message::Look(Box::new(look)),
    )?;
    p.expect(n, Ack::LookApplied, 5);
    p.hold(1.0);
    p.shot("7-follow-further-live");

    // 6. Stop, a Look with nothing playing, then Play after Stop.
    let n = p.send("stop", &Message::Stop)?;
    p.expect(n, Ack::Stopped, 5);
    p.hold(1.0);
    let look = live_path(&path, &p.render, &p.opts, &p.names);
    let n = p.send(
        "live look with nothing playing",
        &Message::Look(Box::new(look)),
    )?;
    p.expect(n, Ack::NothingPlaying, 5);
    let n = p.play_path("path after Stop", &path, None)?;
    p.expect(n, Ack::Playing, 30);

    // 7. Two messages in one poll: only the newer one plays.
    let older = p.play_path("path (will be skipped)", &path, None)?;
    let newer = p.play_shot("POV right after it", &shot_pov(&shot))?;
    p.expect(older, Ack::Skipped, 5);
    p.expect(newer, Ack::Playing, 30);
    p.hold(1.0);

    // 8. A Play cut at the demo's end.
    let end = p.range.1.0 as i32;
    let tail = path_from_keys("Probe tail", &path, end - 320, end + 640);
    let n = p.play_path("path running past the demo's end (cut there)", &tail, None)?;
    if p.wait(n, &[Ack::Playing], 60) == Some(Ack::Playing) {
        let got = p.wait(n, &[Ack::Ended, Ack::DemoGone], 20);
        p.note(format!(
            "  at the demo's end: {}",
            got.map_or("nothing", |a| a.word())
        ));
    }
    p.hold(1.0);

    // 9. Another demo, then back (the old demo still reports playing for a while).
    if let Some(d2) = demo2 {
        let mut p2 = path.clone();
        p2.name = "Probe path, second demo".into();
        let n = p.play_path("path on the second demo", &tail_for_second(&p2), Some(d2))?;
        p.expect(n, Ack::Playing, 120);
        p.hold(2.0);
        p.shot("8-second-demo");
        let n = p.play_shot("POV back on the first demo", &shot_pov(&shot))?;
        p.expect(n, Ack::Playing, 120);
        p.expect(n, Ack::OnPlayer, 10);
        p.hold(1.5);
    }

    // 10. Mid-Play, CS2 closed like a user would.
    // The same shot again: a seek back, after which CS2 re-creates the
    // controllers a moment later (the player must still be found).
    let n = p.play_shot(
        "POV again (seek back), then CS2 closed by hand",
        &shot_pov(&shot),
    )?;
    p.expect(n, Ack::Playing, 30);
    p.expect(n, Ack::OnPlayer, 10);
    p.hold(2.0);
    p.note("closing CS2 like a user (taskkill without /F)");
    if !close_ours(&p.pid, false) {
        bail!("CS2's process id was never seen, so it isn't closed by name");
    }
    let began = Instant::now();
    while cs2_running() && began.elapsed() < Duration::from_secs(30) {
        std::thread::sleep(Duration::from_millis(250));
    }
    p.note(format!(
        "CS2 closed after {:.1} s",
        began.elapsed().as_secs_f64()
    ));
    Ok(())
}

/// A version 4 project (`sightline-app` `project`) for `--play-in-cs2`.
fn write_project(
    file: &Path,
    demo: &Path,
    mut path: CameraPath,
    steamid: u64,
    a: i32,
    select_path: bool,
) -> Result<()> {
    #[derive(serde::Serialize)]
    struct View {
        tick: Option<f64>,
        path: usize,
        shot: Option<usize>,
    }
    #[derive(serde::Serialize)]
    struct Project {
        version: u32,
        demo: Option<PathBuf>,
        paths: Vec<CameraPath>,
        shots: Vec<PovShot>,
        view: Option<View>,
    }
    let presets = built_in_presets();
    path.visuals = Some(own(presets[0].settings.clone()));
    let mut shot = PovShot::new(
        "Probe POV",
        steamid,
        Tick::from_int(a + 640),
        Tick::from_int(a + 640 + 64 * 12),
    );
    shot.visuals = Some(own(presets[1].settings.clone()));
    let p = Project {
        version: 4,
        demo: Some(demo.to_path_buf()),
        paths: vec![path],
        shots: vec![shot],
        view: Some(View {
            tick: Some(f64::from(a)),
            path: 0,
            shot: (!select_path).then_some(0),
        }),
    };
    std::fs::write(file, ron::to_string(&p)?)?;
    println!("wrote the test project");
    Ok(())
}

fn own(settings: VisualSettings) -> Visuals {
    Visuals {
        settings,
        ..Visuals::default()
    }
}

/// The POV version of a (maybe follow) shot.
fn shot_pov(s: &PovShot) -> PovShot {
    let mut s = s.clone();
    s.follow = None;
    s.fov = None;
    s
}

/// A short path at ticks 3000.. for the second demo (any map).
fn tail_for_second(p: &CameraPath) -> CameraPath {
    path_from_keys(&p.name, p, 3000, 3000 + 64 * 8)
}

/// `p`'s key poses moved to span `from..to`.
fn path_from_keys(name: &str, p: &CameraPath, from: i32, to: i32) -> CameraPath {
    let mut out = CameraPath::new(name);
    let keys = p.keys();
    let step = (to - from) / (keys.len() as i32 - 1).max(1);
    for (i, k) in keys.iter().enumerate() {
        out.insert(CameraKey {
            tick: Tick::from_int(from + step * i as i32),
            ..*k
        });
    }
    out.visuals = p.visuals.clone();
    out
}

/// A player with a SteamID alive 40 s from early in the demo, and a tick 3 s
/// into that life.
fn pick(tl: &Timeline) -> Result<(u64, i32)> {
    let mut best: Option<(i32, u16)> = None;
    for k in &tl.kills {
        let Some(v) = k.victim else { continue };
        if tl.players[usize::from(v)].steamid.is_none() {
            continue;
        }
        let Some(life) = tl.life_at(v, Tick(f64::from(k.tick - 1))) else {
            continue;
        };
        if life.end - life.start >= 64 * 40 && best.is_none_or(|(s, _)| life.start < s) {
            best = Some((life.start, v));
        }
    }
    let (s, v) = best.context("no player with a SteamID lives 40 s")?;
    Ok((
        tl.players[usize::from(v)].steamid.unwrap_or_default(),
        s + 192,
    ))
}

/// `n` keys 2 s apart, 1.5 m above someone alive at each tick.
fn path_from(tl: &Timeline, name: &str, a: i32, n: i32) -> Result<CameraPath> {
    let mut p = CameraPath::new(name);
    let mut poses: Vec<PlayerPose> = Vec::new();
    for i in 0..n {
        let t = a + i * 128;
        tl.players_at(Tick(f64::from(t)), &mut poses);
        let Some(q) = poses.iter().find(|q| q.alive) else {
            continue;
        };
        let eye = q.eye();
        let mut ang = q.angles;
        ang.roll = 0.0;
        p.insert(CameraKey::from_euler(
            Tick(f64::from(t)),
            [eye[0], eye[1], eye[2] + 96.0],
            ang,
            90.0,
        ));
    }
    if p.keys().len() < 4 {
        bail!("too few path keys");
    }
    Ok(p)
}

fn settings_files(steam: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut out = Vec::new();
    let Ok(accounts) = std::fs::read_dir(steam.join("userdata")) else {
        return out;
    };
    let mut dirs: Vec<PathBuf> = accounts
        .flatten()
        .map(|e| e.path().join("730").join("local").join("cfg"))
        .filter(|d| d.is_dir())
        .collect();
    dirs.sort();
    for d in dirs {
        for name in [
            sightline_hlae::guard::VIDEO,
            sightline_hlae::guard::MACHINE_CONVARS,
            sightline_hlae::guard::USER_CONVARS,
        ] {
            if let Ok(b) = std::fs::read(d.join(name)) {
                out.push((d.join(name), b));
            }
        }
    }
    out
}

/// The quoted key names on lines that differ (no values).
fn changed_keys(a: &[u8], b: &[u8]) -> Vec<String> {
    let lines = |x: &[u8]| -> std::collections::BTreeSet<String> {
        String::from_utf8_lossy(x)
            .lines()
            .map(|l| l.trim().to_string())
            .collect()
    };
    let (a, b) = (lines(a), lines(b));
    let mut keys: Vec<String> = a
        .symmetric_difference(&b)
        .filter_map(|l| l.split('"').nth(1).map(str::to_string))
        .collect();
    keys.sort();
    keys.dedup();
    keys
}

const WIN32: &str = r#"Add-Type -AssemblyName System.Windows.Forms, System.Drawing
Add-Type @"
using System; using System.Runtime.InteropServices;
public static class W {
 [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
 [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr h, out uint p);
 [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr h);
 [DllImport("user32.dll")] public static extern void keybd_event(byte k, byte s, uint f, UIntPtr e);
 [DllImport("user32.dll")] public static extern bool GetClientRect(IntPtr h, out RECT r);
 [DllImport("user32.dll")] public static extern bool ClientToScreen(IntPtr h, ref POINT p);
 public struct RECT { public int L, T, R, B; } public struct POINT { public int X, Y; }
 public static string Fg() { uint p; GetWindowThreadProcessId(GetForegroundWindow(), out p); try { return System.Diagnostics.Process.GetProcessById((int)p).ProcessName; } catch { return "?"; } }
 public static void Focus(IntPtr h) { keybd_event(0x12,0,0,UIntPtr.Zero); SetForegroundWindow(h); keybd_event(0x12,0,2,UIntPtr.Zero); }
}
"@
function Cs2 { (Get-Process cs2 -ErrorAction SilentlyContinue | Where-Object { $_.MainWindowHandle -ne 0 } | Select-Object -First 1).MainWindowHandle }
"#;

/// CS2's client area to a PNG, only while CS2 has the focus.
const SHOT: &str = r#"param([string]$Out)
$h = Cs2; if (-not $h) { 'no-cs2'; exit }
[W]::Focus($h); Start-Sleep -Milliseconds 400
if ([W]::Fg() -ne 'cs2') { "not-foreground fg=$([W]::Fg())"; exit }
$r = New-Object W+RECT; [void][W]::GetClientRect($h, [ref]$r)
$p = New-Object W+POINT; [void][W]::ClientToScreen($h, [ref]$p)
$b = New-Object Drawing.Bitmap ($r.R - $r.L), ($r.B - $r.T)
$g = [Drawing.Graphics]::FromImage($b); $g.CopyFromScreen($p.X, $p.Y, 0, 0, $b.Size)
$b.Save($Out, [Drawing.Imaging.ImageFormat]::Png); 'saved'
"#;

/// Run a PowerShell helper, killed after 30 s so it can never hang the run.
fn powershell(out: &Path, name: &str, body: &str, args: &[String]) -> String {
    let f = out.join(format!("{name}.ps1"));
    let (param, rest) = body.split_once('\n').unwrap_or((body, ""));
    if std::fs::write(&f, format!("{param}\n{WIN32}\n{rest}")).is_err() {
        return "could not write the script".into();
    }
    let mut c = quiet("powershell");
    c.args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"])
        .arg(&f)
        .args(args)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let Ok(mut child) = c.spawn() else {
        return "powershell didn't start".into();
    };
    let began = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if began.elapsed() < Duration::from_secs(30) => {
                std::thread::sleep(Duration::from_millis(100))
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return format!("{name}: killed after 30 s");
            }
        }
    }
    match child.wait_with_output() {
        Ok(o) => String::from_utf8_lossy(&o.stdout).trim().to_string(),
        Err(e) => format!("powershell: {e}"),
    }
}
