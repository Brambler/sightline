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
use std::path::{Path, PathBuf};

use bevy::asset::{AssetPath, LoadState};
use bevy::gltf::GltfLoaderSettings;
use bevy::prelude::*;
use sightline_core::coords;
use sightline_demo::{EffectKind, GrenadeKind, GrenadeTrack, PlayerPose, RoundSpan, Team};

use crate::camera::PathView;
use crate::config::{Config, find_map, map_asset_path};
use crate::demo::{AppConfig, DemoTimeline};
use crate::map_look::{Rod, Throws};
use crate::playback::Playback;
use crate::theme;

pub struct ScenePlugin;

impl Plugin for ScenePlugin {
    fn build(&self, app: &mut App) {
        crate::map_mesh::register(app);
        app.init_resource::<MapStatus>()
            .init_resource::<MapReads>()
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
        /// `None` while the scene of the file this one replaced goes away
        /// ([`ReloadMap::Replaced`]).
        handle: Option<Handle<WorldAsset>>,
    },
    Loaded {
        path: PathBuf,
    },
    Failed {
        path: PathBuf,
        error: String,
    },
}

/// How often the shown map's file was read again since the start. With the
/// path it says which reading of a file something belongs to
/// ([`shown_map`]).
#[derive(Resource, Default, Clone, Copy, Debug)]
pub struct MapReads(u32);

impl MapReads {
    pub fn next(self) -> Self {
        Self(self.0.wrapping_add(1))
    }
}

/// The map being shown or loaded: its path in the map folder and which
/// reading of it. What was read from a map's files belongs to this map only.
pub fn shown_map(status: &MapStatus, reads: MapReads) -> Option<(&Path, u32)> {
    match status {
        MapStatus::Loading { path, .. } | MapStatus::Loaded { path } => Some((path, reads.0)),
        _ => None,
    }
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
        let mut body = commands.spawn((
            DemoEntity,
            PlayerBody(i),
            Mesh3d(assets.capsule.clone()),
            MeshMaterial3d(assets.other.clone()),
            Transform::default(),
            Visibility::Hidden,
        ));
        let radius = len(HULL_RADIUS);
        let end = Vec3::Y * (len(HULL_HEIGHT) / 2.0 - radius);
        let ends = [-end, end];
        body.insert(Throws(vec![(body.id(), Rod { ends, radius })]));
    }

    let mut poses = Vec::new();
    tl.players_at(playback.tick, &mut poses);
    ground.0 = poses.iter().map(|p| p.pos[2]).reduce(f64::min);

    *map_status = load_map(&mut commands, &cfg.0, &tl.info.map_name, &asset_server);
}

/// A map's file changed: look at it again.
#[derive(Message, Clone, Debug, PartialEq, Eq)]
pub enum ReloadMap {
    /// A missing or unusable map was put into the map folder.
    Added,
    /// The file of this map was replaced by another ("Import again").
    Replaced(String),
}

#[allow(clippy::too_many_arguments)] // Bevy system parameters
fn reload_map(
    mut reload: MessageReader<ReloadMap>,
    mut commands: Commands,
    demo: Option<Res<DemoTimeline>>,
    cfg: Res<AppConfig>,
    asset_server: Res<AssetServer>,
    mut map_status: ResMut<MapStatus>,
    mut reads: ResMut<MapReads>,
    shown: Query<Entity, With<MapScene>>,
) {
    let Some(demo) = demo else {
        reload.clear();
        return;
    };
    let map = &demo.0.info.map_name;
    // Not `any`: every message has to be taken.
    let wanted = reload.read().filter(|m| reloads(&map_status, m, map));
    if wanted.count() == 0 {
        return;
    }
    // The old scene goes, with its handles, so the file is read afresh and
    // nothing is spawned twice.
    for e in &shown {
        commands.entity(e).despawn();
    }
    *reads = reads.next();
    *map_status = if shown_map(&map_status, *reads).is_some() {
        wait_for_map(&cfg.0, map)
    } else {
        load_map(&mut commands, &cfg.0, map, &asset_server)
    };
}

/// Whether `message` makes Sightline look at `map`'s file again: always when
/// that file was replaced, else only when the map was missing or failed to
/// load (Sightline may have put a new one there). Pure.
fn reloads(status: &MapStatus, message: &ReloadMap, map: &str) -> bool {
    match (status, message) {
        (MapStatus::NoDemo, _) => false,
        (_, ReloadMap::Replaced(of)) => of == map,
        (status, ReloadMap::Added) => matches!(
            status,
            MapStatus::NotFound { .. } | MapStatus::Failed { .. }
        ),
    }
}

/// The map's new file waits until nothing holds the old one: Bevy hands out
/// the asset it has for a path while anything uses it, and one map in memory
/// is enough. [`track_map_load`] goes on.
fn wait_for_map(cfg: &Config, map_name: &str) -> MapStatus {
    match find_map(cfg, map_name) {
        Some(path) => MapStatus::Loading { path, handle: None },
        None => MapStatus::NotFound {
            map_name: map_name.to_string(),
        },
    }
}

fn scene_of(rel: &Path) -> AssetPath<'static> {
    GltfAssetLabel::Scene(0).from_asset(map_asset_path(rel))
}

/// Find the demo's map in the map folder and start loading it.
fn load_map(
    commands: &mut Commands,
    cfg: &Config,
    map_name: &str,
    asset_server: &AssetServer,
) -> MapStatus {
    match find_map(cfg, map_name) {
        Some(rel) => spawn_map(commands, rel, asset_server),
        None if cfg.map_root.is_some() => MapStatus::NotFound {
            map_name: map_name.to_string(),
        },
        None => MapStatus::NotConfigured,
    }
}

