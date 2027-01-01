//! The shot list: paths and player shots in the project's own order
//! (`Document::list`, project version 5), not sorted by time. The batch
//! records in the same list order (`record::render_order`). Overlapping
//! takes remain independently selectable, even with identical in-points.
use sightline_hlae::play_list::Click;

use super::*;
use crate::preview::{Cs2View, Id, InCs2, Source, Want};
pub(crate) use crate::project::Item;
use crate::project::{ListRow, Row, Slot};

impl Item {
    pub(crate) fn selected(sel: &Selection) -> Self {
        sel.shot.map_or(Self::Path(sel.path), Self::Shot)
    }

    fn range(self, doc: &Document) -> Option<(Tick, Tick)> {
        doc.range(self)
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
        // overlapping angles. In a gap, start at the first take in list
        // order under the playhead, else the first listed that starts
        // later; wrap at the end. Takes then play in list order.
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
pub(crate) struct Sequence {
    review: Option<Review>,
    queue: bool,
    /// A click for the list in CS2, until `preview` has taken it.
    pub(crate) ask: Option<Want>,
    /// What `preview` says about it.
    pub(crate) cs2: InCs2,
}

impl Sequence {
    /// Play list or Play queue is running.
    pub(crate) fn playing(&self) -> bool {
        self.review.is_some()
    }

    /// The list the buttons are about now.
    fn source(&self) -> Source {
        if self.queue && self.cs2.queue_too {
            Source::Queue
        } else {
            Source::List
        }
    }

    /// With CS2 open the button plays there.
    fn in_cs2(&self) -> bool {
        self.cs2.open && (!self.queue || self.cs2.queue_too)
    }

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

/// The same button while CS2 is open: the list plays there.
fn cs2_button(ui: &mut egui::Ui, ed: &mut Editor) {
    let playing = ed.sequence.cs2.playing;
    let source = ed.sequence.source();
    let (label, tip) = match (playing, source) {
        (Some((at, of)), _) => (
            format!("Playing in CS2 · {at}/{of}"),
            "Stop the list in CS2",
        ),
        (None, Source::List) => (
            "Play list in CS2".into(),
            "Play every shot in CS2, one after the other, from the first",
        ),
        (None, Source::Queue) => (
            "Play queue in CS2".into(),
            "Play the ticked shots in CS2, one after the other, from the first",
        ),
    };
    let button = egui::Button::new(label).selected(playing.is_some());
    let on = playing.is_some() || ed.project.trial.is_none();
    if ui
        .add_enabled(on, button)
        .on_hover_text(tip)
        .on_disabled_hover_text("Assign the preview or keep the original first.")
        .clicked()
    {
        ed.sequence.ask = Some(match playing {
            Some(_) => Want::List(Click::Stop),
            None => Want::PlayList(source, None),
        });
    }
}

pub(super) fn button(ui: &mut egui::Ui, tl: &Timeline, playback: &mut Playback, ed: &mut Editor) {
    let queue = ed.sequence.queue;
    if ed.sequence.review.is_none() && (ed.sequence.cs2.playing.is_some() || ed.sequence.in_cs2()) {
        cs2_button(ui, ed);
        return;
    }
    let label = if let Some(r) = &ed.sequence.review {
        format!("Pause · {}/{}", r.at + 1, r.takes.len())
    } else if queue {
        "Play queue".into()
    } else {
        "Play list".into()
    };
    if !ui.add_enabled(ed.project.trial.is_none(), egui::Button::new(label).selected(ed.sequence.review.is_some()))
        .on_hover_text("Review assigned cameras in list order from the playhead, skipping gaps. Overlapping takes play in full.")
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

/// Match the complete recorded take, except the queue checkbox and the
/// list id (a report from before ids, or a copy, still matches). Neither a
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
                    candidate.id = p.id;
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
                    candidate.id = s.id;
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

/// Every path and shot in list order (folders flattened).
pub(crate) fn ordered(doc: &Document) -> Vec<Item> {
    doc.ordered()
}

/// The timed takes before and after the selected one, in list order
/// (paths without keys are passed over).
pub(super) fn neighbours(doc: &Document, sel: &Selection) -> Option<(Option<Item>, Option<Item>)> {
    let timed: Vec<Item> = ordered(doc)
        .into_iter()
        .filter(|item| item.range(doc).is_some())
        .collect();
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

const ROW_H: f32 = 52.0;
const FOLDER_H: f32 = 30.0;
/// How far items in a folder are indented.
const INDENT: f32 = 12.0;

/// How close to the list's top or bottom edge a drag scrolls it, and how far
/// beside the list a drop still counts.
const DRAG_EDGE: f32 = 24.0;

/// The row being dragged.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Dragged {
    Item(Item),
    Folder(u32),
}

/// Where a drop lands, and how to show it: a line at `y` (indented when it
/// is inside a folder), or the folder row `into` highlighted.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Drop {
    slot: Slot,
    y: f32,
    indent: bool,
    into: Option<Rect>,
}

/// The drop for a row dragged to height `y` over the drawn rows. An item
/// dropped on the middle of a folder row goes in at the end, and so does one
/// on the lower half of the folder's last item; otherwise it goes before the
/// first row whose middle is below `y` (inside a folder if that row is). A
/// folder only moves among the top-level rows.
fn drop_at(doc: &Document, drawn: &[(Rect, Row)], y: f32, what: Dragged) -> Option<Drop> {
    let (first, last) = (drawn.first()?.0, drawn.last()?.0);
    if let Dragged::Item(_) = what
        && let Some((rect, id)) = drawn.iter().find_map(|&(r, row)| match row {
            Row::Folder { id, .. } if y > r.top() + 6.0 && y < r.bottom() - 6.0 => Some((r, id)),
            _ => None,
        })
    {
        let index = doc.folder(id).map_or(0, |f| f.items.len());
        return Some(Drop {
            slot: Slot {
                folder: Some(id),
                index,
            },
            y: rect.bottom(),
            indent: true,
            into: Some(rect),
        });
    }
    let before = drawn
        .iter()
        .position(|(r, _)| y < r.center().y)
        .unwrap_or(drawn.len());
    if let Dragged::Item(_) = what
        && let Some(&(
            rect,
            Row::Item {
                folder: Some(f), ..
            },
        )) = before.checked_sub(1).and_then(|i| drawn.get(i))
        && y <= rect.bottom()
        && !matches!(drawn.get(before), Some((_, Row::Item { folder: Some(x), .. })) if *x == f)
    {
        return Some(Drop {
            slot: Slot {
                folder: Some(f),
                index: doc.folder(f).map_or(0, |f| f.items.len()),
            },
            y: rect.bottom() + 1.0,
            indent: true,
            into: None,
        });
    }
    let end = Drop {
        slot: Slot {
            folder: None,
            index: doc.list.len(),
        },
        y: last.bottom() + 1.0,
        indent: false,
        into: None,
    };
    let Some(&(rect, row)) = drawn.get(before) else {
        return Some(end);
    };
    let top = |index| Slot {
        folder: None,
        index,
    };
    let (slot, indent) = match (row, what) {
        (Row::Folder { id, .. }, _) => (top(top_index(doc, id)), false),
        (
            Row::Item {
                folder: Some(f), ..
            },
            Dragged::Folder(_),
        ) => {
            // Not inside another folder: after the folder this row is in.
            (top(top_index(doc, f) + 1), false)
        }
        (Row::Item { item, folder }, _) => {
            let slot = doc.id_of(item).and_then(|id| doc.slot_of(id))?;
            (slot, folder.is_some())
        }
    };
    if let (
        Dragged::Folder(_),
        Row::Item {
            folder: Some(f), ..
        },
    ) = (what, row)
    {
        // Drawn below the folder's last row.
        let y = drawn
            .iter()
            .rev()
            .find(|(_, r)| matches!(r, Row::Item { folder: Some(x), .. } if *x == f))
            .map_or(rect.top(), |(r, _)| r.bottom() + 1.0);
        return Some(Drop {
            slot,
            y,
            indent,
            into: None,
        });
    }
    Some(Drop {
        slot,
        y: if before == 0 {
            first.top() - 1.0
        } else {
            rect.top() - 1.0
        },
        indent,
        into: None,
    })
}

fn top_index(doc: &Document, folder: u32) -> usize {
    doc.list
        .iter()
        .position(|r| matches!(r, ListRow::Folder(f) if f.id == folder))
        .unwrap_or(doc.list.len())
}

/// The dragged row's name, beside the pointer.
fn drag_label(ui: &egui::Ui, pos: egui::Pos2, name: &str) {
    let layer = egui::LayerId::new(egui::Order::Tooltip, ui.id().with("drag-label"));
    let paint = ui.ctx().layer_painter(layer);
    let mut job = runs(ui, &[(name, ui.visuals().text_color())]);
    job.wrap = egui::text::TextWrapping::truncate_at_width(200.0);
    let text = paint.layout_job(job);
    let rect = Rect::from_min_size(pos + vec2(14.0, 10.0), text.size() + vec2(16.0, 10.0));
    paint.rect(
        rect,
        5.0,
        theme::egui_rgb(theme::S3),
        Stroke::new(1.0, theme::egui_rgb(theme::ACCENT)),
        egui::StrokeKind::Inside,
    );
    paint.galley(rect.min + vec2(8.0, 5.0), text, Color32::PLACEHOLDER);
}

/// The six-dot grip, painted where a row's number was.
fn grip_dots(paint: &egui::Painter, c: egui::Pos2, colour: Color32) {
    for dx in [-3.0, 3.0] {
        for dy in [-6.0, 0.0, 6.0] {
            paint.circle_filled(c + vec2(dx, dy), 1.6, colour);
        }
    }
}

/// A folder's header row: chevron, name (or the rename field), item count.
/// Click to collapse or expand, drag to move; right-click to rename or delete.
#[allow(clippy::too_many_arguments)]
fn folder_row(
    ui: &mut egui::Ui,
    ed: &mut Editor,
    id: u32,
    len: usize,
    dragging: Option<Dragged>,
    renaming: &mut Option<(u32, String)>,
    drawn: &mut Vec<(Rect, Row)>,
    act: &mut Option<FolderAct>,
) -> egui::Response {
    let open = !ed.project.collapsed.contains(&id);
    let name = ed
        .doc
        .folder(id)
        .map_or_else(String::new, |f| f.name.clone());
    let (rect, response) = ui
        .push_id(("folder", id), |ui| {
            ui.allocate_exact_size(
                vec2(ui.available_width(), FOLDER_H),
                Sense::click_and_drag(),
            )
        })
        .inner;
    drawn.push((rect, Row::Folder { id, len }));
    let muted = theme::egui_rgb(theme::MUTED);
    let paint = ui.painter();
    let hovered = response.hovered();
    paint.rect_filled(
        rect,
        5.0,
        if hovered {
            theme::egui_rgb(theme::S2)
        } else {
            ui.visuals().faint_bg_color
        },
    );
    if dragging == Some(Dragged::Folder(id)) {
        paint.rect_stroke(
            rect,
            5.0,
            Stroke::new(1.0, theme::egui_rgb(theme::ACCENT)),
            egui::StrokeKind::Inside,
        );
    }
    if dragging == Some(Dragged::Folder(id)) {
        grip_dots(paint, rect.min + vec2(18.0, rect.height() * 0.5), muted);
    } else {
        crate::timeline::expander(
            paint,
            rect.min + vec2(18.0, rect.height() * 0.5),
            open,
            if hovered {
                ui.visuals().text_color()
            } else {
                muted
            },
        );
    }
    let count = paint.text(
        rect.right_center() + vec2(-7.0, 0.0),
        egui::Align2::RIGHT_CENTER,
        if len == 1 {
            "1 shot".to_owned()
        } else {
            format!("{len} shots")
        },
        egui::FontId::proportional(11.0),
        muted,
    );
    let text_rect = Rect::from_min_max(
        rect.min + vec2(32.0, 3.0),
        egui::Pos2::new(count.left() - 6.0, rect.bottom() - 3.0),
    );
    match renaming {
        Some((rid, text)) if *rid == id => {
            let field = ui.put(
                text_rect,
                egui::TextEdit::singleline(text)
                    .id(ui.id().with(("rename-folder", id)))
                    .char_limit(64),
            );
            if !field.has_focus() && !field.lost_focus() {
                field.request_focus();
            }
            if field.lost_focus() {
                if !ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                    *act = Some(FolderAct::Rename(id, text.clone()));
                }
                *renaming = None;
            }
        }
        _ => {
            let mut job = runs(ui, &[(&name, ui.visuals().text_color())]);
            job.wrap = egui::text::TextWrapping::truncate_at_width(text_rect.width().max(1.0));
            let galley = paint.layout_job(job);
            paint.galley(
                egui::Pos2::new(text_rect.left(), rect.center().y - galley.size().y * 0.5),
                galley,
                Color32::PLACEHOLDER,
            );
        }
    }
    if response.drag_started_by(egui::PointerButton::Primary) {
        *act = Some(FolderAct::DragStart(id));
    }
    if response.drag_stopped_by(egui::PointerButton::Primary) {
        *act = Some(FolderAct::Dropped);
    }
    if response.clicked() {
        *act = Some(FolderAct::Toggle(id));
    }
    if response.double_clicked() {
        *renaming = Some((id, name.clone()));
    }
    response.context_menu(|ui| {
        if ui.button("Rename").clicked() {
            *renaming = Some((id, name.clone()));
            ui.close();
        }
        if ui
            .button(if open { "Collapse" } else { "Expand" })
            .clicked()
        {
            *act = Some(FolderAct::Toggle(id));
            ui.close();
        }
        ui.separator();
        if ui
            .button("Delete folder")
            .on_hover_text("The shots in it stay, where the folder was")
            .clicked()
        {
            *act = Some(FolderAct::Delete(id));
            ui.close();
        }
    });
    response
}

/// What a folder row asked for, acted on after the list is drawn.
#[derive(Clone, Debug)]
enum FolderAct {
    Toggle(u32),
    Rename(u32, String),
    Delete(u32),
    DragStart(u32),
    Dropped,
}

/// ▶ in place of the number: CS2 shows this one.
fn playing_mark(paint: &egui::Painter, c: egui::Pos2) {
    paint.add(egui::Shape::convex_polygon(
        vec![
            c + vec2(-3.5, -5.0),
            c + vec2(5.0, 0.0),
            c + vec2(-3.5, 5.0),
        ],
        theme::OK,
        Stroke::NONE,
    ));
}

pub(super) fn show(
    ui: &mut egui::Ui,
    tl: Option<&Timeline>,
    playback: &mut Playback,
    bindings: &Bindings,
    cs2: &Cs2View,
    ed: &mut Editor,
) {
    let rows = ed.doc.rows();
    let rename_id = ui.id().with("schedule-rename");
    let mut renaming: Option<(u32, String)> = ui.data(|d| d.get_temp(rename_id));
    ui.horizontal(|ui| {
        if ui
            .add_enabled(rows.len() > 1, egui::Button::new("Sort by time").small())
            .on_hover_text(
                "Put the list in start-tick order once. Your order is kept from then on; \
                 Undo puts the old order back.",
            )
            .clicked()
            && !ed.doc.sort_by_time()
        {
            ed.project.info("The list is already in time order.");
        }
        if ui
            .small_button("New folder")
            .on_hover_text("Add a folder after the selected shot; drag shots onto it")
            .clicked()
        {
            let after = Item::selected(&ed.sel);
            let after = ed.doc.id_of(after).map(|_| after);
            let id = ed.doc.new_folder(after);
            let name = ed
                .doc
                .folder(id)
                .map(|f| f.name.clone())
                .unwrap_or_default();
            renaming = Some((id, name));
        }
    });
    if rows.is_empty() {
        ui.add_space(8.0);
        ui.strong("No shots yet");
        ui.weak(format!(
            "Choose a player from + Shot above, or press {} to start a camera path.",
            bindings.chords_label(Action::AddKeyframe)
        ));
        ui.data_mut(|d| match renaming {
            Some(r) => {
                d.insert_temp(rename_id, r);
            }
            None => {
                d.remove::<(u32, String)>(rename_id);
            }
        });
        return;
    }
    let rate = tl.map_or_else(TickRate::default, Timeline::tick_rate);
    let muted = theme::egui_rgb(theme::MUTED);
    let accent = theme::egui_rgb(theme::ACCENT);
    // Reveal timeline/transport selections once, without fighting a user
    // scrolling away from the active take to look for another one. A
    // selection inside a collapsed folder opens it.
    let selected = Item::selected(&ed.sel);
    let last = ui.id().with("last-schedule-selection");
    let changed = ui.data_mut(|data| {
        let old = data.get_temp::<Item>(last);
        data.insert_temp(last, selected);
        old != Some(selected)
    });
    if changed
        && let Some(Row::Item {
            folder: Some(f), ..
        }) = rows
            .iter()
            .find(|r| matches!(r, Row::Item { item, .. } if *item == selected))
    {
        ed.project.collapsed.remove(f);
    }
    let drag_id = ui.id().with("schedule-drag");
    let mut dragging: Option<Dragged> = ui.data(|d| d.get_temp(drag_id));
    let mut pick = None;
    let mut duplicate = None;
    let mut play_from = None;
    let mut step = None;
    let mut into = None;
    let mut dropped = false;
    let mut folder_act = None;
    let mut drawn = Vec::with_capacity(rows.len());
    let folders: Vec<(u32, String)> = ed
        .doc
        .list
        .iter()
        .filter_map(|r| match r {
            ListRow::Folder(f) => Some((f.id, f.name.clone())),
            _ => None,
        })
        .collect();
    let mut n = 0;
    for row in &rows {
        let (item, folder) = match *row {
            Row::Folder { id, len } => {
                let mut act = None;
                folder_row(
                    ui,
                    ed,
                    id,
                    len,
                    dragging,
                    &mut renaming,
                    &mut drawn,
                    &mut act,
                );
                match act {
                    Some(FolderAct::DragStart(id)) => {
                        dragging = Some(Dragged::Folder(id));
                        ui.data_mut(|d| d.insert_temp(drag_id, Dragged::Folder(id)));
                    }
                    Some(FolderAct::Dropped) => dropped = true,
                    Some(a) => folder_act = Some(a),
                    None => {}
                }
                continue;
            }
            Row::Item { item, folder } => (item, folder),
        };
        n += 1;
        if folder.is_some_and(|f| ed.project.collapsed.contains(&f)) {
            continue;
        }
        let range = item.range(&ed.doc);
        let active = item == selected;
        let (full, response) = ui
            .push_id(item, |ui| {
                ui.allocate_exact_size(vec2(ui.available_width(), ROW_H), Sense::click_and_drag())
            })
            .inner;
        let rect = if folder.is_some() {
            full.with_min_x(full.min.x + INDENT)
        } else {
            full
        };
        drawn.push((rect, *row));
        if response.drag_started_by(egui::PointerButton::Primary) {
            dragging = Some(Dragged::Item(item));
            ui.data_mut(|d| d.insert_temp(drag_id, Dragged::Item(item)));
        }
        if response.drag_stopped_by(egui::PointerButton::Primary) {
            dropped = true;
        }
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
                    format!("{kind} · {}", shot_player_name(tl, shot, &ed.doc.names)),
                    dot,
                )
            }
        };
        let id = match item {
            Item::Path(i) => Id::Path(ed.doc.paths[i].id),
            Item::Shot(i) => Id::Shot(ed.doc.shots[i].id),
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
        if dragging == Some(Dragged::Item(item)) {
            paint.rect_stroke(
                rect,
                5.0,
                Stroke::new(1.0, accent),
                egui::StrokeKind::Inside,
            );
        }
        if active {
            paint.rect_filled(
                Rect::from_min_size(rect.min, vec2(3.0, rect.height())),
                2.0,
                accent,
            );
        }
        let showing = cs2.showing == Some(id);
        if (response.hovered() && !showing) || dragging == Some(Dragged::Item(item)) {
            grip_dots(
                paint,
                rect.min + vec2(18.0, 22.0),
                if active { accent } else { muted },
            );
        } else {
            if showing {
                playing_mark(paint, rect.min + vec2(18.0, 16.0));
            } else {
                paint.text(
                    rect.min + vec2(18.0, 16.0),
                    egui::Align2::CENTER_CENTER,
                    format!("{n:02}"),
                    egui::FontId::monospace(12.0),
                    if active { accent } else { muted },
                );
            }
            paint.circle_filled(rect.min + vec2(18.0, 36.0), 3.0, colour);
        }
        let mark = cs2.marks.get(&id);
        for (y, label, value, color, mark) in [
            (16.0, name.as_str(), time, ui.visuals().text_color(), mark),
            (36.0, camera.as_str(), duration, muted, None),
        ] {
            let right = paint.text(
                rect.right_top() + vec2(-7.0, y),
                egui::Align2::RIGHT_CENTER,
                value,
                egui::FontId::monospace(11.0),
                muted,
            );
            let mut end = right.left();
            if mark.is_some() {
                end -= 8.0;
                paint.circle_filled(egui::pos2(end, rect.top() + y), 3.0, theme::WARN);
                end -= 3.0;
            }
            let mut job = runs(ui, &[(label, color)]);
            job.wrap =
                egui::text::TextWrapping::truncate_at_width((end - rect.left() - 38.0).max(1.0));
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
        let mark = mark.map_or(String::new(), |m| format!("\n{}", m.tip()));
        let response = response.on_hover_text(format!("{name}\n{camera}\n{tips}{mark}"));
        if response.clicked() {
            pick = Some(item);
        }
        response.context_menu(|ui| {
            for (label, action, down) in [
                ("Move up", Action::MoveItemUp, false),
                ("Move down", Action::MoveItemDown, true),
            ] {
                if ui
                    .button(with_chord(label, &bindings.chords_label(action)))
                    .clicked()
                {
                    step = Some((item, down));
                    ui.close();
                }
            }
            if !folders.is_empty() || folder.is_some() {
                ui.menu_button("Move to folder", |ui| {
                    for (id, name) in &folders {
                        if folder != Some(*id) && ui.button(name).clicked() {
                            into = Some((item, Some(*id)));
                            ui.close();
                        }
                    }
                    if folder.is_some() {
                        ui.separator();
                        if ui.button("Out of the folder").clicked() {
                            into = Some((item, None));
                            ui.close();
                        }
                    }
                });
            }
            ui.separator();
            if ui
                .add_enabled(
                    ed.project.trial.is_none(),
                    egui::Button::new("Play from here in CS2"),
                )
                .on_hover_text("Play this shot and the ones after it in CS2; opens CS2 if it isn't")
                .on_disabled_hover_text("Assign the preview or keep the original first.")
                .clicked()
            {
                play_from = Some(item);
                ui.close();
            }
            if let Item::Path(i) = item {
                ui.separator();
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
            }
        });
    }
    if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
        // Escape puts the row back.
        dragging = None;
        ui.data_mut(|d| d.remove::<Dragged>(drag_id));
    }
    let list = ui.clip_rect();
    if let Some(what) = dragging
        && let Some(pos) = ui.ctx().pointer_latest_pos()
    {
        ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
        let name = match what {
            Dragged::Item(Item::Path(i)) => ed.doc.paths.get(i).map(|p| &p.name),
            Dragged::Item(Item::Shot(i)) => ed.doc.shots.get(i).map(|s| &s.name),
            Dragged::Folder(id) => ed.doc.folder(id).map(|f| &f.name),
        };
        if let Some(name) = name {
            drag_label(ui, pos, name);
        }
        // Held at an edge, the list scrolls on.
        let past = (list.top() + DRAG_EDGE - pos.y).max(0.0)
            - (pos.y - list.bottom() + DRAG_EDGE).max(0.0);
        if past != 0.0 && !dropped {
            let step = (past * 0.4).clamp(-12.0, 12.0);
            ui.scroll_with_delta_animation(vec2(0.0, step), egui::style::ScrollAnimation::none());
        }
    }
    // Let go over the picture or another panel, the row stays where it was.
    if let Some(what) = dragging
        && let Some(pos) = ui.ctx().pointer_latest_pos()
        && list.x_range().expand(DRAG_EDGE).contains(pos.x)
        && let Some(drop) = drop_at(
            &ed.doc,
            &drawn,
            pos.y.clamp(list.top(), list.bottom()),
            what,
        )
    {
        let x = drawn[0].0.x_range();
        let paint = ui.painter();
        match drop.into {
            Some(r) => {
                paint.rect_stroke(r, 5.0, Stroke::new(2.0, accent), egui::StrokeKind::Inside);
            }
            None => {
                let left = x.min + if drop.indent { INDENT } else { 0.0 };
                paint.hline(left..=x.max, drop.y, Stroke::new(2.0, accent));
            }
        }
        if dropped {
            match what {
                Dragged::Item(item) => {
                    ed.doc.move_item(item, drop.slot);
                }
                Dragged::Folder(id) => {
                    ed.doc.move_folder(id, drop.slot.index);
                }
            }
        }
    }
    if dropped || (ui.ctx().dragged_id().is_none() && dragging.is_some()) {
        ui.data_mut(|d| d.remove::<Dragged>(drag_id));
    }
    match folder_act {
        Some(FolderAct::Toggle(id)) => {
            if !ed.project.collapsed.remove(&id) {
                ed.project.collapsed.insert(id);
            }
        }
        Some(FolderAct::Rename(id, name)) => {
            ed.doc.rename_folder(id, &name);
        }
        Some(FolderAct::Delete(id)) => {
            ed.doc.delete_folder(id);
            ed.project.collapsed.remove(&id);
        }
        _ => {}
    }
    ui.data_mut(|d| match renaming {
        Some(r) => {
            d.insert_temp(rename_id, r);
        }
        None => {
            d.remove::<(u32, String)>(rename_id);
        }
    });
    if let Some((item, folder)) = into {
        let slot = match folder {
            Some(f) => Slot {
                folder: Some(f),
                index: ed.doc.folder(f).map_or(0, |f| f.items.len()),
            },
            // Out of its folder: right after it.
            None => {
                let f = ed
                    .doc
                    .id_of(item)
                    .and_then(|id| ed.doc.slot_of(id))
                    .and_then(|s| s.folder);
                Slot {
                    folder: None,
                    index: f.map_or(ed.doc.list.len(), |f| top_index(&ed.doc, f) + 1),
                }
            }
        };
        ed.doc.move_item(item, slot);
    }
    if let Some((item, down)) = step {
        ed.doc.move_step(item, down);
    }
    if let Some(item) = play_from {
        let id = match item {
            Item::Path(i) => Id::Path(ed.doc.paths[i].id),
            Item::Shot(i) => Id::Shot(ed.doc.shots[i].id),
        };
        ed.sequence.ask = Some(Want::PlayList(ed.sequence.source(), Some(id)));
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
    fn play_list_follows_the_list_order_not_time() {
        // In a gap, the first listed take that starts after the playhead.
        let r = review(Shot(1), 0.);
        assert_eq!((r.at, r.tick), (0, Tick::new(10.)));
        // Takes are played in list order, whatever their ticks: a later take
        // listed first plays first, then the clock jumps back.
        let mut r = review(Shot(1), 31.);
        assert_eq!((r.at, r.tick), (2, Tick::new(31.)));
        assert!(!r.step(Tick::new(40.)));
        let mut doc = Document::default();
        for t in [10, 30] {
            doc.shots.push(PovShot::new(
                "take",
                1,
                Tick::from_int(t),
                Tick::from_int(t + 5),
            ));
        }
        doc.tidy(None);
        assert!(doc.move_step(Shot(1), false));
        assert_eq!(ordered(&doc), [Shot(1), Shot(0)]);
        let mut sel = Selection::default();
        sel.select_shot(1);
        assert_eq!(neighbours(&doc, &sel), Some((None, Some(Shot(0)))));
        r = Review::start(
            &doc,
            ordered(&doc)
                .into_iter()
                .map(|item| Take {
                    item,
                    start: doc.range(item).unwrap().0,
                    end: doc.range(item).unwrap().1,
                    player: Some(0),
                })
                .collect(),
            Shot(1),
            Tick::new(0.),
        )
        .unwrap();
        assert_eq!(r.tick, Tick::new(30.));
        assert!(r.step(Tick::new(35.5)));
        assert_eq!((r.at, r.tick), (1, Tick::new(10.5)));
    }

    #[test]
    fn review_stops_on_workspace_switch_and_does_not_stop_free_playback() {
        let mut s = Sequence {
            review: Some(review(Path(1), 14.)),
            ..default()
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
        // A file before version 5 has no list: tidying fills it in start
        // order, empty paths last.
        doc.tidy(None);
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

    /// The amber dots and green triangles the list draws, by height, and the
    /// numbers in front of the rows.
    #[derive(Default)]
    struct Drawn {
        dots: Vec<egui::Pos2>,
        triangles: Vec<egui::Pos2>,
        texts: Vec<(String, Rect)>,
    }

    impl Drawn {
        fn add(&mut self, s: &egui::Shape) {
            match s {
                egui::Shape::Circle(c) if c.fill == theme::WARN => self.dots.push(c.center),
                egui::Shape::Path(p) if p.fill == theme::OK && p.points.len() == 3 => {
                    self.triangles.push(p.points[0]);
                }
                egui::Shape::Text(t) => {
                    let place = t.galley.rect.translate(t.pos.to_vec2());
                    self.texts.push((t.galley.text().to_owned(), place));
                }
                egui::Shape::Vec(v) => v.iter().for_each(|s| self.add(s)),
                _ => {}
            }
        }

        fn row(&self, name: &str) -> Rect {
            let found = self.texts.iter().find(|(t, _)| t.trim() == name);
            found.unwrap_or_else(|| panic!("no row {name:?}")).1
        }
    }

    /// Two paths and a shot in a world with the editor resources.
    fn editor_world() -> World {
        let mut doc = Document::default();
        for name in ["Smoke flank", "Long"] {
            let mut path = CameraPath::new(name);
            for t in [10, 90] {
                let at = Tick::from_int(t);
                path.insert(CameraKey::from_euler(at, [0.; 3], Default::default(), 90.0));
            }
            doc.paths.push(path);
        }
        let (a, b) = (Tick::from_int(100), Tick::from_int(200));
        doc.shots.push(PovShot::new("Entry", 1, a, b));
        doc.tidy(None);
        let mut world = World::new();
        world.insert_resource(doc);
        world.insert_resource(crate::key_preview::KeyPreview::for_tests());
        world.insert_resource(crate::wall_check::WallCheck::new(true));
        world.init_resource::<History>();
        world.init_resource::<Selection>();
        world.init_resource::<ProjectState>();
        world.init_resource::<PathView>();
        world.init_resource::<PathPreview>();
        world.init_resource::<crate::editor::CurveHover>();
        world.init_resource::<angles::Angles>();
        world.init_resource::<Sequence>();
        world.init_resource::<crate::editor::Clipboard>();
        world.init_resource::<crate::impact::Impacts>();
        world
    }

    fn drawn(width: f32, cs2: &Cs2View) -> Drawn {
        use bevy::ecs::system::RunSystemOnce;
        let mut world = editor_world();
        let cs2 = cs2.clone();
        let list = move |mut ed: Editor| {
            let ctx = egui::Context::default();
            let mut drawn = Drawn::default();
            // The first passes only measure.
            for _ in 0..3 {
                let input = egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(width, 400.0))),
                    ..Default::default()
                };
                let mut out = ctx.run_ui(input, |ui| {
                    let (mut playback, keys) = (Playback::default(), Bindings::default());
                    show(ui, None, &mut playback, &keys, &cs2, &mut ed);
                });
                out.textures_delta.clear();
                drawn = Drawn::default();
                out.shapes.iter().for_each(|s| drawn.add(&s.shape));
            }
            drawn
        };
        world.run_system_once(list).unwrap()
    }

