//! A schematic of the HUD a shot records (POV plan, Phase E): the kill
//! feed, the crosshair and, for "Game", boxes where CS2's HUD sits. Drawn
//! over the key preview's eyes view and over the viewport while it looks
//! through a selected POV shot or the active path's camera.
//!
//! It is a mock-up, not CS2's art: the kill feed is built from the demo's
//! kills (who, weapon, headshot, the POV player's notices highlighted) with
//! CS2's own timings and colours, read from `huddeathnotice.vcss_c` in
//! `pak01_dir.vpk` (research §22.14). The sky, viewmodel, post-processing
//! and colour grade show only in the render, and the viewport's mock-up
//! says so.

use std::borrow::Cow;

use bevy_egui::egui::{self, Color32, FontId, Painter, Pos2, Rect, Stroke, pos2, vec2};
use sightline_core::names::PlayerNames;
use sightline_core::visuals::{HudMode, KillFeed, Radar, TakeKind, Visuals};
use sightline_core::{Crosshair, VisualSettings};
use sightline_demo::{KillEvent, Player, Team, Timeline};
use sightline_hlae::render::RenderSettings;

use crate::camera::{PathView, ViewMode};
use crate::editor::{self, Selection};
use crate::project::Document;
use crate::theme;

/// `DeathNoticeLifetime`: seconds a notice stays before it fades.
pub const LIFETIME: f64 = 5.0;
/// `DeathNoticeLocalPlayerLifetimeMod`: the highlighted player's notices
/// stay this many times longer.
pub const LOCAL_PLAYER_MOD: f64 = 1.5;
/// `DeathNoticeFadeOutTime`: seconds a notice takes to fade.
pub const FADE_OUT: f64 = 1.0;

/// CS2's kill feed colours (`huddeathnotice.vcss_c`).
const CT_NAME: Color32 = Color32::from_rgb(0x6f, 0x9c, 0xe6);
const T_NAME: Color32 = Color32::from_rgb(0xea, 0xbe, 0x54);
const FADED_NAME: Color32 = Color32::from_rgb(0x88, 0x88, 0x88);
const KILLER_BORDER: Color32 = Color32::from_rgb(0xe1, 0x00, 0x00);
/// `#000000e7`.
const KILLER_FILL: (u8, u8, u8, u8) = (0, 0, 0, 0xe7);
/// `#630606d2`.
const VICTIM_FILL: (u8, u8, u8, u8) = (0x63, 0x06, 0x06, 0xd2);
/// A plain notice's background is CS2's blurred `hud-blur-bg-color`,
/// whose value isn't in the file; a dark glass stands in for it.
const PLAIN_FILL: (u8, u8, u8, u8) = (0, 0, 0, 0x90);

/// Layout in CS2's 1080-pixel HUD units (`huddeathnotice.vcss_c`).
const HUD_HEIGHT: f32 = 1080.0;
const FEED_TOP: f32 = 72.0;
const FEED_RIGHT: f32 = 10.0;
const NOTICE_GAP: f32 = 3.0;
const NOTICE_PAD: [f32; 4] = [6.0, 10.0, 3.0, 10.0];
const NAME_SIZE: f32 = 16.0;
/// Names longer than this are cut (CS2: `max-width: 160px`, ellipsis).
const NAME_CHARS: usize = 16;
/// Below this text size the notices are drawn as plain bars.
const MIN_TEXT: f32 = 7.0;

/// What the shown camera records, for the mock-up.
#[derive(Clone, Debug)]
pub struct Shown<'a> {
    pub visuals: Cow<'a, VisualSettings>,
    /// The POV shot's player (index into the timeline's players); `None`
    /// for a camera path.
    pub pov: Option<u16>,
    /// Through the player's eyes (not a follow shot or a path).
    pub eyes: bool,
}

impl<'a> Shown<'a> {
    /// What a `kind` shot shows: its `own` look, or the project's.
    pub fn new(
        render: &'a RenderSettings,
        own: Option<&'a Visuals>,
        pov: Option<u16>,
        kind: TakeKind,
    ) -> Self {
        Self {
            visuals: render.visuals_of(own, kind),
            pov,
            eyes: kind == TakeKind::Pov,
        }
    }
}