/// Start loading the map file `rel` of the map folder into the scene.
fn spawn_map(commands: &mut Commands, rel: PathBuf, asset_server: &AssetServer) -> MapStatus {
    // The scene brings its own lights; the map's exported sun is left out so
    // the lighting is ours. No cameras or animations are used either.
    let handle: Handle<WorldAsset> = asset_server
        .load_builder()
        .with_settings(|s: &mut GltfLoaderSettings| {
            s.load_lights = false;
            s.load_cameras = false;
            s.load_animations = false;
            // Primitives map_mesh leaves to bevy_gltf: GPU only too.
            s.load_meshes = bevy::asset::RenderAssetUsages::RENDER_WORLD;
        })
        .load(scene_of(&rel));
    commands.spawn((DemoEntity, MapScene, WorldAssetRoot(handle.clone())));
    MapStatus::Loading {
        path: rel,
        handle: Some(handle),
    }
}

fn track_map_load(
    mut commands: Commands,
    asset_server: Res<AssetServer>,
    mut status: ResMut<MapStatus>,
) {
    let MapStatus::Loading { path, handle } = &*status else {
        return;
    };
    let Some(handle) = handle else {
        // Bevy forgets a path a frame or two after its last handle went.
        if asset_server.get_path_ids(scene_of(path)).is_empty() {
            let path = path.clone();
            *status = spawn_map(&mut commands, path, &asset_server);
        }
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
    fn a_reload_looks_again_for_a_missing_failed_or_replaced_map_only() {
        let missing = MapStatus::NotFound {
            map_name: "de_x".into(),
        };
        let failed = MapStatus::Failed {
            path: "de_x.glb".into(),
            error: String::new(),
        };
        let loaded = MapStatus::Loaded {
            path: "de_x.glb".into(),
        };
        let added = ReloadMap::Added;
        assert!(reloads(&missing, &added, "de_x"));
        assert!(reloads(&failed, &added, "de_x"));
        assert!(!reloads(&MapStatus::NoDemo, &added, "de_x"));
        assert!(!reloads(&MapStatus::NotConfigured, &added, "de_x"));
        assert!(!reloads(&loaded, &added, "de_x"));
        let replaced = ReloadMap::Replaced("de_x".into());
        assert!(reloads(&loaded, &replaced, "de_x"));
        assert!(reloads(&failed, &replaced, "de_x"));
        assert!(!reloads(&loaded, &replaced, "de_y"), "another demo's map");
        assert!(!reloads(&MapStatus::NoDemo, &replaced, "de_x"));
    }

    /// "Import again" swaps the file under a map that is shown: the scene
    /// must come from the new file, not from what Bevy still has of the old.
    #[test]
    fn a_replaced_map_is_read_again() {
        use bevy::asset::io::AssetSourceBuilder;

        use crate::map_import::scene_glb;
        use crate::test_dir::TestDir;

        let dir = TestDir::new("scene-replaced");
        let file = dir.join("de_x.glb");
        std::fs::write(&file, scene_glb("Old")).unwrap();
        let mut app = App::new();
        let cfg = Config {
            map_root: Some(dir.to_path_buf()),
            ..Default::default()
        };
        let source = AssetSourceBuilder::platform_default(&dir.to_string_lossy(), None);
        app.register_asset_source("map", source);
        app.add_plugins((
            MinimalPlugins,
            bevy::asset::AssetPlugin::default(),
            bevy::transform::TransformPlugin,
            bevy::world_serialization::WorldSerializationPlugin,
            bevy::image::ImagePlugin::default(),
            bevy::mesh::MeshPlugin,
            bevy::gltf::GltfPlugin::default(),
        ))
        .init_asset::<StandardMaterial>()
        .init_resource::<MapStatus>()
        .init_resource::<MapReads>()
        .insert_resource(AppConfig(cfg))
        .add_message::<ReloadMap>()
        .add_systems(Update, (reload_map, track_map_load).chain());
        app.finish();
        app.cleanup();
        let mut demo = sightline_demo::Timeline::default();
        demo.info.map_name = "de_x".into();
        app.insert_resource(DemoTimeline(std::sync::Arc::new(demo)));
        *app.world_mut().resource_mut::<MapStatus>() = MapStatus::NotFound {
            map_name: "de_x".into(),
        };
        app.world_mut().write_message(ReloadMap::Added);
        let shown = |app: &mut App| {
            for _ in 0..2000 {
                app.update();
                let world = app.world_mut();
                let done = matches!(world.resource::<MapStatus>(), MapStatus::Loaded { .. });
                let mut names = world.query::<&Name>();
                let names: Vec<_> = names.iter(world).map(|n| n.to_string()).collect();
                if done && names.iter().any(|n| n == "Old" || n == "New") {
                    return names;
                }
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            panic!("{:?}", app.world().resource::<MapStatus>());
        };
        assert!(shown(&mut app).contains(&"Old".to_owned()));
        let before = app.world().resource::<MapReads>().0;

        std::fs::write(&file, scene_glb("New")).unwrap();
        app.world_mut()
            .write_message(ReloadMap::Replaced("de_x".into()));
        app.update();
        assert!(
            !matches!(
                app.world().resource::<MapStatus>(),
                MapStatus::Loaded { .. }
            ),
            "what belongs to the old file has to go meanwhile"
        );
        let names = shown(&mut app);
        assert!(names.contains(&"New".to_owned()), "{names:?}");
        assert!(!names.contains(&"Old".to_owned()), "{names:?}");
        assert_eq!(app.world().resource::<MapReads>().0, before + 1);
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
