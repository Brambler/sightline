//! The startup animation: the logo animation from `docs/branding.md`,
//! played once over the whole window when the app starts.
//!
//! The frames are PNGs in `assets/branding/splash/`, made from the MP4 by
//! `tools/branding/make-splash.ps1` and compiled into the exe by `build.rs`
//! (`FRAMES`). They play at [`FPS`]; the last one holds until [`HOLD_UNTIL`],
//! then the splash fades out over [`FADE`]. Any key or mouse button skips it
//! (a quicker fade from wherever it is). The clock steps by at most a 30th of
//! a second per frame, so a slow first frame (pipelines compiling, a demo
//! loading) slows the animation instead of jumping it ahead.
//!
//! It is an egui `Area` at `Order::Tooltip`, above the start screen's modal,
//! that takes every pointer event while it shows. Only the frame being shown
//! is decoded, into one texture. Not shown with `--screenshot` or a headless
//! render, when Settings > Interface turns it off (`startup_animation`), or
//! with Reduce motion (`main`).

use bevy::asset::RenderAssetUsages;
use bevy::image::{CompressedImageFormats, Image, ImageSampler, ImageType};
use bevy::prelude::{
    App, ButtonInput, IntoScheduleConfigs, KeyCode, MouseButton, Plugin, Res, ResMut, Resource,
    Time,
};
use bevy::time::Real;
use bevy_egui::{EguiContexts, EguiPrimaryContextPass, egui};

include!(concat!(env!("OUT_DIR"), "/splash_frames.rs"));

/// The MP4's frame rate.
const FPS: f32 = 60.0;
/// When the fade starts, in seconds; the last frame holds until then.
const HOLD_UNTIL: f32 = 2.95;
/// How long the fade out lasts, in seconds.
const FADE: f32 = 0.35;
/// How long the fade lasts after a skip, from the alpha it had.
const SKIP_FADE: f32 = 0.2;
/// The widest the logo is drawn, in points, and its share of the window.
const MAX_WIDTH: f32 = 760.0;
const WIDTH_SHARE: f32 = 0.55;

pub struct SplashPlugin {
    /// Whether to play it at all (`main` decides).
    pub show: bool,
}

impl Plugin for SplashPlugin {
    fn build(&self, app: &mut App) {
        if !self.show || FRAMES.is_empty() {
            return;
        }
        app.insert_resource(Splash::default())
            .add_systems(EguiPrimaryContextPass, splash.run_if(playing));
    }
}

#[derive(Resource, Default)]
struct Splash {
    /// Seconds since it started.
    clock: f32,
    /// When it was skipped (clock) and the alpha it had then.
    skipped: Option<(f32, f32)>,
    /// The frame in `texture`, and the texture.
    shown: Option<usize>,
    texture: Option<egui::TextureHandle>,
    /// The frames' background, taken from the first frame's corner.
    background: Option<egui::Color32>,
    done: bool,
}

fn playing(splash: Res<Splash>) -> bool {
    !splash.done
}

/// The frame shown at `clock` seconds: frames at [`FPS`], then the last.
fn frame_at(clock: f32, frames: usize) -> usize {
    let n = (clock.max(0.0) * FPS) as usize;
    n.min(frames.saturating_sub(1))
}

/// The splash's opacity at `clock`, 1 until the fade and 0 when it's over.
/// `skipped` is when it was skipped and the opacity it had then.
fn alpha(clock: f32, skipped: Option<(f32, f32)>) -> f32 {
    let natural = (1.0 - (clock - HOLD_UNTIL) / FADE).clamp(0.0, 1.0);
    match skipped {
        Some((at, from)) => {
            let skip = from * (1.0 - (clock - at) / SKIP_FADE).clamp(0.0, 1.0);
            skip.min(natural)
        }
        None => natural,
    }
}

/// Decodes one of `FRAMES` into an egui image.
fn decode(png: &[u8]) -> Option<egui::ColorImage> {
    let image = Image::from_buffer(
        png,
        ImageType::Extension("png"),
        CompressedImageFormats::NONE,
        true,
        ImageSampler::Default,
        RenderAssetUsages::MAIN_WORLD,
    )
    .ok()?;
    let size = [image.width() as usize, image.height() as usize];
    let data = image.data?;
    (data.len() == size[0] * size[1] * 4)
        .then(|| egui::ColorImage::from_rgba_unmultiplied(size, &data))
}

