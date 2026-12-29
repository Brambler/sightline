//! Idle redraw: Sightline draws a frame only when something can have
//! changed, to save GPU and power (research §14, "Idle redraw").
//!
//! bevy_winit runs `Reactive`: a frame on any window or input event (mouse
//! motion included while focused), on egui's `request_repaint()`, on a
//! `RequestRedraw` message, and otherwise every [`IDLE_WAKE`], which also
//! picks up results from background threads (start screen scan, render
//! checks, a render's progress).
//!
//! What has to keep drawing asks for it here, in `Last`:
//!
//! - every frame ([`RequestRedraw`]) while the demo plays, a key or mouse
//!   button is held (flying, looking, dragging), the camera glides, a new
//!   key's ring spreads ([`Redraw::keep`]), or something loads: the demo, the
//!   map, a map import, player models, map or model textures, HLAE setup, or render
//!   pipelines still compiling;
//! - [`SLOW_WAKE`] (30 per second) while a slow egui pulse shows
//!   ([`animate_slowly`]: breathing warnings, the tour's ring, the Render
//!   button while a render runs). bevy_egui wakes the app only for a zero
//!   delay, so a slow animation changes the update mode instead; the mode
//!   changes only when the pulse starts or stops.
//!
//! Short egui animations (toasts, timeline zoom, the splash) keep calling
//! `request_repaint()`. `request_repaint_after` is not used: bevy_egui turns
//! any delay into a redraw every frame; [`IDLE_WAKE`] covers what it was for.
//!
//! While a file dialog is open `files::idle_while_dialog` owns the update
//! mode and nothing here asks for frames. With `--screenshot`, `--render` or
//! `--render-all` the plugin is off and the app draws continuously (the
//! capture counts frames).
//!
//! After an idle gap the next frame's `Time` delta would be the whole gap,
//! so the first step of playback or flying would jump. While idle,
//! `Time<Virtual>`'s largest step is [`WAKE_STEP`]; the demo tick is still
//! advanced only by playback, through the tick rate.

use std::time::Duration;

use bevy::input::ButtonInput;
use bevy::prelude::{
    App, KeyCode, Last, Local, MessageWriter, MouseButton, Plugin, Query, Res, ResMut, Resource,
    Time, Virtual, With,
};
use bevy::window::RequestRedraw;
use bevy::winit::{UpdateMode, WinitSettings};
use bevy_egui::{EguiContext, PrimaryEguiContext, egui};

use crate::camera::Glide;
use crate::capture::PipelinesReady;
use crate::demo::DemoStatus;
use crate::files::FileDialogs;
use crate::hlae_setup::HlaeSetup;
use crate::map_import::MapImport;
use crate::map_textures::{MapTextures, TextureState};
use crate::playback::Playback;
use crate::player_models::PlayerModels;
use crate::scene::MapStatus;
use crate::start_screen::DemoScan;

/// The longest wait between frames when nothing happens.
pub const IDLE_WAKE: Duration = Duration::from_millis(250);
/// The wait between frames while a slow pulse shows (30 per second).
pub const SLOW_WAKE: Duration = Duration::from_micros(33_333);
/// The largest `Time<Virtual>` step of the first frame after an idle gap
/// (one frame at 60 per second).
pub const WAKE_STEP: Duration = Duration::from_micros(16_667);

/// Set by Bevy-side animations that need the next frame too (the new key's
/// ring). Cleared each frame.
#[derive(Resource, Default, Debug)]
pub struct Redraw {
    keep: bool,
}

impl Redraw {
    /// Ask for the next frame.
    pub fn keep(&mut self) {
        self.keep = true;
    }
}

/// Ask for frames at [`SLOW_WAKE`] for this pass: for slow egui pulses,
/// instead of `request_repaint()`.
pub fn animate_slowly(ctx: &egui::Context) {
    ctx.data_mut(|d| d.insert_temp(slow_id(), true));
}

fn slow_id() -> egui::Id {
    egui::Id::new("sightline-redraw-slow")
}