/// What the viewport is looking through, if it records a HUD: the
/// selected POV shot's eyes or follow camera, else the active path's
/// camera.
pub fn shown<'a>(
    doc: &'a Document,
    sel: &Selection,
    view: &PathView,
    tl: &Timeline,
) -> Option<Shown<'a>> {
    view.pose?;
    if let Some(shot) = sel.active_shot(doc) {
        let pov = editor::player_index(tl, shot.player);
        // The viewport may be auditioning a different camera on this player.
        let kind = if view.follow {
            TakeKind::Follow
        } else {
            TakeKind::Pov
        };
        if view.watch.is_some() && view.watch == pov {
            return Some(Shown::new(&doc.render, shot.visuals.as_ref(), pov, kind));
        }
    }
    if view.mode() != ViewMode::Path {
        return None;
    }
    let path = sel.active(doc)?;
    Some(Shown::new(
        &doc.render,
        path.visuals.as_ref(),
        None,
        TakeKind::Path,
    ))
}

/// The pieces of the HUD a shot records.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Parts {
    pub kill_feed: bool,
    /// CS2's own crosshair (the player's, research §23.8).
    pub game_crosshair: bool,
    /// The crosshair Sightline draws on the frames afterwards.
    pub drawn_crosshair: bool,
    /// Health, ammo and the team bar ("Game").
    pub game_boxes: bool,
    pub radar: bool,
}

/// Which pieces show, by the HUD mode CS2 records with
/// ([`VisualSettings::recorded_hud`]).
pub fn parts(v: &VisualSettings, eyes: bool) -> Parts {
    let hud = v.recorded_hud(eyes);
    let crosshair_hud = matches!(hud, HudMode::CrosshairKillFeed | HudMode::Game);
    Parts {
        kill_feed: hud.shows_kill_feed(),
        game_crosshair: eyes && crosshair_hud && !v.hides_game_crosshair(eyes),
        drawn_crosshair: v.drawn_crosshair(eyes).is_some(),
        game_boxes: hud == HudMode::Game,
        radar: match v.radar {
            Radar::Shown => true,
            Radar::Hidden => false,
            Radar::Game => hud == HudMode::Game,
        },
    }
}

/// How a notice is marked for the highlighted player.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mark {
    Plain,
    /// The highlighted player killed: red border.
    Killer,
    /// The highlighted player died: red background.
    Victim,
}

/// One notice on screen.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Notice {
    /// Index into the timeline's kills.
    pub kill: usize,
    pub mark: Mark,
    /// 1 while it stays, falling to 0 while it fades.
    pub alpha: f32,
}

/// The notices on screen at `tick`, oldest first (CS2 adds them at the
/// bottom: `flow-children: down`). `pov` is the shot's player; only it can
/// be highlighted (camera paths highlight nobody, research §22.13).
pub fn notices(
    kills: &[KillEvent],
    tick: f64,
    tick_rate: f64,
    feed: &KillFeed,
    pov: Option<u16>,
) -> Vec<Notice> {
    let highlight = pov.filter(|_| feed.highlight_pov);
    // A set lifetime comes with `lifetimeMod 1` (render.rs), so every
    // notice lasts exactly that long.
    let (life, local) = match feed.lifetime.filter(|t| t.is_finite() && *t > 0.0) {
        Some(t) => (t, 1.0),
        None => (LIFETIME, LOCAL_PLAYER_MOD),
    };
    let rate = tick_rate.max(1.0);
    kills
        .iter()
        .enumerate()
        .filter(|(_, k)| !(feed.only_pov_kills && pov.is_some() && k.attacker != pov))
        .filter_map(|(i, k)| {
            let age = (tick - f64::from(k.tick)) / rate;
            let mark = match highlight {
                Some(p) if k.attacker == Some(p) => Mark::Killer,
                Some(p) if k.victim == Some(p) => Mark::Victim,
                _ => Mark::Plain,
            };
            let stays = if mark == Mark::Plain {
                life
            } else {
                life * local
            };
            if !(0.0..stays + FADE_OUT).contains(&age) {
                return None;
            }
            let alpha = if age < stays {
                1.0
            } else {
                1.0 - (age - stays) / FADE_OUT
            };
            Some(Notice {
                kill: i,
                mark,
                alpha: alpha as f32,
            })
        })
        .collect()
}