fn splash(
    mut contexts: EguiContexts,
    mut splash: ResMut<Splash>,
    time: Res<Time<Real>>,
    keys: Res<ButtonInput<KeyCode>>,
    mouse: Res<ButtonInput<MouseButton>>,
) -> bevy::prelude::Result {
    let ctx = contexts.ctx_mut()?.clone();
    let s = &mut *splash;
    // Step after the first pass, so the animation starts on its first frame.
    if s.texture.is_some() {
        s.clock += time.delta_secs().min(1.0 / 30.0);
    }
    if s.skipped.is_none()
        && (keys.get_just_pressed().len() > 0 || mouse.get_just_pressed().len() > 0)
    {
        s.skipped = Some((s.clock, alpha(s.clock, None)));
    }
    let a = alpha(s.clock, s.skipped);
    if a <= 0.0 {
        s.done = true;
        s.texture = None;
        return Ok(());
    }

    let frame = frame_at(s.clock, FRAMES.len());
    if s.shown != Some(frame) {
        if let Some(image) = decode(FRAMES[frame]) {
            if s.background.is_none() {
                s.background = Some(image.pixels[0]);
            }
            match &mut s.texture {
                Some(t) => t.set(image, egui::TextureOptions::LINEAR),
                None => {
                    s.texture =
                        Some(ctx.load_texture("splash", image, egui::TextureOptions::LINEAR));
                }
            }
        }
        s.shown = Some(frame);
    }
    let Some(texture) = &s.texture else {
        // The first frame didn't decode: nothing to show.
        s.done = true;
        return Ok(());
    };

    let screen = ctx.content_rect();
    let background = s.background.unwrap_or(egui::Color32::BLACK);
    let tint = egui::Color32::WHITE.gamma_multiply(a);
    let [w, h] = texture.size_vec2().into();
    let width = (screen.width() * WIDTH_SHARE).min(MAX_WIDTH);
    let logo = egui::Rect::from_center_size(screen.center(), egui::vec2(width, width * h / w));
    egui::Area::new(egui::Id::new("splash"))
        .order(egui::Order::Tooltip)
        .fixed_pos(screen.min)
        .interactable(true)
        .show(&ctx, |ui| {
            // Takes every click and hover under it while it shows.
            ui.allocate_rect(screen, egui::Sense::click_and_drag());
            let painter = ui.painter();
            painter.rect_filled(screen, 0.0, background.gamma_multiply(a));
            painter.image(
                texture.id(),
                logo,
                egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                tint,
            );
        });
    ctx.request_repaint();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_are_compiled_in_and_decode() {
        assert!(FRAMES.len() >= 2);
        let first = decode(FRAMES[0]).expect("first frame decodes");
        let last = decode(FRAMES[FRAMES.len() - 1]).expect("last frame decodes");
        assert_eq!(first.size, last.size);
        assert!(first.size[0] > first.size[1], "the logo is wide");
    }

    #[test]
    fn frames_play_at_the_mp4_rate_then_hold() {
        assert_eq!(frame_at(0.0, 150), 0);
        assert_eq!(frame_at(1.0, 150), 60);
        assert_eq!(frame_at(2.49, 150), 149);
        assert_eq!(frame_at(10.0, 150), 149, "the last frame holds");
        assert_eq!(frame_at(-1.0, 150), 0);
        assert!(
            (FRAMES.len() as f32) / FPS <= HOLD_UNTIL,
            "every frame plays before the fade"
        );
    }

    #[test]
    fn it_fades_out_after_the_hold() {
        assert_eq!(alpha(0.0, None), 1.0);
        assert_eq!(alpha(HOLD_UNTIL, None), 1.0);
        assert!((alpha(HOLD_UNTIL + FADE / 2.0, None) - 0.5).abs() < 1e-4);
        assert!(alpha(HOLD_UNTIL + FADE, None) < 1e-4);
        assert_eq!(alpha(HOLD_UNTIL + FADE + 0.01, None), 0.0);
    }

    #[test]
    fn a_skip_fades_quickly_from_where_it_was() {
        let at = 1.0;
        assert_eq!(alpha(at, Some((at, 1.0))), 1.0);
        assert!((alpha(at + SKIP_FADE / 2.0, Some((at, 1.0))) - 0.5).abs() < 1e-4);
        assert_eq!(alpha(at + SKIP_FADE, Some((at, 1.0))), 0.0);
        // Skipped halfway through the natural fade: never brighter than it was.
        let at = HOLD_UNTIL + FADE / 2.0;
        let from = alpha(at, None);
        assert!(alpha(at + 0.01, Some((at, from))) < from);
        assert_eq!(alpha(at + SKIP_FADE, Some((at, from))), 0.0);
    }
}