pub struct RedrawPlugin {
    /// Off for `--screenshot` and headless renders, which draw continuously.
    pub enabled: bool,
}

impl Plugin for RedrawPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<Redraw>();
        if !self.enabled {
            return;
        }
        crate::capture::track_pipelines(app);
        app.insert_resource(winit_settings(IDLE_WAKE))
            .add_systems(Last, request_frames);
    }
}

/// Reactive with `wait`: focused, any input wakes the app; unfocused, mouse
/// motion elsewhere doesn't.
pub fn winit_settings(wait: Duration) -> WinitSettings {
    WinitSettings {
        focused_mode: UpdateMode::reactive(wait),
        unfocused_mode: UpdateMode::reactive_low_power(wait),
    }
}

/// What is going on this frame.
#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub struct Activity {
    /// A file dialog is open.
    pub dialog: bool,
    pub playing: bool,
    /// A key or mouse button is held.
    pub held: bool,
    /// A glide, a new key's ring.
    pub animating: bool,
    /// Something loads or compiles.
    pub loading: bool,
    /// A slow egui pulse shows.
    pub slow: bool,
}

/// How the next frame comes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pace {
    /// A file dialog owns the update mode.
    Dialog,
    /// Right away.
    EveryFrame,
    /// After [`SLOW_WAKE`] unless something happens first.
    Slow,
    /// After [`IDLE_WAKE`] unless something happens first.
    Idle,
}

impl Pace {
    pub fn of(a: Activity) -> Self {
        if a.dialog {
            Self::Dialog
        } else if a.playing || a.held || a.animating || a.loading {
            Self::EveryFrame
        } else if a.slow {
            Self::Slow
        } else {
            Self::Idle
        }
    }

    /// The update mode's wait (`None`: leave it to the dialog). A pulse
    /// that shows while frames come anyway keeps its wait, so the mode
    /// doesn't flip back and forth.
    pub fn wait(self, slow: bool) -> Option<Duration> {
        match self {
            Self::Dialog => None,
            _ if slow => Some(SLOW_WAKE),
            _ => Some(IDLE_WAKE),
        }
    }

    /// Whether the next frame's time step may be a whole idle gap.
    pub fn may_idle(self) -> bool {
        matches!(self, Self::Dialog | Self::Idle)
    }
}

