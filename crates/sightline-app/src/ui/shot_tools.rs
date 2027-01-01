//! Edit workspace actions and the shared output strip.
use super::*;

pub(super) fn tools(
    ui: &mut egui::Ui,
    ed: &mut Editor,
    tl: Option<&Timeline>,
    playback: &mut Playback,
    focus: &mut bool,
    left: &mut LeftTab,
) {
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 6.;
        let caption = if *focus { "Exit focus" } else { "Focus" };
        if ui.selectable_label(*focus, caption)
            .on_hover_text(if *focus { "Restore the editing panels" } else { "Hide the editing panels without changing cameras" })
            .clicked()
        {
            *focus = !*focus;
        }
        if *focus {
            return;
        }
        ui.separator();
        if ed.project.trial.is_some() {
            ui.colored_label(theme::WARN, "Preview only");
            decisions(ui, ed, tl);
            return;
        }
        if ui.button("+ New path").on_hover_text("Start an empty path in Free view").clicked() {
            editor::new_path(&mut ed.doc, &mut ed.sel);
            ed.view.set_path(false);
            playback.playing = false;
            *left = LeftTab::Shots;
        }
        ui.menu_button("+ Shot", |ui| add_shot_menu(ui, tl, playback, ed));
        if let Some(i) = ed.sel.shot.filter(|i| *i < ed.doc.shots.len()) {
            let shot = &ed.doc.shots[i];
            let bounds = tl.and_then(|tl| editor::shot_bounds(tl, shot));
            for out in [false, true] {
                if let Some(tick) = mark(ui, &ed.doc.shots[i], playback, bounds, out) {
                    let mut new = ed.doc.shots[i].clone();
                    if out {
                        new.end = tick;
                    } else {
                        new.start = tick;
                    }
                    editor::edit_shot(&mut ed.doc, i, new, bounds, editor::ShotDrag::Trim);
                }
            }
        } else if let Some(path) = ed.sel.active(&ed.doc) {
            let n = path.keys().len();
            let need = editor::keys_needed(path);
            if n < need {
                ui.label(format!("{n} / {need} keys"));
            } else {
                ui.label(format!("{n} keys"));
            }
            if n >= 2 && n < need && ui.button("Use Linear")
                .on_hover_text("Switch to Linear to preview with two keys. Undo restores the previous smoothing.").clicked()
            {
                editor::set_smoothing(&mut ed.doc.paths[ed.sel.path], editor::Smoothing::Linear);
            }
        }
        let item = Item::selected(&ed.sel);
        let queued = match item {
            Item::Path(i) => ed.doc.paths.get(i).map(|p| !p.left_out),
            Item::Shot(i) => ed.doc.shots.get(i).map(|s| !s.left_out),
        };
        if let Some(mut on) = queued
            && ui.checkbox(&mut on, "In queue")
                .on_hover_text("Include this shot when recording the queue")
                .changed()
        {
            match item {
                Item::Path(i) => ed.doc.paths[i].left_out = !on,
                Item::Shot(i) => ed.doc.shots[i].left_out = !on,
            }
        }
    });
}

pub(super) fn mark(
    ui: &mut egui::Ui,
    shot: &PovShot,
    playback: &mut Playback,
    bounds: Option<editor::ShotBounds>,
    out: bool,
) -> Option<Tick> {
    let label = if out { "Out" } else { "In" };
    let mark = bounds.and_then(|b| editor::mark_tick(shot, playback.tick, b, out));
    if ui
        .add_enabled(mark.is_some(), egui::Button::new(format!("Set {label}")))
        .on_hover_text(format!("Mark {label} at tick {}", playback.tick.round()))
        .on_disabled_hover_text(
            "Choose a tick within the shot's allowed range, with In before Out.",
        )
        .clicked()
    {
        let tick = mark?;
        playback.playing = false;
        playback.tick = tick;
        return Some(tick);
    }
    None
}

fn decisions(ui: &mut egui::Ui, ed: &mut Editor, tl: Option<&Timeline>) {
    let Some(trial) = ed.project.trial.as_ref() else {
        return;
    };
    let changed = trial.changes_camera();
    if ui
        .add_enabled(
            changed && tl.is_some(),
            egui::Button::new("Save as another shot"),
        )
        .on_hover_text("Keep both cameras over this range. The new shot starts outside the queue.")
        .on_disabled_hover_text("Preview a different camera or change its settings first.")
        .clicked()
        && let Some(tl) = tl
    {
        match trial.save_angle(&mut ed.sel, &mut ed.doc, tl) {
            Ok(()) => {
                ed.project.trial = None;
                ed.project.info("Saved another angle outside the queue.");
            }
            Err(reason) => ed.project.error(reason),
        }
    } else if ui
        .add_enabled(tl.is_some(), egui::Button::new("Assign camera"))
        .on_hover_text("Replace this shot's camera with the preview")
        .clicked()
        && let Some(trial) = ed.project.trial.take()
    {
        if !trial.assign(&ed.sel, &mut ed.doc, tl) && changed {
            ed.project
                .error("That camera can't cover this take. Check its range.");
        }
    } else if ui
        .button("Keep original")
        .on_hover_text("Discard the camera preview")
        .clicked()
    {
        ed.project.trial = None;
    }
}

pub(super) fn destination(
    ui: &mut egui::Ui,
    cfg: &AppConfig,
    doc: &Document,
    commands: &mut MessageWriter<AppCommand>,
) {
    let root = cfg.0.render_root(doc.render.output_dir.as_deref());
    ui.horizontal(|ui| {
        ui.weak("Shared output");
        if ui
            .small_button("Browse…")
            .on_hover_text("Choose the output folder for this project")
            .clicked()
        {
            commands.write(AppCommand::Pick(PickFor::RenderFolder));
        }
        ui.label(format!(
            "{} × {} · {} fps",
            doc.render.width, doc.render.height, doc.render.fps
        ));
        let path = root.display().to_string();
        ui.add(egui::Label::new(&path).truncate())
            .on_hover_text(path);
    });
}
