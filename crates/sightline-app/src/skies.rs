//! The skies the World card offers (F2): every compiled sky material under
//! `materials/skybox/` in CS2's `pak01_dir.vpk`, listed at runtime so
//! Sightline never ships them (research §23.9). Read once on a background
//! thread, again when the install paths change (also mid-read: the next
//! frame sees they differ from the ones read).
//!
//! The list reaches the egui code through egui's temp data (`DATA_ID`), so
//! the visual settings editor needn't be handed it by every caller.

use std::path::Path;
use std::sync::Arc;
use std::thread::JoinHandle;

use anyhow::{Context as _, Result};
use bevy::prelude::{App, IntoScheduleConfigs, Plugin, Res, ResMut, Resource, Update, info, warn};
use sightline_core::visuals::{SKY_FOLDER, sky_material_ok};
use sightline_hlae::launch::{InstallPaths, Installs};
use sightline_source2::vpk::Vpk;

use crate::demo::AppConfig;

/// Where the list sits in egui's temp data.
pub const DATA_ID: &str = "sightline-skies";

/// What the World card can show about the game's skies.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum SkyState {
    #[default]
    Idle,
    Reading,
    /// Material paths (`materials/skybox/….vmat_c`), sorted.
    Ready(Arc<[String]>),
    Failed(Arc<str>),
}

#[derive(Resource, Default)]
pub struct SkyList {
    pub state: SkyState,
    job: Option<JoinHandle<Result<Vec<String>>>>,
    for_installs: Option<InstallPaths>,
}

pub struct SkiesPlugin;

impl Plugin for SkiesPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<SkyList>()
            .add_systems(Update, (start_reading, finish_reading).chain());
    }
}

fn start_reading(cfg: Res<AppConfig>, mut list: ResMut<SkyList>) {
    if list.for_installs.as_ref() == Some(&cfg.0.installs) || list.job.is_some() {
        return;
    }
    let installs = cfg.0.installs.clone();
    list.for_installs = Some(installs.clone());
    list.state = SkyState::Reading;
    list.job = Some(std::thread::spawn(move || read(&installs)));
}

fn finish_reading(mut list: ResMut<SkyList>) {
    if !list.job.as_ref().is_some_and(JoinHandle::is_finished) {
        return;
    }
    let done = list.job.take().expect("checked above").join();
    list.state = match done {
        Ok(Ok(skies)) => {
            info!("skies: {} in the game files", skies.len());
            SkyState::Ready(skies.into())
        }
        Ok(Err(e)) => {
            warn!("skies: {e:#}");
            SkyState::Failed(format!("{e:#}").into())
        }
        Err(_) => SkyState::Failed("the sky reader panicked".into()),
    };
}

fn read(installs: &InstallPaths) -> Result<Vec<String>> {
    let cs2 = Installs::locate_cs2(installs)?;
    let game = crate::map_import::game_dir(&cs2).context("CS2's game folder not found")?;
    list_in(&game.join("pak01_dir.vpk"))
}

fn list_in(pak: &Path) -> Result<Vec<String>> {
    let vpk = Vpk::open(pak).with_context(|| format!("reading {}", pak.display()))?;
    Ok(skies_in(vpk.names()))
}

/// The sky materials among a package's file names, sorted, each one the
/// script may pass to `mirv_sky material`.
pub fn skies_in<'a>(names: impl Iterator<Item = &'a str>) -> Vec<String> {
    let mut out: Vec<String> = names
        .filter(|n| n.starts_with(SKY_FOLDER) && sky_material_ok(n))
        .map(str::to_owned)
        .collect();
    out.sort();
    out.dedup();
    out
}

/// The list as the World card last saw it.
pub fn shown(ctx: &bevy_egui::egui::Context) -> SkyState {
    ctx.data(|d| d.get_temp(bevy_egui::egui::Id::new(DATA_ID)))
        .unwrap_or_default()
}

/// Hands the list to the egui code for this pass.
pub fn share(ctx: &bevy_egui::egui::Context, list: &SkyList) {
    ctx.data_mut(|d| d.insert_temp(bevy_egui::egui::Id::new(DATA_ID), list.state.clone()));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_compiled_sky_materials_are_listed() {
        let names = [
            "materials/skybox/sky_de_dust2.vmat_c",
            "materials/skybox/sky_black.vmat_c",
            "materials/skybox/sky_de_dust2_cube_exr_8d8b5ea7.vtex_c",
            "materials/skybox/sky_black.vmat_c",
            "materials/models/sky_like.vmat_c",
            "materials/skybox/bad name.vmat_c",
        ];
        assert_eq!(
            skies_in(names.into_iter()),
            [
                "materials/skybox/sky_black.vmat_c",
                "materials/skybox/sky_de_dust2.vmat_c"
            ]
        );
    }
}
