//! What the viewport shows: the map glTF, players as capsules with view
//! arrows, grenades, smokes and fires, all placed from the demo timeline at
//! the playback tick. With [`SceneView::round_grenades`] it also draws every
//! grenade of the playhead's round: its whole flight and where it ended,
//! including throws that haven't happened yet (Phase 4). With
//! [`SceneView::dead_players`] each player killed in the playhead's round
//! gets a dimmed marker where they died, so it's clear who is still alive.
//!
//! Player sizes are approximate (a 72-unit standing hull 32 units wide, eyes
//! at 64 units); they are for orientation, not measurement.

use std::f32::consts::FRAC_PI_2;
use std::path::PathBuf;

use bevy::asset::LoadState;
use bevy::gltf::GltfLoaderSettings;
use bevy::prelude::*;
use sightline_core::coords;
use sightline_demo::{EffectKind, GrenadeKind, GrenadeTrack, PlayerPose, RoundSpan, Team};

use crate::camera::PathView;
use crate::config::{Config, find_map, map_asset_path};
use crate::demo::{AppConfig, DemoTimeline};
use crate::playback::Playback;
use crate::theme;

pub struct ScenePlugin;

impl Plugin for ScenePlugin {
    fn build(&self, app: &mut App) {
        crate::map_mesh::register(app);
        app.init_resource::<MapStatus>()
            .init_resource::<Ground>()
            .init_resource::<SceneView>()
            .add_message::<ReloadMap>()
            .add_systems(Startup, setup)
            .add_systems(
                Update,
                (
                    spawn_demo_scene
                        .run_if(resource_exists_and_changed::<DemoTimeline>)
                        .after(crate::playback::reset_on_new_demo),
                    (
                        update_players,
                        draw_dead_players,
                        draw_markers,
                        draw_round_grenades,
                    )
                        .run_if(resource_exists::<DemoTimeline>),
                    reload_map,
                    track_map_load,
                    draw_ground,
                )
                    .chain(),
            );
    }
}

/// Approximate player hull: 72 units tall, 16 units radius (no source
/// found for CS2's own, research §31.4; `player_pick` clicks on it too).
pub const HULL_HEIGHT: f64 = 72.0;
pub const HULL_RADIUS: f64 = 16.0;
const VIEW_ARROW: f64 = 48.0;
/// Approximate on-screen sizes for grenade effects (visual only).
const GRENADE_RADIUS: f64 = 6.0;
pub(crate) use sightline_demo::impact::SMOKE_RADIUS;
const FIRE_RADIUS: f64 = 120.0;
/// Ring drawn where a grenade's flight ended.
const LANDING_RADIUS: f64 = 12.0;
/// How strongly a dead player's marker shows its team colour.
const DEAD_ALPHA: f32 = 0.45;

/// Optional things the viewport draws.
#[derive(Resource, Clone, Debug)]
pub struct SceneView {
    /// Every grenade thrown in the playhead's round, whole flight and end
    /// point, so a shot can be planned around a throw before it happens.
    pub round_grenades: bool,
    /// The map's colour textures (Phase 7, `map_textures`). Starts from the
    /// user's setting, which follows it.
    pub textures: bool,
    /// The HUD mock-up over a shot's camera (`hud_preview`): kill feed,
    /// crosshair, HUD boxes.
    pub hud: bool,
    /// A dimmed marker where each player killed this round died (owner,
    /// 2026-12-02), so it's clear who is alive while framing shots.
    pub dead_players: bool,
    /// Composition guides over camera frames (`guides`; saved).
    pub guides: crate::guides::Guides,
    /// Each living player's name over their head (`names`; saved, off by
    /// default).
    pub names: bool,
}

impl Default for SceneView {
    fn default() -> Self {
        Self {
            round_grenades: true,
            textures: true,
            hud: true,
            dead_players: true,
            guides: crate::guides::Guides::default(),
            names: false,
        }
    }
}

/// The tick span of the round the playhead is in: from the round's start to
/// its official end (its end when the demo has neither event). Between
/// rounds that is the round just played; before the first one, none.
pub fn round_window(rounds: &[RoundSpan], tick: f64) -> Option<(f64, f64)> {
    let start = |r: &RoundSpan| f64::from(r.start_tick.unwrap_or(r.end_tick));
    let r = rounds.iter().rev().find(|r| start(r) <= tick)?;
    let end = f64::from(r.official_end_tick.unwrap_or(r.end_tick));
    Some((start(r), end.max(start(r))))
}

