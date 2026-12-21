//! The playback clock. Its position is a demo [`Tick`], the single source of
//! time: wall-clock time only moves it forward while playing, through the
//! demo's tick rate.

use bevy::prelude::*;
use bevy_egui::input::egui_wants_any_keyboard_input;
use sightline_core::{Tick, TickRate};
use sightline_demo::RoundSpan;

use crate::bindings::{Action, Bindings};
use crate::demo::{AppConfig, DemoTimeline};

pub struct PlaybackPlugin;

impl Plugin for PlaybackPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<Playback>().add_systems(
            Update,
            (
                reset_on_new_demo.run_if(resource_exists_and_changed::<DemoTimeline>),
                hotkeys.run_if(not(egui_wants_any_keyboard_input)),
                advance_clock,
            )
                .chain()
                .run_if(resource_exists::<DemoTimeline>),
        );
    }
}

#[derive(Resource, Debug, Clone, PartialEq)]
pub struct Playback {
    pub tick: Tick,
    pub playing: bool,
    /// Playback speed multiplier (1 = real time).
    pub speed: f64,
}

impl Default for Playback {
    fn default() -> Self {
        Self {
            tick: Tick::new(0.0),
            playing: false,
            speed: 1.0,
        }
    }
}

pub const SPEEDS: [f64; 6] = [0.1, 0.25, 0.5, 1.0, 2.0, 4.0];

/// Move the clock forward by `dt` seconds of wall time. Returns the new tick
/// and whether playback continues (it stops on reaching the end).
pub fn advance(
    tick: Tick,
    dt: f64,
    rate: TickRate,
    speed: f64,
    range: (Tick, Tick),
) -> (Tick, bool) {
    let next = tick + rate.ticks_in(dt * speed);
    if next.0 >= range.1.0 {
        (range.1, false)
    } else {
        (next.clamp(range.0, range.1), true)
    }
}

/// Step `n` whole ticks, landing on an integer tick: forward from 10.4 by 1
/// is 11, back from 10.4 by 1 is 10.
pub fn step_ticks(tick: Tick, n: i32, range: (Tick, Tick)) -> Tick {
    let base = if n > 0 { tick.0.floor() } else { tick.0.ceil() };
    Tick::new(base + f64::from(n)).clamp(range.0, range.1)
}

/// Step by seconds of demo time (not snapped to whole ticks).
pub fn step_seconds(tick: Tick, seconds: f64, rate: TickRate, range: (Tick, Tick)) -> Tick {
    (tick + rate.ticks_in(seconds)).clamp(range.0, range.1)
}

/// Where a round "starts" for jumping to it: the end of freeze time, or the
/// round start when the demo has no freeze-end event.
pub fn round_live_start(r: &RoundSpan) -> Tick {
    Tick::from_int(r.freeze_end_tick.or(r.start_tick).unwrap_or(r.end_tick))
}

/// Where Previous / Next round jumps from `tick`: the live start of the
/// first round after it, or of the last round before it. "Before" leaves
/// half a tick of slack, so pressing Previous at a round's start goes to
/// the round before it (like a media player's previous track).
pub fn round_jump(
    rounds: &[RoundSpan],
    tick: Tick,
    forward: bool,
    range: (Tick, Tick),
) -> Option<Tick> {
    const SLACK: f64 = 0.5;
    let starts = rounds.iter().map(|r| round_live_start(r).0);
    let t = if forward {
        starts
            .filter(|&s| s > tick.0 + SLACK)
            .min_by(f64::total_cmp)
    } else {
        starts
            .filter(|&s| s < tick.0 - SLACK)
            .max_by(f64::total_cmp)
    }?;
    Some(Tick::new(t).clamp(range.0, range.1))
}

/// Rewind to the start of a newly loaded demo (or to `--tick` for the first
/// one). Systems that read the playback tick when a demo loads run after this.
pub fn reset_on_new_demo(
    demo: Res<DemoTimeline>,
    cfg: Res<AppConfig>,
    mut used_start_tick: Local<bool>,
    mut playback: ResMut<Playback>,
    clip: Option<ResMut<crate::editor::Clipboard>>,
) {
    // A paste prompt about the old demo's tick range is no longer true.
    if let Some(mut clip) = clip {
        clip.pending = None;
    }
    let range = demo.0.tick_range();
    let mut start = range.map_or(Tick::new(0.0), |r| r.0);
    if let (Some(t), Some((lo, hi)), false) = (cfg.0.start_tick, range, *used_start_tick) {
        start = Tick::new(t).clamp(lo, hi);
    }
    *used_start_tick = true;
    *playback = Playback {
        tick: start,
        playing: false,
        speed: playback.speed,
    };
}

