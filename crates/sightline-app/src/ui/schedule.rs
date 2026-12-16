//! A chronological view, not a change to project or batch order. Overlapping
//! takes remain independently selectable, even with identical in-points.
use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Item {
    Path(usize),
    Shot(usize),
}

impl Item {
    pub(super) fn selected(sel: &Selection) -> Self {
        sel.shot.map_or(Self::Path(sel.path), Self::Shot)
    }

    fn range(self, doc: &Document) -> Option<(Tick, Tick)> {
        match self {
            Self::Path(i) => doc.paths.get(i)?.tick_range(),
            Self::Shot(i) => doc.shots.get(i).map(|s| (s.start, s.end)),
        }
    }

    pub(super) fn open(self, tl: Option<&Timeline>, playback: &mut Playback, ed: &mut Editor) {
        match self {
            Self::Path(i) => {
                if self != Self::selected(&ed.sel) {
                    ed.sel.select_path(i);
                }
                ed.view.set_path(ed.doc.paths[i].can_eval());
            }
            Self::Shot(i) => {
                ed.sel.select_shot(i);
                if let Some(p) = tl.and_then(|t| editor::player_index(t, ed.doc.shots[i].player)) {
                    ed.view.watch_player(p);
                } else {
                    ed.view.set_path(false);
                }
            }
        }
        playback.playing = false;
        if let Some((start, _)) = self.range(&ed.doc) {
            playback.tick = tl
                .and_then(Timeline::tick_range)
                .map_or(start, |(a, b)| start.clamp(a, b));
        }
    }
}

#[derive(Clone, Copy)]
struct Take {
    item: Item,
    start: Tick,
    end: Tick,
    player: Option<u16>,
}

impl Take {
    fn playable(item: Item, doc: &Document, tl: &Timeline) -> Option<Self> {
        let (start, end) = item.range(doc)?;
        let (lo, hi) = tl.tick_range()?;
        if start < lo || end > hi || start >= end {
            return None;
        }
        let player = match item {
            Item::Path(i) => {
                if !doc.paths[i].can_eval() {
                    return None;
                }
                None
            }
            Item::Shot(i) => {
                let shot = &doc.shots[i];
                let life = editor::shot_life(tl, shot)?;
                if end > Tick::from_int(life.end) {
                    return None;
                }
                Some(editor::player_index(tl, shot.player)?)
            }
        };
        Some(Self {
            item,
            start,
            end,
            player,
        })
    }

    fn show(self, sel: &mut Selection, view: &mut PathView) {
        match self.item {
            Item::Path(i) => {
                if Item::selected(sel) != self.item {
                    sel.select_path(i);
                }
                view.set_path(true);
            }
            Item::Shot(i) => {
                sel.select_shot(i);
                view.watch_player(self.player.expect("validated player shot"));
            }
        }
        view.next = crate::camera::CameraMove::Cut;
    }
}

/// Only review state. Playback is still the single clock; cuts never retime
/// the document. Freeze the inputs so a deletion cannot redirect an index.
struct Review {
    input: Document,
    takes: Vec<Take>,
    at: usize,
    tick: Tick,
}

impl Review {
    fn start(doc: &Document, takes: Vec<Take>, selected: Item, tick: Tick) -> Option<Self> {
        // Resume inside the selected take, including the second of a pair of
        // overlapping angles. In a gap, start at the next take; wrap at EOF.
        let inside = |t: &Take| t.start <= tick && tick < t.end;
        let after = takes
            .iter()
            .position(|t| t.item == selected && tick == t.end);
        let at = if let Some(i) = after {
            (i + 1) % takes.len()
        } else {
            takes
                .iter()
                .position(|t| t.item == selected && inside(t))
                .or_else(|| takes.iter().position(inside))
                .or_else(|| takes.iter().position(|t| t.start > tick))
                .unwrap_or(0)
        };
        let take = takes.get(at)?;
        let tick = if after.is_none() && inside(take) {
            tick
        } else {
            take.start
        };
        Some(Self {
            input: doc.clone(),
            takes,
            at,
            tick,
        })
    }