/// The tracks first seen inside `window`. Tracks are sorted by start tick.
pub fn grenades_in(tracks: &[GrenadeTrack], window: (f64, f64)) -> std::ops::Range<usize> {
    let lo = tracks.partition_point(|g| f64::from(g.start_tick) < window.0);
    let hi = tracks.partition_point(|g| f64::from(g.start_tick) <= window.1);
    lo..hi.max(lo)
}

/// Map loading state, shown in the inspector.
#[derive(Resource, Default, Clone, Debug)]
pub enum MapStatus {
    #[default]
    NoDemo,
    /// Neither `map` nor `maps_dir` is set.
    NotConfigured,
    NotFound {
        map_name: String,
    },
    Loading {
        path: PathBuf,
        handle: Handle<WorldAsset>,
    },
    Loaded {
        path: PathBuf,
    },
    Failed {
        path: PathBuf,
        error: String,
    },
}

/// Height (Source z) for the fallback ground grid when no map is shown.
#[derive(Resource, Default)]
struct Ground(Option<f64>);

/// Everything spawned for the open demo; despawned when another loads.
#[derive(Component)]
struct DemoEntity;

/// The map's scene, despawned when a map that failed to load is looked for
/// again.
#[derive(Component)]
struct MapScene;

#[derive(Component)]
pub(crate) struct PlayerBody(pub(crate) u16);

#[derive(Resource)]
pub(crate) struct Assets3d {
    capsule: Handle<Mesh>,
    t: Handle<StandardMaterial>,
    ct: Handle<StandardMaterial>,
    other: Handle<StandardMaterial>,
}

/// Source position to a renderer position (through `coords`).
pub fn world_pos(p: [f64; 3]) -> Vec3 {
    let [x, y, z] = coords::source_to_world(p);
    Vec3::new(x as f32, y as f32, z as f32)
}

fn len(source_units: f64) -> f32 {
    coords::source_len_to_world(source_units) as f32
}

fn setup(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    commands.insert_resource(GlobalAmbientLight {
        color: Color::WHITE,
        brightness: 600.0,
        ..default()
    });
    commands.spawn((
        DirectionalLight {
            illuminance: 6_000.0,
            shadow_maps_enabled: false,
            ..default()
        },
        Transform::from_xyz(0.0, 0.0, 0.0).looking_to(Vec3::new(-0.4, -1.0, -0.3), Vec3::Y),
    ));
    let mat = |c: Color| StandardMaterial {
        base_color: c,
        perceptual_roughness: 0.8,
        ..default()
    };
    commands.insert_resource(Assets3d {
        capsule: meshes.add(Capsule3d::new(
            len(HULL_RADIUS),
            len(HULL_HEIGHT - 2.0 * HULL_RADIUS),
        )),
        t: materials.add(mat(theme::TEAM_T)),
        ct: materials.add(mat(theme::TEAM_CT)),
        other: materials.add(mat(theme::TEAM_NONE)),
    });
}

#[allow(clippy::too_many_arguments)] // Bevy system parameters
fn spawn_demo_scene(
    mut commands: Commands,
    demo: Res<DemoTimeline>,
    cfg: Res<AppConfig>,
    playback: Res<Playback>,
    assets: Res<Assets3d>,
    asset_server: Res<AssetServer>,
    old: Query<Entity, With<DemoEntity>>,
    mut map_status: ResMut<MapStatus>,
    mut ground: ResMut<Ground>,
) {
    for e in &old {
        commands.entity(e).despawn();
    }
    let tl = &demo.0;
    for i in 0..tl.players.len() {
        let i = u16::try_from(i).expect("player index fits u16");
        commands.spawn((
            DemoEntity,
            PlayerBody(i),
            Mesh3d(assets.capsule.clone()),
            MeshMaterial3d(assets.other.clone()),
            Transform::default(),
            Visibility::Hidden,
        ));
    }

    let mut poses = Vec::new();
    tl.players_at(playback.tick, &mut poses);
    ground.0 = poses.iter().map(|p| p.pos[2]).reduce(f64::min);

    *map_status = load_map(&mut commands, &cfg.0, &tl.info.map_name, &asset_server);
}

/// Sent once a map was imported into the map folder: look for it again.
#[derive(Message)]
pub struct ReloadMap;

fn reload_map(
    mut reload: MessageReader<ReloadMap>,
    mut commands: Commands,
    demo: Option<Res<DemoTimeline>>,
    cfg: Res<AppConfig>,
    asset_server: Res<AssetServer>,
    mut map_status: ResMut<MapStatus>,
    failed: Query<Entity, With<MapScene>>,
) {
    if reload.read().count() == 0 {
        return;
    }
    if let Some(demo) = demo
        && reloads(&map_status)
    {
        // The failed load's scene goes, with its handle, so the file is read
        // afresh and nothing is spawned twice.
        for e in &failed {
            commands.entity(e).despawn();
        }
        *map_status = load_map(&mut commands, &cfg.0, &demo.0.info.map_name, &asset_server);
    }
}