/// The name a player shows under: the project's custom name for them first
/// (`names`, project v5); else with `replace` (Replace names: recordings and
/// this mock-up only; editor views pass false, `names::editor_name`)
/// "Player k", numbered among the players with a SteamID (CS2
/// numbers by controller entity, which the timeline's order only
/// approximates); else their own name, cut to `NAME_CHARS`. Bots have no
/// SteamID, so they keep their names. "World" for no player.
pub fn shown_name(
    players: &[Player],
    index: Option<u16>,
    replace: bool,
    names: &PlayerNames,
) -> String {
    let Some(p) = index.and_then(|i| players.get(usize::from(i))) else {
        return "World".into();
    };
    if let Some(name) = p.steamid.and_then(|id| names.get(id)) {
        return name.to_owned();
    }
    if replace && p.steamid.is_some() {
        let k = players[..usize::from(index.unwrap_or_default())]
            .iter()
            .filter(|q| q.steamid.is_some())
            .count();
        return format!("Player {}", k + 1);
    }
    if p.name.chars().count() > NAME_CHARS {
        let cut: String = p.name.chars().take(NAME_CHARS - 1).collect();
        format!("{cut}…")
    } else {
        p.name.clone()
    }
}

fn team_name(team: Team) -> Color32 {
    match team {
        Team::Ct => CT_NAME,
        Team::T => T_NAME,
        Team::None => FADED_NAME,
    }
}

fn rgba((r, g, b, a): (u8, u8, u8, u8), alpha: f32) -> Color32 {
    Color32::from_rgba_unmultiplied(r, g, b, (f32::from(a) * alpha) as u8)
}

/// Draws the mock-up into `rect`, the recorded frame, with the project's
/// custom player `names` in the kill feed. `tag` adds the "mock-up" note
/// when anything is drawn (the viewport; the key preview is too small for
/// it).
pub fn paint_named(
    painter: &Painter,
    rect: Rect,
    shown: Shown,
    tl: &Timeline,
    tick: f64,
    tag: bool,
    names: &PlayerNames,
) {
    draw(painter, rect, shown, tl, tick, tag, Some(names));
}

/// The mock-up for an add-on's picture (research §28): players are "Player
/// 3", by the index the add-on knows them by, and no text comes from the
/// demo.
pub(crate) fn remote(painter: &Painter, rect: Rect, shown: Shown, tl: &Timeline, tick: f64) {
    draw(painter, rect, shown, tl, tick, false, None);
}

/// `names` is `None` for the anonymous mock-up ([`remote`]).
fn draw(
    painter: &Painter,
    rect: Rect,
    shown: Shown,
    tl: &Timeline,
    tick: f64,
    tag: bool,
    names: Option<&PlayerNames>,
) {
    let painter = painter.with_clip_rect(rect.intersect(painter.clip_rect()));
    let scale = rect.height() / HUD_HEIGHT;
    let v = &*shown.visuals;
    let parts = parts(v, shown.eyes);
    if parts.game_boxes || parts.radar {
        boxes(&painter, rect, scale, parts);
    }
    if parts.kill_feed {
        let list = notices(
            &tl.kills,
            tick,
            tl.tick_rate().hz(),
            &v.kill_feed,
            shown.pov,
        );
        kill_feed(&painter, rect, scale, tl, &list, v.replace_names, names);
    }
    if parts.drawn_crosshair
        && let Some(c) = v.drawn_crosshair(shown.eyes)
    {
        crosshair(&painter, rect, c);
    } else if parts.game_crosshair {
        // The game draws the player's own; the demo has their code.
        let own = shown
            .pov
            .and_then(|p| tl.players.get(usize::from(p)))
            .and_then(|p| p.crosshair.as_deref())
            .and_then(|code| Crosshair::from_code(code).ok())
            .filter(Crosshair::drawable);
        crosshair(&painter, rect, &own.unwrap_or_default());
    }
    if tag && parts != Parts::default() {
        let text = "HUD mock-up · sky, gun and colour grade show in the render only";
        let pos = rect.left_bottom() + vec2(8.0, -8.0);
        let galley = painter.layout_no_wrap(
            text.to_owned(),
            FontId::proportional(11.0),
            theme::egui_rgb(theme::MUTED),
        );
        let bg = Rect::from_min_size(pos - vec2(0.0, galley.size().y), galley.size())
            .expand2(vec2(5.0, 2.0));
        painter.rect_filled(bg, 3.0, theme::tint(theme::S1, 200));
        painter.galley(bg.min + vec2(5.0, 2.0), galley, Color32::WHITE);
    }
}