pub(crate) fn hotkeys(
    keys: Res<ButtonInput<KeyCode>>,
    bindings: Res<Bindings>,
    demo: Res<DemoTimeline>,
    mut playback: ResMut<Playback>,
) {
    let Some(range) = demo.0.tick_range() else {
        return;
    };
    let rate = demo.0.tick_rate();
    let shift = keys.any_pressed([KeyCode::ShiftLeft, KeyCode::ShiftRight]);
    let ctrl = keys.any_pressed([KeyCode::ControlLeft, KeyCode::ControlRight]);
    let alt = keys.any_pressed([KeyCode::AltLeft, KeyCode::AltRight]);
    for action in bindings.fired(|k| keys.just_pressed(k), shift, ctrl, alt) {
        match action {
            Action::PlayPause => {
                if !playback.playing && playback.tick.0 >= range.1.0 {
                    playback.tick = range.0;
                }
                playback.playing = !playback.playing;
            }
            Action::TickBack => {
                playback.playing = false;
                playback.tick = step_ticks(playback.tick, -1, range);
            }
            Action::TickForward => {
                playback.playing = false;
                playback.tick = step_ticks(playback.tick, 1, range);
            }
            Action::SecondBack => playback.tick = step_seconds(playback.tick, -1.0, rate, range),
            Action::SecondForward => playback.tick = step_seconds(playback.tick, 1.0, rate, range),
            Action::PrevRound | Action::NextRound => {
                let forward = action == Action::NextRound;
                if let Some(t) = round_jump(&demo.0.rounds, playback.tick, forward, range) {
                    playback.tick = t;
                }
            }
            // Editor actions: crate::editor.
            Action::AddKeyframe
            | Action::DeleteKeyframe
            | Action::ToggleCamera
            | Action::PrevPlayer
            | Action::NextPlayer
            | Action::Undo
            | Action::Redo
            | Action::Save
            | Action::SaveAs
            | Action::NewProject
            | Action::OpenProject
            | Action::OpenDemo
            | Action::Settings
            | Action::SelectAll
            | Action::ClearSelection
            | Action::NudgeBack
            | Action::NudgeForward
            | Action::NudgeSecondBack
            | Action::NudgeSecondForward
            | Action::Copy
            | Action::Paste
            | Action::DuplicatePath
            | Action::ToggleGuides
            | Action::MoveItemUp
            | Action::MoveItemDown
            | Action::DebugOverlay => {}
        }
    }
}

pub fn advance_clock(time: Res<Time>, demo: Res<DemoTimeline>, mut playback: ResMut<Playback>) {
    if !playback.playing {
        return;
    }
    let Some(range) = demo.0.tick_range() else {
        return;
    };
    let (tick, playing) = advance(
        playback.tick,
        time.delta_secs_f64(),
        demo.0.tick_rate(),
        playback.speed,
        range,
    );
    playback.tick = tick;
    playback.playing = playing;
}

#[cfg(test)]
mod tests {
    use super::*;

    const RANGE: (Tick, Tick) = (Tick::new(100.0), Tick::new(200.0));

    #[test]
    fn advances_by_tick_rate_and_stops_at_end() {
        let rate = TickRate::CS2_DEMO;
        let (t, playing) = advance(Tick::new(100.0), 0.5, rate, 1.0, RANGE);
        assert_eq!((t, playing), (Tick::new(132.0), true));
        let (t, _) = advance(Tick::new(100.0), 0.5, rate, 0.25, RANGE);
        assert_eq!(t, Tick::new(108.0));
        let (t, playing) = advance(Tick::new(190.0), 1.0, rate, 1.0, RANGE);
        assert_eq!((t, playing), (Tick::new(200.0), false));
    }

    #[test]
    fn tick_steps_land_on_whole_ticks() {
        assert_eq!(step_ticks(Tick::new(150.4), 1, RANGE), Tick::new(151.0));
        assert_eq!(step_ticks(Tick::new(150.4), -1, RANGE), Tick::new(150.0));
        assert_eq!(step_ticks(Tick::new(150.0), -1, RANGE), Tick::new(149.0));
        assert_eq!(step_ticks(Tick::new(200.0), 1, RANGE), Tick::new(200.0));
        assert_eq!(step_ticks(Tick::new(100.0), -1, RANGE), Tick::new(100.0));
    }

    fn round(num: i32, start: i32, freeze_end: Option<i32>, end: i32) -> RoundSpan {
        RoundSpan {
            num,
            start_tick: Some(start),
            freeze_end_tick: freeze_end,
            end_tick: end,
            official_end_tick: None,
            winner: sightline_demo::Team::None,
        }
    }

    #[test]
    fn round_jumps_go_to_the_end_of_freeze_time() {
        let rounds = [
            round(1, 100, Some(120), 140),
            round(2, 150, Some(170), 190),
            round(3, 192, None, 200),
        ];
        let jump = |t: f64, fwd| round_jump(&rounds, Tick::new(t), fwd, RANGE).map(|t| t.0);
        assert_eq!(jump(100.0, true), Some(120.0));
        assert_eq!(jump(120.0, true), Some(170.0));
        assert_eq!(jump(175.0, true), Some(192.0), "no freeze end: round start");
        assert_eq!(jump(195.0, true), None);
        assert_eq!(
            jump(175.0, false),
            Some(170.0),
            "back to this round's start"
        );
        assert_eq!(
            jump(170.2, false),
            Some(120.0),
            "at a start: the round before"
        );
        assert_eq!(jump(110.0, false), None);
        assert_eq!(round_jump(&[], Tick::new(150.0), true, RANGE), None);
    }

    #[test]
    fn second_steps_use_the_demo_rate() {
        let rate = TickRate::new(128.0).unwrap();
        let wide = (Tick::new(0.0), Tick::new(1000.0));
        assert_eq!(
            step_seconds(Tick::new(300.5), 1.0, rate, wide),
            Tick::new(428.5)
        );
        assert_eq!(
            step_seconds(Tick::new(50.0), -1.0, rate, wide),
            Tick::new(0.0)
        );
    }
}