/// Whether a reload looks for the map again: when it was missing, or its
/// file failed to load (Sightline may have put a new one there). Pure.
fn reloads(status: &MapStatus) -> bool {
    matches!(
        status,
        MapStatus::NotFound { .. } | MapStatus::Failed { .. }
    )
}

/// Find the demo's map in the map folder and start loading it.
fn load_map(
    commands: &mut Commands,
    cfg: &Config,
    map_name: &str,
    asset_server: &AssetServer,
) -> MapStatus {
    match find_map(cfg, map_name) {
        Some(rel) => {
            // The scene brings its own lights; the map's exported sun is
            // left out so the lighting is ours. No cameras or animations
            // are used either.
            let handle: Handle<WorldAsset> = asset_server
                .load_builder()
                .with_settings(|s: &mut GltfLoaderSettings| {
                    s.load_lights = false;
                    s.load_cameras = false;
                    s.load_animations = false;
                    // Primitives map_mesh leaves to bevy_gltf: GPU only too.
                    s.load_meshes = bevy::asset::RenderAssetUsages::RENDER_WORLD;
                })
                .load(GltfAssetLabel::Scene(0).from_asset(map_asset_path(&rel)));
            commands.spawn((DemoEntity, MapScene, WorldAssetRoot(handle.clone())));
            MapStatus::Loading { path: rel, handle }
        }
        None if cfg.map_root.is_some() => MapStatus::NotFound {
            map_name: map_name.to_string(),
        },
        None => MapStatus::NotConfigured,
    }
}

fn track_map_load(asset_server: Res<AssetServer>, mut status: ResMut<MapStatus>) {
    let MapStatus::Loading { path, handle } = &*status else {
        return;
    };
    let next = match asset_server.recursive_dependency_load_state(handle) {
        bevy::asset::RecursiveDependencyLoadState::Loaded => {
            info!("map loaded: {}", path.display());
            MapStatus::Loaded { path: path.clone() }
        }
        bevy::asset::RecursiveDependencyLoadState::Failed(e) => MapStatus::Failed {
            path: path.clone(),
            error: e.to_string(),
        },
        _ => match asset_server.load_state(handle) {
            LoadState::Failed(e) => MapStatus::Failed {
                path: path.clone(),
                error: e.to_string(),
            },
            _ => return,
        },
    };
    *status = next;
}