/// Ask for the frames this one needs (see the module docs), and cap the next
/// frame's virtual time step while idle.
#[allow(clippy::too_many_arguments)]
fn request_frames(
    (playback, glide, mut redraw): (Res<Playback>, Res<Glide>, ResMut<Redraw>),
    (keys, mouse): (Res<ButtonInput<KeyCode>>, Res<ButtonInput<MouseButton>>),
    (demo, map, import, models): (
        Res<DemoStatus>,
        Res<MapStatus>,
        Res<MapImport>,
        Res<PlayerModels>,
    ),
    (textures, hlae, scan, pipelines): (
        Res<MapTextures>,
        Res<HlaeSetup>,
        Res<DemoScan>,
        Res<PipelinesReady>,
    ),
    (app_update, reshade, addons): (
        Res<crate::app_update::AppUpdate>,
        Option<Res<crate::reshade_setup::ReShadeSetup>>,
        Option<Res<crate::addons::AddonPage>>,
    ),
    (dialogs, model_textures, mut egui_ctx): (
        Res<FileDialogs>,
        Res<crate::model_textures::ModelTextures>,
        Query<&mut EguiContext, With<PrimaryEguiContext>>,
    ),
    (mut winit, renderers): (ResMut<WinitSettings>, Res<crate::renderer::Renderers>),
    mut requests: MessageWriter<RequestRedraw>,
    (mut time, mut default_max): (ResMut<Time<Virtual>>, Local<Option<Duration>>),
    mut last: Local<Option<Activity>>,
) {
    let slow = egui_ctx
        .iter_mut()
        .any(|mut c| c.get_mut().data_mut(|d| d.remove_temp::<bool>(slow_id())) == Some(true));
    let activity = Activity {
        dialog: dialogs.busy(),
        playing: playback.playing,
        held: keys.get_pressed().next().is_some() || mouse.get_pressed().next().is_some(),
        animating: glide.active() || std::mem::take(&mut redraw.keep),
        loading: demo.is_loading()
            || matches!(*map, MapStatus::Loading { .. })
            || import.is_running()
            || models.is_working()
            || textures.state == TextureState::Reading
            || model_textures.is_reading()
            || hlae.is_working()
            || app_update.is_working()
            || reshade.is_some_and(|r| r.is_working())
            || addons.is_some_and(|a| a.is_working())
            || renderers.wants_frames()
            || scan.is_running()
            || !pipelines.0,
        slow,
    };
    let pace = Pace::of(activity);
    if *last != Some(activity) {
        bevy::log::debug!("redraw: {pace:?} ({activity:?})");
        *last = Some(activity);
    }
    if pace == Pace::EveryFrame {
        requests.write(RequestRedraw);
    }
    if let Some(wait) = pace.wait(slow) {
        let want = winit_settings(wait);
        // Write only on a change: bevy_winit redraws when the mode changes.
        if winit.focused_mode != want.focused_mode || winit.unfocused_mode != want.unfocused_mode {
            *winit = want;
        }
    }
    let default_max = *default_max.get_or_insert_with(|| time.max_delta());
    let max = if pace.may_idle() {
        WAKE_STEP
    } else {
        default_max
    };
    if time.max_delta() != max {
        time.set_max_delta(max);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn idle_when_nothing_happens() {
        assert_eq!(Pace::of(Activity::default()), Pace::Idle);
        assert_eq!(Pace::Idle.wait(false), Some(IDLE_WAKE));
        assert!(Pace::Idle.may_idle());
    }

    #[test]
    fn every_frame_while_busy() {
        let busy = [
            Activity {
                playing: true,
                ..Activity::default()
            },
            Activity {
                held: true,
                ..Activity::default()
            },
            Activity {
                animating: true,
                ..Activity::default()
            },
            Activity {
                loading: true,
                ..Activity::default()
            },
        ];
        for a in busy {
            assert_eq!(Pace::of(a), Pace::EveryFrame, "{a:?}");
            assert!(!Pace::of(a).may_idle());
        }
    }

    #[test]
    fn slow_pulse_waits_less_and_keeps_its_wait_while_busy() {
        let pulse = Activity {
            slow: true,
            ..Activity::default()
        };
        assert_eq!(Pace::of(pulse), Pace::Slow);
        assert_eq!(Pace::Slow.wait(true), Some(SLOW_WAKE));
        // Playing with a pulse on screen: every frame, but the mode stays
        // the pulse's, so it doesn't change when playback stops.
        let both = Activity {
            playing: true,
            ..pulse
        };
        assert_eq!(Pace::of(both), Pace::EveryFrame);
        assert_eq!(Pace::of(both).wait(true), Some(SLOW_WAKE));
        assert_eq!(Pace::EveryFrame.wait(false), Some(IDLE_WAKE));
    }

    #[test]
    fn a_dialog_wins() {
        let a = Activity {
            dialog: true,
            playing: true,
            loading: true,
            slow: true,
            ..Activity::default()
        };
        assert_eq!(Pace::of(a), Pace::Dialog);
        assert_eq!(Pace::Dialog.wait(true), None);
        assert!(Pace::Dialog.may_idle());
    }

    #[test]
    fn slow_wake_is_faster_than_idle_and_wake_step_is_a_frame() {
        assert!(SLOW_WAKE < IDLE_WAKE);
        assert!(WAKE_STEP < SLOW_WAKE);
        // `files::DIALOG_WAKE` and the polls that used to ask for a repaint
        // after 250 ms rely on this.
        assert!(IDLE_WAKE <= crate::files::DIALOG_WAKE);
    }
}