/// Health, ammo, the team bar and the radar, as labelled outlines.
fn boxes(painter: &Painter, rect: Rect, scale: f32, parts: Parts) {
    let fill = Color32::from_rgba_unmultiplied(0, 0, 0, 70);
    let line = Stroke::new(1.0, Color32::from_rgba_unmultiplied(255, 255, 255, 90));
    let font = (13.0 * scale * 1.4).max(0.0);
    let at = |x: f32, y: f32, w: f32, h: f32| {
        Rect::from_min_size(
            pos2(
                rect.min.x + x * rect.width(),
                rect.min.y + y * rect.height(),
            ),
            vec2(w * rect.width(), h * rect.height()),
        )
    };
    let put = |r: Rect, label: &str| {
        painter.rect(r, 3.0, fill, line, egui::StrokeKind::Inside);
        if font >= MIN_TEXT {
            painter.text(
                r.center(),
                egui::Align2::CENTER_CENTER,
                label,
                FontId::proportional(font),
                Color32::from_rgba_unmultiplied(255, 255, 255, 150),
            );
        }
    };
    if parts.game_boxes {
        put(at(0.36, 0.0, 0.28, 0.055), "Team bar");
        put(at(0.012, 0.93, 0.16, 0.055), "Health · armour");
        put(at(0.83, 0.93, 0.158, 0.055), "Ammo");
    }
    if parts.radar {
        let side = 0.22 * rect.height();
        let r = Rect::from_min_size(
            rect.min + vec2(0.012 * rect.width(), 0.02 * rect.height()),
            vec2(side, side),
        );
        put(r, "Radar");
    }
}