pub(crate) fn team_material(assets: &Assets3d, team: Team) -> Handle<StandardMaterial> {
    match team {
        Team::T => assets.t.clone(),
        Team::Ct => assets.ct.clone(),
        Team::None => assets.other.clone(),
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn update_players(
    demo: Res<DemoTimeline>,
    playback: Res<Playback>,
    assets: Res<Assets3d>,
    view: Res<PathView>,
    preview: Option<Res<crate::key_preview::KeyPreview>>,
    (angles, remote): (
        Option<Res<crate::ui::angles::Angles>>,
        Option<Res<crate::remote::RemoteHide>>,
    ),
    mut poses: Local<Vec<PlayerPose>>,
    mut bodies: Query<(
        &PlayerBody,
        &mut Transform,
        &mut Visibility,
        &mut MeshMaterial3d<StandardMaterial>,
    )>,
    mut gizmos: Gizmos,
) {
    demo.0.players_at(playback.tick, &mut poses);
    let hidden = view.hidden_player(preview.map(|p| p.eyes).unwrap_or_default());
    for (body, mut transform, mut vis, mut mat) in &mut bodies {
        let pose = poses.iter().find(|p| p.player == body.0 && p.alive);
        let Some(pose) = pose else {
            *vis = Visibility::Hidden;
            continue;
        };
        *vis = Visibility::Visible;
        let [x, y, z] = pose.pos;
        transform.translation = world_pos([x, y, z + HULL_HEIGHT / 2.0]);
        let want = team_material(&assets, pose.team);
        if mat.0 != want {
            mat.0 = want;
        }
        // The shared aim arrow starts exactly in the lens of an eyes camera.
        if Some(body.0) == hidden
            || angles.as_ref().is_some_and(|a| a.eyes == Some(body.0))
            || remote.as_ref().is_some_and(|r| r.0 == Some(body.0))
        {
            continue;
        }
        let eye = pose.eye();
        let f = coords::source_forward(pose.angles);
        let tip = [
            eye[0] + f[0] * VIEW_ARROW,
            eye[1] + f[1] * VIEW_ARROW,
            eye[2] + f[2] * VIEW_ARROW,
        ];
        gizmos
            .arrow(world_pos(eye), world_pos(tip), theme::team_arrow(pose.team))
            .with_tip_length(len(12.0));
    }
}

/// Players dead at the playhead who died in its round: a ring the size of
/// the hull on the floor where they last stood, crossed, turned the way the
/// body faced. Dimmed team colours; nothing before the first round.
fn draw_dead_players(
    demo: Res<DemoTimeline>,
    playback: Res<Playback>,
    view: Res<SceneView>,
    mut poses: Local<Vec<PlayerPose>>,
    mut gizmos: Gizmos,
) {
    if !view.dead_players {
        return;
    }
    let tl = &demo.0;
    let Some((start, _)) = round_window(&tl.rounds, playback.tick.0) else {
        return;
    };
    tl.players_at(playback.tick, &mut poses);
    for pose in poses.iter().filter(|p| !p.alive) {
        let Some(death) = tl.death_of(pose.player, start as i32, playback.tick) else {
            continue;
        };
        let color = theme::team_arrow(death.team).with_alpha(DEAD_ALPHA);
        let [x, y, z] = death.pos;
        let centre = [x, y, z + 1.0];
        gizmos.circle(
            Isometry3d::new(world_pos(centre), Quat::from_rotation_x(FRAC_PI_2)),
            len(HULL_RADIUS),
            color,
        );
        for [a, b] in cross_ends(centre, death.body_yaw, HULL_RADIUS * 0.7) {
            gizmos.line(world_pos(a), world_pos(b), color);
        }
    }
}

/// The two strokes of a floor cross at `centre` (Source units), turned by
/// `yaw` (Source degrees), each `half` units from the centre at both ends.
fn cross_ends(centre: [f64; 3], yaw: f64, half: f64) -> [[[f64; 3]; 2]; 2] {
    let stroke = |deg: f64| {
        let (s, c) = (yaw + deg).to_radians().sin_cos();
        let [x, y, z] = centre;
        [
            [x - c * half, y - s * half, z],
            [x + c * half, y + s * half, z],
        ]
    };
    [stroke(45.0), stroke(-45.0)]
}

fn grenade_color(kind: GrenadeKind) -> Color {
    match kind {
        GrenadeKind::Smoke => Color::srgb(0.85, 0.85, 0.85),
        GrenadeKind::He => Color::srgb(0.95, 0.25, 0.2),
        GrenadeKind::Flash => Color::srgb(1.0, 1.0, 0.75),
        GrenadeKind::Molotov => Color::srgb(1.0, 0.45, 0.1),
        GrenadeKind::Decoy => Color::srgb(0.4, 0.85, 0.4),
        GrenadeKind::Other => Color::srgb(0.6, 0.6, 0.6),
    }
}

fn draw_markers(demo: Res<DemoTimeline>, playback: Res<Playback>, mut gizmos: Gizmos) {
    let tick = playback.tick;
    for (track, pos) in demo.0.grenades_at(tick) {
        let color = grenade_color(track.kind);
        let trail = track
            .points
            .iter()
            .take_while(|p| f64::from(p.tick) <= tick.0)
            .map(|p| world_pos(p.pos.map(f64::from)))
            .chain(std::iter::once(world_pos(pos)));
        gizmos.linestrip(trail, color.with_alpha(0.6));
        gizmos.sphere(world_pos(pos), len(GRENADE_RADIUS), color);
    }
    for effect in demo.0.effects_at(tick) {
        let pos = world_pos(effect.pos.map(f64::from));
        match effect.kind {
            EffectKind::Smoke => {
                gizmos.sphere(pos, len(SMOKE_RADIUS), Color::srgba(0.8, 0.8, 0.85, 0.7));
            }
            EffectKind::Fire => {
                gizmos.circle(
                    Isometry3d::new(pos, Quat::from_rotation_x(FRAC_PI_2)),
                    len(FIRE_RADIUS),
                    Color::srgb(1.0, 0.45, 0.1),
                );
            }
        }
    }
}

/// The playhead round's grenades: each whole flight as a faint line (fainter
/// for throws still to come) and a ring where it ended. The grenade in the
/// air itself is drawn by [`draw_markers`].
fn draw_round_grenades(
    demo: Res<DemoTimeline>,
    playback: Res<Playback>,
    view: Res<SceneView>,
    mut gizmos: Gizmos,
) {
    if !view.round_grenades {
        return;
    }
    let tl = &demo.0;
    let tick = playback.tick.0;
    let Some(window) = round_window(&tl.rounds, tick) else {
        return;
    };
    for g in &tl.grenades[grenades_in(&tl.grenades, window)] {
        let color = grenade_color(g.kind);
        let alpha = if f64::from(g.start_tick) > tick {
            0.2
        } else {
            0.4
        };
        let points = g.points.iter().map(|p| world_pos(p.pos.map(f64::from)));
        gizmos.linestrip(points, color.with_alpha(alpha));
        if let Some(end) = g.points.last() {
            gizmos.circle(
                Isometry3d::new(
                    world_pos(end.pos.map(f64::from)),
                    Quat::from_rotation_x(FRAC_PI_2),
                ),
                len(LANDING_RADIUS),
                color.with_alpha(alpha + 0.4),
            );
        }
    }
}

/// A reference grid at the players' floor height when no map is shown.
fn draw_ground(status: Res<MapStatus>, ground: Res<Ground>, mut gizmos: Gizmos) {
    if matches!(
        *status,
        MapStatus::Loaded { .. } | MapStatus::Loading { .. }
    ) {
        return;
    }
    let y = world_pos([0.0, 0.0, ground.0.unwrap_or(0.0)]).y;
    gizmos.grid(
        Isometry3d::new(Vec3::new(0.0, y, 0.0), Quat::from_rotation_x(FRAC_PI_2)),
        UVec2::splat(80),
        Vec2::splat(len(128.0)),
        theme::GRID,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reload_looks_again_for_a_missing_or_failed_map_only() {
        assert!(reloads(&MapStatus::NotFound {
            map_name: "de_x".into()
        }));
        assert!(reloads(&MapStatus::Failed {
            path: "de_x.glb".into(),
            error: String::new()
        }));
        assert!(!reloads(&MapStatus::NoDemo));
        assert!(!reloads(&MapStatus::NotConfigured));
        assert!(!reloads(&MapStatus::Loaded {
            path: "de_x.glb".into()
        }));
    }

    fn round(start: Option<i32>, end: i32, official: Option<i32>) -> RoundSpan {
        RoundSpan {
            num: 1,
            start_tick: start,
            freeze_end_tick: None,
            end_tick: end,
            official_end_tick: official,
            winner: Team::None,
        }
    }

    fn track(start: i32) -> GrenadeTrack {
        GrenadeTrack {
            kind: GrenadeKind::Smoke,
            team: Team::T,
            start_tick: start,
            end_tick: start + 50,
            points: Vec::new(),
        }
    }

    #[test]
    fn the_round_window_runs_to_the_official_end() {
        let rounds = [
            round(Some(100), 180, Some(200)),
            round(Some(200), 300, None),
        ];
        assert_eq!(round_window(&rounds, 50.0), None, "before the first round");
        assert_eq!(round_window(&rounds, 150.0), Some((100.0, 200.0)));
        assert_eq!(round_window(&rounds, 250.0), Some((200.0, 300.0)));
        assert_eq!(round_window(&rounds, 900.0), Some((200.0, 300.0)));
        assert_eq!(
            round_window(&[round(None, 80, None)], 90.0),
            Some((80.0, 80.0))
        );
    }

    #[test]
    fn grenades_in_takes_throws_inside_the_window() {
        let tracks: Vec<_> = [90, 100, 150, 200, 201].into_iter().map(track).collect();
        assert_eq!(grenades_in(&tracks, (100.0, 200.0)), 1..4);
        assert_eq!(grenades_in(&tracks, (300.0, 400.0)), 5..5);
        assert_eq!(grenades_in(&[], (0.0, 1.0)), 0..0);
    }

    #[test]
    fn cross_is_turned_by_yaw_and_centred() {
        let near = |a: [f64; 3], b: [f64; 3]| a.iter().zip(b).all(|(x, y)| (x - y).abs() < 1e-9);
        let h = 2f64.sqrt();
        // Facing +X: strokes run along the diagonals.
        let [s1, s2] = cross_ends([10.0, 20.0, 5.0], 0.0, 2.0);
        assert!(near(s1[0], [10.0 - h, 20.0 - h, 5.0]));
        assert!(near(s1[1], [10.0 + h, 20.0 + h, 5.0]));
        assert!(near(s2[0], [10.0 - h, 20.0 + h, 5.0]));
        // A quarter turn swaps the strokes' directions.
        let [t1, _] = cross_ends([0.0, 0.0, 0.0], 90.0, 2.0);
        assert!(near(t1[1], [-h, h, 0.0]));
    }
}