    /// Play each take in full, even if another starts at the same time.
    /// Carry fractional ticks across as many cuts as this frame crossed.
    fn step(&mut self, mut tick: Tick) -> bool {
        while tick >= self.takes[self.at].end {
            let end = self.takes[self.at].end;
            let Some(next) = self.takes.get(self.at + 1) else {
                self.tick = end;
                return false;
            };
            tick = next.start + (tick.0 - end.0);
            self.at += 1;
        }
        self.tick = tick;
        true
    }
}

#[derive(Resource, Default)]
pub(super) struct Sequence {
    review: Option<Review>,
    queue: bool,
}

impl Sequence {
    fn stop(&mut self, playback: &mut Playback) {
        if self.review.take().is_some() {
            playback.playing = false;
        }
    }

    pub(super) fn workspace(&mut self, rendering: bool, playback: &mut Playback) {
        if self.queue != rendering {
            self.stop(playback);
            self.queue = rendering;
        }
    }
}

pub(super) fn button(ui: &mut egui::Ui, tl: &Timeline, playback: &mut Playback, ed: &mut Editor) {
    let queue = ed.sequence.queue;
    let label = if let Some(r) = &ed.sequence.review {
        format!("Pause · {}/{}", r.at + 1, r.takes.len())
    } else if queue {
        "Play queue".into()
    } else {
        "Play schedule".into()
    };
    if !ui.add_enabled(ed.project.trial.is_none(), egui::Button::new(label).selected(ed.sequence.review.is_some()))
        .on_hover_text("Review assigned cameras from the playhead, skipping gaps. Overlapping takes play in full.")
        .on_disabled_hover_text("Assign the preview or keep the original first.").clicked() { return; }
    if ed.sequence.review.is_some() {
        ed.sequence.stop(playback);
        return;
    }
    let items = ordered(&ed.doc);
    let mut skipped = 0;
    let mut takes = Vec::new();
    for item in items {
        if queue
            && match item {
                Item::Path(i) => ed.doc.paths[i].left_out,
                Item::Shot(i) => ed.doc.shots[i].left_out,
            }
        {
            continue;
        }
        if let Some(take) = Take::playable(item, &ed.doc, tl) {
            takes.push(take);
        } else {
            skipped += 1;
        }
    }
    let Some(review) = Review::start(&ed.doc, takes, Item::selected(&ed.sel), playback.tick) else {
        ed.project.info(if queue {
            "Queue a playable shot first."
        } else {
            "Add a playable path or player shot first."
        });
        return;
    };
    if skipped > 0 {
        ed.project.info(format!(
            "Skipping {skipped} incomplete or unavailable take(s)."
        ));
    }
    ed.angles.leave_grid();
    review.takes[review.at].show(&mut ed.sel, &mut ed.view);
    playback.tick = review.tick;
    playback.playing = true;
    ed.sequence.review = Some(review);
}

/// A pause or seek before the clock runs is manual input. A pause *by* the
/// clock at demo end may still need to cut back to an overlapping angle.
pub(super) fn check_input(
    mut seq: ResMut<Sequence>,
    mut playback: ResMut<Playback>,
    demo: Option<Res<DemoTimeline>>,
    windows: Res<Windows>,
) {
    if let Some(r) = &seq.review
        && (!playback.playing
            || playback.tick != r.tick
            || demo.is_none_or(|d| d.is_changed())
            || windows.start_screen
            || windows.rendering() != seq.queue)
    {
        seq.stop(&mut playback);
    }
}

pub(super) fn advance(
    mut seq: ResMut<Sequence>,
    mut playback: ResMut<Playback>,
    doc: Res<Document>,
    project: Res<ProjectState>,
    mut sel: ResMut<Selection>,
    mut view: ResMut<PathView>,
) {
    let Some(r) = &mut seq.review else {
        return;
    };
    let current = r.takes[r.at];
    if *doc != r.input
        || project.trial.is_some()
        || current.item != Item::selected(&sel)
        || view.watch != current.player
        || view.wanted != current.player.is_none()
    {
        seq.stop(&mut playback);
        return;
    }
    let before = r.at;
    playback.playing = r.step(playback.tick);
    playback.tick = r.tick;
    if before != r.at {
        r.takes[r.at].show(&mut sel, &mut view);
    }
    if !playback.playing {
        seq.review = None;
    }
}