    #[test]
    fn shot_tools_and_transport_fit_short_windows_with_a_tall_saved_timeline() {
        use bevy::ecs::system::RunSystemOnce;
        use sightline_demo::{DemoInfo, Player, PlayerSample, Team};
        let mut world = editor_world();
        world.init_resource::<Messages<Invoke>>();
        world.init_resource::<Messages<AppCommand>>();
        let draw = |mut ed: Editor,
                    mut invoke: MessageWriter<Invoke>,
                    mut commands: MessageWriter<AppCommand>| {
            let player = Player {
                name: "A".into(),
                steamid: Some(1),
                crosshair: None,
            };
            let sample = PlayerSample {
                player: 0,
                team: Team::T,
                alive: true,
                pos: [0.; 3],
                pitch: 0.,
                yaw: 0.,
                body_yaw: 0.,
                agent: sightline_demo::NO_AGENT,
                weapon: sightline_demo::weapon::NO_WEAPON,
                crouched: false,
                airborne: false,
                eye_height: sightline_demo::STANDING_EYE,
            };
            let tl = Timeline::new(
                DemoInfo::default(),
                vec![player],
                (0..=300).map(|t| (t, sample)).collect(),
                vec![],
                vec![],
                vec![],
            );
            let cfg = AppConfig(Default::default());
            ed.sel.select_shot(0);
            let mut playback = Playback {
                tick: Tick::from_int(150),
                ..Default::default()
            };
            for (width, height, trial) in [
                (1280., 720., false),
                (1280., 540., true),
                (1024., 560., false),
            ] {
                let screen = Rect::from_min_size(egui::Pos2::ZERO, vec2(width, height));
                let ctx = egui::Context::default();
                theme::apply(&ctx);
                let mut view = crate::timeline::TimelineView::default();
                ed.project.trial = trial.then(|| {
                    editor::CameraTrial::new(0, &ed.doc.shots[0], Some(FollowCamera::default()))
                });
                let mut drawn = Drawn::default();
                let mut viewport = Rect::NOTHING;
                for _ in 0..3 {
                    let input = egui::RawInput {
                        screen_rect: Some(screen),
                        ..Default::default()
                    };
                    let mut out = ctx.run_ui(input, |ui| {
                        // Reserve the menu and file toolbar above the real shot controls.
                        ui.add_space(70.);
                        egui::Panel::top("tools").show(ui, |ui| {
                            shot_tools::tools(
                                ui,
                                &mut ed,
                                Some(&tl),
                                &mut playback,
                                &mut false,
                                &mut LeftTab::Shots,
                            );
                        });
                        egui::Panel::bottom("status").show(ui, |ui| {
                            ui.horizontal(|ui| {
                                status_chips(
                                    ui,
                                    Some(&tl),
                                    (&DemoStatus::default(), &PlayerModels::default()),
                                    (
                                        &MapStatus::default(),
                                        &mut SceneView::default(),
                                        &MapTextures::default(),
                                    ),
                                    &cfg,
                                    &mut MapImport::default(),
                                    &DemoScan::default(),
                                    &mut Windows::default(),
                                );
                            });
                        });
                        egui::Panel::bottom("destination").show(ui, |ui| {
                            shot_tools::destination(ui, &cfg, &ed.doc, &mut commands)
                        });
                        let h = timeline_height(Some(650.), height, ui.available_height(), false)
                            .unwrap();
                        egui::Panel::bottom("timeline")
                            .exact_size(h)
                            .show(ui, |ui| {
                                crate::timeline::timeline_panel(
                                    ui,
                                    Some(&tl),
                                    &mut playback,
                                    &Bindings::default(),
                                    &mut invoke,
                                    &mut ed,
                                    &FlyCam::default(),
                                    &mut view,
                                    true,
                                );
                            });
                        viewport = ui.available_rect_before_wrap();
                    });
                    out.textures_delta.clear();
                    drawn = Drawn::default();
                    out.shapes.iter().for_each(|s| drawn.add(&s.shape));
                }
                let tools = drawn.row(if trial {
                    "Save as another shot"
                } else {
                    "Set Out"
                });
                let key = drawn.row("Add key");
                let fit = drawn.row("Fit");
                let destination = drawn.row("Shared output");
                assert!(viewport.height() >= 175., "{screen:?} {viewport:?}");
                assert!(
                    tools.bottom() < key.top()
                        && key.bottom() < fit.top()
                        && fit.bottom() < destination.top()
                );
                let map = drawn.row("Map");
                assert!(destination.bottom() < map.top());
                for r in [tools, key, fit, destination, map, drawn.row("HLAE")] {
                    assert!(screen.contains_rect(r), "{r:?} outside {screen:?}");
                }
            }
        };
        world.run_system_once(draw).unwrap();
    }