/// The kill feed, top right.
fn kill_feed(
    painter: &Painter,
    rect: Rect,
    scale: f32,
    tl: &Timeline,
    list: &[Notice],
    replace: bool,
    names: Option<&PlayerNames>,
) {
    let name = |who: Option<u16>| match (names, who) {
        (Some(names), _) => shown_name(&tl.players, who, replace, names),
        (None, Some(i)) => format!("Player {i}"),
        (None, None) => "World".into(),
    };
    let size = NAME_SIZE * scale;
    let text = size >= MIN_TEXT;
    let [pad_top, pad_right, pad_bottom, pad_left] = NOTICE_PAD.map(|p| p * scale);
    let row = if text {
        size * 1.25 + pad_top + pad_bottom
    } else {
        (NAME_SIZE * 1.25 + NOTICE_PAD[0] + NOTICE_PAD[2]) * scale
    }
    .max(2.0);
    let right = rect.max.x - FEED_RIGHT * scale;
    let mut y = rect.min.y + FEED_TOP * scale;
    for n in list {
        let Some(k) = tl.kills.get(n.kill) else {
            continue;
        };
        let a = n.alpha;
        let (fill, border) = match n.mark {
            Mark::Plain => (rgba(PLAIN_FILL, a), None),
            Mark::Killer => (rgba(KILLER_FILL, a), Some(KILLER_BORDER.gamma_multiply(a))),
            Mark::Victim => (rgba(VICTIM_FILL, a), None),
        };
        // Pieces right to left: victim, headshot, weapon, attacker.
        let attacker = k.attacker.map(|_| name(k.attacker));
        let victim = name(k.victim);
        // The weapon is demo text too: only names Sightline knows.
        let known = sightline_demo::weapon::weapon_code(Some(&k.weapon)) != 0;
        let weapon = if names.is_some() || known {
            weapon_label(&k.weapon)
        } else {
            "kill".into()
        };
        let pieces: Vec<(String, Color32)> = [
            attacker.map(|n| (n, team_name(k.attacker_team))),
            Some((weapon, Color32::from_gray(225))),
            k.headshot
                .then(|| ("HS".to_owned(), Color32::from_gray(225))),
            Some((victim, team_name(k.victim_team))),
        ]
        .into_iter()
        .flatten()
        .collect();
        let gap = 4.0 * scale;
        let (width, galleys) = if text {
            let galleys: Vec<_> = pieces
                .iter()
                .map(|(s, c)| {
                    painter.layout_no_wrap(
                        s.clone(),
                        FontId::proportional(size),
                        c.gamma_multiply(a),
                    )
                })
                .collect();
            let w = galleys.iter().map(|g| g.size().x).sum::<f32>()
                + gap * (galleys.len() as f32 - 1.0);
            (w, galleys)
        } else {
            // Bars as wide as the text would be.
            let w = pieces
                .iter()
                .map(|(s, _)| s.chars().count() as f32 * NAME_SIZE * 0.55 * scale)
                .sum::<f32>()
                + gap * (pieces.len() as f32 - 1.0);
            (w, Vec::new())
        };
        let r = Rect::from_min_max(
            pos2(right - width - pad_left - pad_right, y),
            pos2(right, y + row),
        );
        let radius = (3.0 * scale).max(1.0);
        painter.rect_filled(r, radius, fill);
        if let Some(b) = border {
            painter.rect_stroke(
                r,
                radius,
                Stroke::new((2.0 * scale).max(1.0), b),
                egui::StrokeKind::Inside,
            );
        }
        let mut x = r.min.x + pad_left;
        if text {
            for g in galleys {
                let w = g.size().x;
                let top = r.center().y - g.size().y / 2.0;
                painter.galley(pos2(x, top), g, Color32::WHITE);
                x += w + gap;
            }
        } else {
            let h = (row * 0.45).max(1.0);
            for (s, c) in &pieces {
                let w = s.chars().count() as f32 * NAME_SIZE * 0.55 * scale;
                let bar =
                    Rect::from_center_size(pos2(x + w / 2.0, r.center().y), vec2(w.max(1.0), h));
                painter.rect_filled(bar, 1.0, c.gamma_multiply(a * 0.9));
                x += w + gap;
            }
        }
        y += row + NOTICE_GAP * scale;
        if y > rect.max.y {
            break;
        }
    }
}

/// awpy's weapon name as the feed's stand-in for the icon: "ak47" →
/// "AK47", "world" stays lower case.
fn weapon_label(weapon: &str) -> String {
    let w = weapon.trim_start_matches("weapon_");
    if w.is_empty() {
        "?".into()
    } else {
        w.to_uppercase()
    }
}