/// Match the complete recorded take, except the queue checkbox. Neither a
/// renamed take nor two indistinguishable copies should silently be retried.
pub(super) fn retry_items(
    doc: &Document,
    takes: &[sightline_hlae::render::ShotKind],
) -> Option<Vec<Item>> {
    use sightline_hlae::render::ShotKind;
    let mut items = Vec::new();
    for take in takes {
        let item = match take {
            ShotKind::Path(original) => {
                let mut candidate = original.clone();
                let mut found = doc.paths.iter().enumerate().filter(|(_, p)| {
                    candidate.left_out = p.left_out;
                    **p == candidate
                });
                let i = found.next()?.0;
                if found.next().is_some() {
                    return None;
                }
                Item::Path(i)
            }
            ShotKind::Pov(original) => {
                let mut candidate = original.clone();
                let mut found = doc.shots.iter().enumerate().filter(|(_, s)| {
                    candidate.left_out = s.left_out;
                    **s == candidate
                });
                let i = found.next()?.0;
                if found.next().is_some() {
                    return None;
                }
                Item::Shot(i)
            }
        };
        if items.contains(&item) {
            return None;
        }
        items.push(item);
    }
    (!items.is_empty()).then_some(items)
}

pub(crate) fn ordered(doc: &Document) -> Vec<Item> {
    let mut items: Vec<_> = (0..doc.paths.len())
        .map(Item::Path)
        .chain((0..doc.shots.len()).map(Item::Shot))
        .collect();
    // Stable ties: paths, then player shots, in their original order. Empty
    // paths have no start and must sort after even the last possible tick.
    items.sort_by_key(|item| {
        item.range(doc)
            .map_or(i64::MAX, |(t, _)| i64::from(t.round()))
    });
    items
}

pub(super) fn neighbours(doc: &Document, sel: &Selection) -> Option<(Option<Item>, Option<Item>)> {
    let items = ordered(doc);
    let timed = &items[..items.partition_point(|item| item.range(doc).is_some())];
    if timed.is_empty() {
        return None;
    }
    let i = timed.iter().position(|&item| item == Item::selected(sel));
    Some(match i {
        Some(i) => (
            i.checked_sub(1).map(|k| timed[k]),
            timed.get(i + 1).copied(),
        ),
        None => (None, timed.first().copied()),
    })
}