    #[test]
    fn rows_show_what_cs2_plays_and_what_it_does_not_have() {
        use crate::preview::Mark;
        let none = drawn(300.0, &Cs2View::default());
        assert!(none.dots.is_empty() && none.triangles.is_empty());

        let mut cs2 = Cs2View {
            showing: Some(Id::Path(1)),
            ..Cs2View::default()
        };
        cs2.marks.insert(Id::Path(2), Mark::Changed);
        cs2.marks.insert(Id::Shot(1), Mark::New);
        for width in [300.0, 200.0] {
            let seen = drawn(width, &cs2);
            let level = |a: f32, b: f32| (a - b).abs() < 8.0;
            let [playing] = seen.triangles[..] else {
                panic!("{:?}", seen.triangles);
            };
            assert!(level(playing.y, seen.row("Smoke flank").center().y));
            assert_eq!(seen.dots.len(), 2);
            for (dot, name) in seen.dots.iter().zip(["Long", "Entry"]) {
                let name = seen.row(name);
                assert!(level(dot.y, name.center().y));
                // Beside the name, never on it, and inside the row.
                assert!(name.right() < dot.x - 3.0 && dot.x < width);
            }
        }

        // The one that plays can be marked too.
        cs2.marks.insert(Id::Path(1), Mark::Changed);
        let seen = drawn(300.0, &cs2);
        assert_eq!((seen.dots.len(), seen.triangles.len()), (3, 1));
    }