/// A crosshair drawn by the same sprite the frames get, at the frame's
/// size in screen pixels.
fn crosshair(painter: &Painter, rect: Rect, c: &Crosshair) {
    let ppp = painter.pixels_per_point();
    let sprite = c.sprite((rect.height() * ppp).round().max(1.0) as u32);
    let px = 1.0 / ppp;
    let origin: Pos2 = rect.center() - vec2(sprite.width as f32, sprite.height as f32) * (px / 2.0);
    for y in 0..sprite.height {
        for x in 0..sprite.width {
            let [r, g, b, a] = sprite.at(x, y);
            if a == 0 {
                continue;
            }
            let min = origin + vec2(x as f32, y as f32) * px;
            painter.rect_filled(
                Rect::from_min_size(min, vec2(px, px)),
                0.0,
                Color32::from_rgba_unmultiplied(r, g, b, a),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sightline_core::CrosshairChoice;

    fn kill(tick: i32, attacker: u16, victim: u16) -> KillEvent {
        KillEvent {
            tick,
            attacker: Some(attacker),
            victim: Some(victim),
            attacker_team: Team::T,
            victim_team: Team::Ct,
            weapon: "ak47".into(),
            headshot: false,
        }
    }

    fn player(name: &str, steamid: Option<u64>) -> Player {
        Player {
            name: name.into(),
            steamid,
            crosshair: None,
        }
    }

    const RATE: f64 = 64.0;

    fn at(seconds: f64) -> f64 {
        seconds * RATE
    }

    /// Every text the mock-up paints. `names`: as the editor shows them, else
    /// as an add-on's picture does.
    fn painted(tl: &Timeline, names: Option<&PlayerNames>) -> String {
        fn texts(s: &bevy_egui::egui::Shape, out: &mut String) {
            use bevy_egui::egui::Shape;
            match s {
                Shape::Text(t) => {
                    out.push_str(t.galley.text());
                    out.push('\n');
                }
                Shape::Vec(v) => v.iter().for_each(|s| texts(s, out)),
                _ => {}
            }
        }
        let ctx = bevy_egui::egui::Context::default();
        let visuals = VisualSettings {
            hud: HudMode::KillFeed,
            ..VisualSettings::default()
        };
        let rect = Rect::from_min_size(Pos2::ZERO, vec2(1280.0, 720.0));
        let mut out = String::new();
        // Fonts are there from the second pass on.
        for _ in 0..2 {
            let input = bevy_egui::egui::RawInput {
                screen_rect: Some(rect),
                ..Default::default()
            };
            let mut full = ctx.run_ui(input, |ui| {
                let shown = Shown {
                    visuals: Cow::Borrowed(&visuals),
                    pov: Some(0),
                    eyes: true,
                };
                let painter = ui
                    .ctx()
                    .layer_painter(bevy_egui::egui::LayerId::background());
                match names {
                    None => remote(&painter, rect, shown, tl, 110.0),
                    Some(n) => draw(&painter, rect, shown, tl, 110.0, false, Some(n)),
                }
            });
            full.textures_delta.clear();
            out.clear();
            full.shapes.iter().for_each(|s| texts(&s.shape, &mut out));
        }
        out
    }

    /// An add-on's picture numbers players whatever the user has on screen,
    /// custom names included.
    #[test]
    fn a_picture_never_shows_a_name() {
        let players = vec![player("Alice", Some(11)), player("Bob", Some(12))];
        let mut tl = Timeline::new(Default::default(), players, vec![], vec![], vec![], vec![]);
        tl.kills = vec![kill(100, 0, 1)];
        let mut names = PlayerNames::default();
        names.set(11, "Custom");
        let user = painted(&tl, Some(&names));
        assert!(user.contains("Custom") && user.contains("Bob"), "{user}");
        let picture = painted(&tl, None);
        assert!(picture.contains("Player 0") && picture.contains("Player 1"));
        for name in ["Alice", "Bob", "Custom"] {
            assert!(!picture.contains(name), "{picture}");
        }
    }

    #[test]
    fn notices_stay_then_fade() {
        let kills = [kill(0, 1, 2)];
        let feed = KillFeed::default();
        let n = |s| notices(&kills, at(s), RATE, &feed, None);
        assert!(n(-0.1).is_empty(), "not before the kill");
        assert_eq!(n(0.0)[0].alpha, 1.0);
        assert_eq!(n(4.9)[0].alpha, 1.0);
        assert!((n(5.5)[0].alpha - 0.5).abs() < 1e-3);
        assert!(n(6.01).is_empty());
    }

    #[test]
    fn highlighted_kills_stay_longer_unless_the_lifetime_is_set() {
        let kills = [kill(0, 1, 2), kill(0, 3, 4)];
        let feed = KillFeed::default();
        let n = notices(&kills, at(7.0), RATE, &feed, Some(1));
        assert_eq!(n.len(), 1, "only the POV player's kill is left");
        assert_eq!(n[0].mark, Mark::Killer);
        assert_eq!(n[0].alpha, 1.0, "5 s × 1.5");

        let set = KillFeed {
            lifetime: Some(2.0),
            ..KillFeed::default()
        };
        let n = notices(&kills, at(2.5), RATE, &set, Some(1));
        assert_eq!(n.len(), 2);
        assert!(n.iter().all(|n| (n.alpha - 0.5).abs() < 1e-3), "mod 1");
    }

    #[test]
    fn highlight_marks_killer_and_victim_only_for_a_pov() {
        let kills = [kill(0, 1, 2), kill(0, 2, 1), kill(0, 3, 4)];
        let feed = KillFeed::default();
        let marks = |pov, feed: &KillFeed| -> Vec<Mark> {
            notices(&kills, 0.0, RATE, feed, pov)
                .iter()
                .map(|n| n.mark)
                .collect()
        };
        assert_eq!(
            marks(Some(1), &feed),
            [Mark::Killer, Mark::Victim, Mark::Plain]
        );
        assert_eq!(marks(None, &feed), [Mark::Plain; 3], "camera paths");
        let off = KillFeed {
            highlight_pov: false,
            ..KillFeed::default()
        };
        assert_eq!(marks(Some(1), &off), [Mark::Plain; 3]);
    }

    #[test]
    fn only_pov_kills_filters_by_attacker() {
        let kills = [kill(0, 1, 2), kill(0, 2, 1), kill(0, 3, 4)];
        let feed = KillFeed {
            only_pov_kills: true,
            ..KillFeed::default()
        };
        let n = notices(&kills, 0.0, RATE, &feed, Some(1));
        assert_eq!(n.iter().map(|n| n.kill).collect::<Vec<_>>(), [0]);
        // A camera path has no POV player to filter by.
        assert_eq!(notices(&kills, 0.0, RATE, &feed, None).len(), 3);
    }

    #[test]
    fn parts_follow_the_recorded_hud() {
        let mut v = VisualSettings {
            hud: HudMode::Hidden,
            ..VisualSettings::default()
        };
        assert_eq!(parts(&v, true), Parts::default());

        v.hud = HudMode::KillFeed;
        let p = parts(&v, true);
        assert!(p.kill_feed && !p.game_crosshair && !p.game_boxes);

        v.hud = HudMode::CrosshairKillFeed;
        assert!(parts(&v, true).game_crosshair);
        assert!(
            !parts(&v, false).game_crosshair,
            "no crosshair off the eyes"
        );
        v.crosshair = CrosshairChoice::None;
        assert!(!parts(&v, true).game_crosshair);
        v.crosshair = CrosshairChoice::Drawn(Crosshair::default());
        let p = parts(&v, true);
        assert!(p.drawn_crosshair && !p.game_crosshair && p.kill_feed);
        assert!(!parts(&v, false).drawn_crosshair);

        v.crosshair = CrosshairChoice::Own;
        v.hud = HudMode::Game;
        let p = parts(&v, true);
        assert!(p.game_boxes && p.radar && p.game_crosshair && p.kill_feed);
        v.radar = Radar::Hidden;
        assert!(!parts(&v, true).radar);
        v.hud = HudMode::Hidden;
        v.radar = Radar::Shown;
        assert_eq!(
            parts(&v, false),
            Parts {
                radar: true,
                ..Parts::default()
            }
        );
    }

    #[test]
    fn replaced_names_number_players_with_a_steamid() {
        let players = [
            player("alpha", Some(7)),
            player("BOT Bob", None),
            player("charlie", Some(9)),
        ];
        let none = PlayerNames::default();
        assert_eq!(shown_name(&players, Some(0), true, &none), "Player 1");
        assert_eq!(shown_name(&players, Some(1), true, &none), "BOT Bob");
        assert_eq!(shown_name(&players, Some(2), true, &none), "Player 2");
        assert_eq!(shown_name(&players, Some(2), false, &none), "charlie");
        assert_eq!(shown_name(&players, None, false, &none), "World");
        // A custom name wins over both; the others keep their numbers.
        let mut names = PlayerNames::default();
        assert!(names.set(9, "Closer"));
        assert_eq!(shown_name(&players, Some(2), false, &names), "Closer");
        assert_eq!(shown_name(&players, Some(2), true, &names), "Closer");
        assert_eq!(shown_name(&players, Some(0), true, &names), "Player 1");
        assert_eq!(shown_name(&players, Some(0), false, &names), "alpha");
        let long = [player("a very long player name here", None)];
        assert_eq!(
            shown_name(&long, Some(0), false, &PlayerNames::default())
                .chars()
                .count(),
            NAME_CHARS
        );
    }

    #[test]
    fn weapon_labels() {
        assert_eq!(weapon_label("ak47"), "AK47");
        assert_eq!(weapon_label("weapon_awp"), "AWP");
        assert_eq!(weapon_label(""), "?");
    }
}