pub(super) fn show(
    ui: &mut egui::Ui,
    tl: Option<&Timeline>,
    playback: &mut Playback,
    bindings: &Bindings,
    ed: &mut Editor,
) {
    let items = ordered(&ed.doc);
    if items.is_empty() {
        ui.add_space(8.0);
        ui.strong("No shots yet");
        ui.weak(format!(
            "Choose a player from Add shot, or press {} to start a camera path.",
            bindings.chords_label(Action::AddKeyframe)
        ));
        return;
    }
    let rate = tl.map_or_else(TickRate::default, Timeline::tick_rate);
    let muted = theme::egui_rgb(theme::MUTED);
    let accent = theme::egui_rgb(theme::ACCENT);
    // Reveal timeline/transport selections once, without fighting a user
    // scrolling away from the active take to look for another one.
    let selected = Item::selected(&ed.sel);
    let last = ui.id().with("last-schedule-selection");
    let changed = ui.data_mut(|data| {
        let old = data.get_temp::<Item>(last);
        data.insert_temp(last, selected);
        old != Some(selected)
    });
    let mut pick = None;
    let mut duplicate = None;
    let mut untimed = false;
    for (n, item) in items.into_iter().enumerate() {
        let range = item.range(&ed.doc);
        if range.is_none() && !untimed {
            section(ui, "UNSCHEDULED", "");
            untimed = true;
        }
        let active = item == selected;
        let (rect, response) = ui
            .push_id(item, |ui| {
                ui.allocate_exact_size(vec2(ui.available_width(), 52.0), Sense::click())
            })
            .inner;
        if active && changed {
            response.scroll_to_me(None);
        }
        if !ui.is_rect_visible(rect) {
            continue;
        }
        let (name, camera, colour) = match item {
            Item::Path(i) => {
                let p = &ed.doc.paths[i];
                let detail = if p.keys().is_empty() {
                    "Path · Add a key to start".into()
                } else {
                    format!(
                        "Path · {}",
                        path_detail(p.keys().len(), path_seconds(rate, p))
                    )
                };
                (&p.name, detail, muted)
            }
            Item::Shot(i) => {
                let shot = &ed.doc.shots[i];
                let dot = tl
                    .and_then(|t| editor::shot_life(t, shot))
                    .map_or(muted, |l| theme::team_egui(l.team));
                let kind = shot
                    .follow
                    .map_or("POV", |f| f.framing().unwrap_or("Custom follow"));
                (
                    &shot.name,
                    format!("{kind} · {}", shot_player_name(tl, shot)),
                    dot,
                )
            }
        };
        let time = range
            .map(|(a, _)| shot_time(tl, rate, a))
            .unwrap_or_default();
        let duration = match (item, range) {
            (Item::Shot(_), Some((a, b))) => seconds_label(rate.seconds(b - a.0)),
            _ => String::new(),
        };
        let paint = ui.painter();
        let fill = if active {
            theme::tint(theme::ACCENT, 36)
        } else if response.hovered() {
            theme::egui_rgb(theme::S3)
        } else {
            theme::egui_rgb(theme::S2)
        };
        paint.rect_filled(rect, 5.0, fill);
        if active {
            paint.rect_filled(
                Rect::from_min_size(rect.min, vec2(3.0, rect.height())),
                2.0,
                accent,
            );
        }
        let number = if untimed {
            "–".into()
        } else {
            format!("{:02}", n + 1)
        };
        paint.text(
            rect.min + vec2(18.0, 16.0),
            egui::Align2::CENTER_CENTER,
            number,
            egui::FontId::monospace(12.0),
            if active { accent } else { muted },
        );
        paint.circle_filled(rect.min + vec2(18.0, 36.0), 3.0, colour);
        for (y, label, value, color) in [
            (16.0, name.as_str(), time, ui.visuals().text_color()),
            (36.0, camera.as_str(), duration, muted),
        ] {
            let right = paint.text(
                rect.right_top() + vec2(-7.0, y),
                egui::Align2::RIGHT_CENTER,
                value,
                egui::FontId::monospace(11.0),
                muted,
            );
            let mut job = runs(ui, &[(label, color)]);
            job.wrap = egui::text::TextWrapping::truncate_at_width(
                (right.left() - rect.left() - 38.0).max(1.0),
            );
            let text = paint.layout_job(job);
            paint.galley(
                rect.min + vec2(32.0, y - text.size().y * 0.5),
                text,
                Color32::PLACEHOLDER,
            );
        }
        let tips = range.map_or_else(
            || "No keys".into(),
            |(a, b)| format!("Ticks {}–{}", a.round(), b.round()),
        );
        let response = response.on_hover_text(format!("{name}\n{camera}\n{tips}"));
        if response.clicked() {
            pick = Some(item);
        }
        if let Item::Path(i) = item {
            response.context_menu(|ui| {
                if ui
                    .button(with_chord(
                        "Duplicate path",
                        &bindings.chords_label(Action::DuplicatePath),
                    ))
                    .clicked()
                {
                    duplicate = Some(i);
                    ui.close();
                }
            });
        }
    }
    if let Some(i) = duplicate {
        editor::duplicate_path(&mut ed.doc, &mut ed.sel, i);
        pick = Some(Item::Path(ed.sel.path));
    }
    if let Some(item) = pick {
        item.open(tl, playback, ed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Item::{Path, Shot};

    fn review(selected: Item, tick: f64) -> Review {
        let takes = [
            (Path(1), 10, 20, None),
            (Shot(0), 10, 15, Some(3)),
            (Shot(1), 30, 33, Some(4)),
        ]
        .into_iter()
        .map(|(item, a, b, player)| Take {
            item,
            start: Tick::from_int(a),
            end: Tick::from_int(b),
            player,
        })
        .collect();
        Review::start(&Document::default(), takes, selected, Tick::new(tick)).unwrap()
    }

    #[test]
    fn review_skips_gaps_plays_ties_and_keeps_fractional_ticks() {
        let mut r = review(Path(0), 0.);
        assert_eq!(r.tick, Tick::new(10.));
        assert!(r.step(Tick::new(20.25)));
        assert_eq!((r.at, r.tick), (1, Tick::new(10.25)));
        assert!(r.step(Tick::new(15.5)));
        assert_eq!((r.at, r.tick), (2, Tick::new(30.5)));
        assert!(!r.step(Tick::new(37.)));
        assert_eq!(r.tick, Tick::new(33.));
        assert_eq!(review(Shot(1), 33.).tick, Tick::new(10.));
        assert!(Review::start(&Document::default(), vec![], Path(0), Tick::new(0.)).is_none());
    }

    #[test]
    fn review_resumes_the_selected_angle_and_cuts_without_a_glide() {
        let r = review(Shot(0), 12.5);
        assert_eq!((r.at, r.tick), (1, Tick::new(12.5)));
        let (mut sel, mut view) = (Selection::default(), PathView::default());
        r.takes[1].show(&mut sel, &mut view);
        assert_eq!((sel.shot, view.watch), (Some(0), Some(3)));
        r.takes[0].show(&mut sel, &mut view);
        assert_eq!(Item::selected(&sel), Path(1));
        assert_eq!(view.mode(), ViewMode::Path);
        assert_eq!(view.next, crate::camera::CameraMove::Cut);
        assert_eq!(review(Path(0), 25.).tick, Tick::new(30.));
    }

    #[test]
    fn review_stops_on_workspace_switch_and_does_not_stop_free_playback() {
        let mut s = Sequence {
            review: Some(review(Path(1), 14.)),
            queue: false,
        };
        let mut playback = Playback {
            playing: true,
            ..default()
        };
        s.workspace(true, &mut playback);
        assert!(!playback.playing && s.review.is_none());
        playback.playing = true;
        s.workspace(false, &mut playback);
        assert!(playback.playing);
    }

    #[test]
    fn clock_at_demo_end_still_cuts_to_an_overlap_but_manual_seek_stops() {
        use sightline_demo::{DemoInfo, Player, PlayerSample};
        let sample = PlayerSample {
            player: 0,
            team: Team::Ct,
            alive: true,
            pos: [0.; 3],
            pitch: 0.,
            yaw: 0.,
            body_yaw: 0.,
            agent: 0,
            weapon: 0,
            crouched: false,
            airborne: false,
            eye_height: 64.,
        };
        let tl = Timeline::new(
            DemoInfo {
                tick_rate: TickRate::new(128.).unwrap(),
                ..default()
            },
            vec![Player {
                name: "Test".into(),
                steamid: Some(1),
                crosshair: None,
            }],
            (0..=32).map(|t| (t, sample)).collect(),
            vec![],
            vec![],
            vec![],
        );
        let doc = Document {
            paths: vec![CameraPath::new("Untimed")],
            shots: vec![
                PovShot::new("A", 1, Tick::new(0.), Tick::new(32.)),
                PovShot::new("B", 1, Tick::new(8.), Tick::new(20.)),
                PovShot::new("Absent", 2, Tick::new(12.), Tick::new(14.)),
            ],
            ..default()
        };
        let takes: Vec<_> = ordered(&doc)
            .into_iter()
            .filter_map(|i| Take::playable(i, &doc, &tl))
            .collect();
        assert_eq!(takes.len(), 2);
        let mut app = App::new();
        app.insert_resource(DemoTimeline(tl.into()))
            .insert_resource(doc.clone())
            .init_resource::<Time>()
            .init_resource::<Windows>()
            .init_resource::<Sequence>()
            .init_resource::<ProjectState>()
            .init_resource::<Playback>()
            .init_resource::<Selection>()
            .init_resource::<PathView>()
            .add_systems(
                Update,
                (check_input, crate::playback::advance_clock, advance).chain(),
            );
        app.update(); // load the demo before entering review
        let tick = Tick::new(30.);
        app.world_mut().resource_mut::<Sequence>().review =
            Review::start(&doc, takes, Shot(0), tick);
        app.world_mut().resource_mut::<Selection>().select_shot(0);
        app.world_mut().resource_mut::<PathView>().watch_player(0);
        *app.world_mut().resource_mut::<Playback>() = Playback {
            tick,
            playing: true,
            speed: 1.,
        };
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(std::time::Duration::from_micros(15625));
        app.update();
        assert_eq!(app.world().resource::<Selection>().shot, Some(1));
        assert_eq!(app.world().resource::<Playback>().tick, Tick::new(8.));
        app.update();
        assert_eq!(app.world().resource::<Playback>().tick, Tick::new(10.));
        app.world_mut().resource_mut::<Playback>().tick = Tick::new(17.);
        app.update();
        assert!(app.world().resource::<Sequence>().review.is_none());
        assert!(!app.world().resource::<Playback>().playing);
        assert_eq!(app.world().resource::<Playback>().tick, Tick::new(17.));
    }

    #[test]
    fn retry_tracks_exact_takes_not_names_or_queue_flags() {
        let shot = PovShot::new("Shared", 1, Tick::from_int(2), Tick::from_int(6));
        let mut doc = Document {
            paths: vec![CameraPath::new("Shared")],
            shots: vec![shot.clone()],
            ..default()
        };
        let input = sightline_hlae::render::ShotKind::ordered(&doc.paths, &doc.shots);
        doc.shots[0].left_out = true;
        assert_eq!(
            retry_items(&doc, &input),
            Some(vec![Item::Path(0), Item::Shot(0)])
        );
        doc.shots.push(shot);
        assert_eq!(retry_items(&doc, &input), None);
        doc.shots[1].fov = Some(55.);
        assert_eq!(retry_items(&doc, &input[1..]), Some(vec![Item::Shot(0)]));
        doc.shots.remove(0);
        assert_eq!(retry_items(&doc, &input), None);
    }

    #[test]
    fn ties_overlaps_and_untimed_paths_keep_document_identity() {
        let mut doc = Document::default();
        doc.paths.push(CameraPath::new("empty"));
        let mut path = CameraPath::new("intro");
        path.insert(CameraKey::from_euler(
            Tick::from_int(20),
            [0.0; 3],
            Default::default(),
            90.0,
        ));
        doc.paths.push(path);
        for t in [20, 10, 20] {
            doc.shots.push(PovShot::new(
                "take",
                1,
                Tick::from_int(t),
                Tick::from_int(30),
            ));
        }
        doc.shots[2].follow = Some(FollowCamera::default());
        let before = doc.clone();
        assert_eq!(ordered(&doc), [Shot(1), Path(1), Shot(0), Shot(2), Path(0)]);
        let mut sel = Selection::default();
        assert_eq!(neighbours(&doc, &sel), Some((None, Some(Shot(1)))));
        sel.select_shot(0);
        assert_eq!(neighbours(&doc, &sel), Some((Some(Path(1)), Some(Shot(2)))));
        sel.select_shot(2);
        assert_eq!(neighbours(&doc, &sel), Some((Some(Shot(0)), None)));
        assert_eq!(doc, before);
        doc.shots.clear();
        doc.paths.truncate(1);
        assert_eq!(neighbours(&doc, &sel), None);
    }
}