    /// Rows are dragged by any part of them, with the real pointer events.
    #[test]
    fn a_row_dragged_by_its_name_goes_into_and_out_of_a_folder() {
        use bevy::ecs::system::RunSystemOnce;
        let mut world = editor_world();
        let run = |mut ed: Editor| {
            let folder = ed.doc.new_folder(None);
            ed.doc.rename_folder(folder, "Round 3");
            let ctx = egui::Context::default();
            let pass = |ed: &mut Editor, events: Vec<egui::Event>| {
                let input = egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(900.0, 500.0))),
                    events,
                    ..Default::default()
                };
                let mut out = ctx.run_ui(input, |ui| {
                    egui::Panel::left("list").exact_size(300.0).show(ui, |ui| {
                        egui::ScrollArea::vertical()
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                let (mut playback, keys) =
                                    (Playback::default(), Bindings::default());
                                show(ui, None, &mut playback, &keys, &Cs2View::default(), ed);
                            });
                    });
                });
                out.textures_delta.clear();
                let mut drawn = Drawn::default();
                out.shapes.iter().for_each(|s| drawn.add(&s.shape));
                drawn
            };
            let button = |pos, pressed| egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            let drag = |ed: &mut Editor, from: egui::Pos2, to: egui::Pos2, esc: bool| {
                pass(ed, vec![egui::Event::PointerMoved(from)]);
                pass(ed, vec![button(from, true)]);
                for k in 1..=4 {
                    let at = from + (to - from) * (k as f32 / 4.0);
                    pass(ed, vec![egui::Event::PointerMoved(at)]);
                }
                if esc {
                    let key = egui::Key::Escape;
                    pass(
                        ed,
                        vec![egui::Event::Key {
                            key,
                            physical_key: None,
                            pressed: true,
                            repeat: false,
                            modifiers: egui::Modifiers::NONE,
                        }],
                    );
                }
                pass(ed, vec![button(to, false)]);
                pass(ed, vec![]);
            };
            let at = |ed: &mut Editor, name: &str| {
                pass(ed, vec![]);
                pass(ed, vec![]).row(name).center()
            };
            let path = ed.doc.id_of(Path(0)).unwrap();
            let shot = ed.doc.id_of(Shot(0)).unwrap();
            let items = |ed: &Editor| ed.doc.folder(folder).unwrap().items.clone();

            // A click still only selects.
            let entry = at(&mut ed, "Entry");
            let before = ed.doc.list.clone();
            drag(&mut ed, entry, entry, false);
            assert_eq!(ed.sel.shot, Some(0));
            assert_eq!(ed.doc.list, before);

            // Let go over the picture, or after Escape: nothing moves.
            let onto = at(&mut ed, "Round 3");
            drag(&mut ed, entry, egui::pos2(700.0, onto.y), false);
            drag(&mut ed, entry, onto, true);
            assert_eq!(ed.doc.list, before);

            // A shot and a path, by their names, onto the folder's name.
            drag(&mut ed, entry, onto, false);
            assert_eq!(items(&ed), [shot]);
            let (from, onto) = (at(&mut ed, "Smoke flank"), at(&mut ed, "Round 3"));
            drag(&mut ed, from, onto, false);
            assert_eq!(items(&ed), [shot, path]);
            // The drag neither selected the path nor folded the folder.
            assert_eq!(ed.sel.shot, Some(0));
            assert!(ed.project.collapsed.is_empty());

            // The lower half of the folder's last row is still the folder.
            let (from, last) = (at(&mut ed, "Entry"), at(&mut ed, "Smoke flank"));
            drag(&mut ed, from, last + vec2(0.0, 25.0), false);
            assert_eq!(items(&ed), [path, shot]);

            // Below the whole list: out of the folder, at the end.
            let from = at(&mut ed, "Entry");
            drag(&mut ed, from, egui::pos2(from.x, 440.0), false);
            assert_eq!(items(&ed), [path]);
            assert_eq!(ed.doc.slot_of(shot).unwrap().folder, None);
            assert_eq!(ed.doc.ordered().last(), Some(&Shot(0)));

            // A folder moves by its name too.
            let (from, top) = (at(&mut ed, "Round 3"), at(&mut ed, "Long"));
            drag(&mut ed, from, top - vec2(0.0, 12.0), false);
            assert!(matches!(&ed.doc.list[0], ListRow::Folder(f) if f.id == folder));
        };
        world.run_system_once(run).unwrap();
    }
}
