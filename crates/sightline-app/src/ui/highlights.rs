//! The left panel's Highlights tab: the moments `sightline_demo::highlights`
//! finds, ranked, to jump to or turn into a shot or a path in one click.
//!
//! The list is found once per demo load (the first time the tab is drawn)
//! and kept; the filters and the sort only change what is shown of it.
//! Shots and paths are made by `editor` (`shot_of_moment`, `follow_of_moment`,
//! `path_of_moment`) and by `impact`, each one change to the document and so
//! one undo step.

use bevy_egui::egui;
use egui::Color32;
use sightline_core::Tick;
use sightline_demo::Timeline;
use sightline_demo::highlights::{self, Moment, Tag};
use sightline_demo::impact::suggest;

use super::{Editor, fmt_time, list_row, runs, section};
use crate::editor;
use crate::playback::{Playback, round_live_start};
use crate::theme;
use crate::widgets;

/// How the list is ordered.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Sort {
    /// Best first (the finder's own order).
    #[default]
    Score,
    /// Earliest in the demo first.
    Time,
}

/// What a click on a row's buttons or menu asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Do {
    /// Jump to the moment's first tick.
    Start,
    /// Jump to its first kill.
    FirstKill,
    Pov,
    Follow,
    Impact,
    Path,
}

/// The tab's state: the moments found for the loaded demo, the filters and
/// the sort.
#[derive(Default)]
pub struct HighlightsTab {
    /// The finder's result for the loaded demo, `None` until needed.
    /// Shared, so a frame takes a handle, not a copy of the list.
    found: Option<std::sync::Arc<[Moment]>>,
    /// Kinds to show; empty shows every kind.
    kinds: Vec<Tag>,
    /// Only this player's moments.
    player: Option<u16>,
    sort: Sort,
    /// The row last clicked: its player and first kill.
    picked: Option<(u16, usize)>,
}

impl HighlightsTab {
    /// Forget the moments (a demo loaded) and the filters that named its
    /// players.
    pub fn clear(&mut self) {
        *self = Self::default();
    }

    /// The moments found, finding them first if need be.
    fn moments(&mut self, tl: &Timeline) -> std::sync::Arc<[Moment]> {
        self.found
            .get_or_insert_with(|| highlights::find(tl).into())
            .clone()
    }

    /// Whether `m` passes the kind and player filters.
    fn shows(&self, m: &Moment) -> bool {
        (self.kinds.is_empty() || m.tags.iter().any(|t| self.kinds.contains(t)))
            && self.player.is_none_or(|p| p == m.player)
    }
}

/// The tab.
pub fn tab(
    ui: &mut egui::Ui,
    tl: &Timeline,
    playback: &mut Playback,
    ed: &mut Editor,
    st: &mut HighlightsTab,
) {
    let all = st.moments(tl);
    section(ui, "HIGHLIGHTS", &all.len().to_string());
    if tl.kills.is_empty() {
        ui.weak(super::NO_KILLS);
        return;
    }
    if all.is_empty() {
        ui.weak("No highlights in this demo: no round has a multi-kill, clutch or special kill.");
        return;
    }
    let names = ed.doc.names.clone();
    filters(ui, tl, &all, st, &names);

    let mut shown: Vec<&Moment> = all.iter().filter(|m| st.shows(m)).collect();
    if st.sort == Sort::Time {
        shown.sort_by_key(|m| (m.start, m.player));
    }
    if shown.is_empty() {
        ui.weak("Nothing matches these filters.");
        return;
    }
    let mut chosen = None;
    for m in shown {
        if let Some(what) = row(
            ui,
            tl,
            m,
            st.picked == Some((m.player, m.first_kill())),
            &names,
        ) {
            chosen = Some((m, what));
        }
    }
    if let Some((m, what)) = chosen {
        st.picked = Some((m.player, m.first_kill()));
        apply(tl, playback, ed, m, what);
    }
}

/// Kind chips, the player picker and the sort.
fn filters(
    ui: &mut egui::Ui,
    tl: &Timeline,
    all: &[Moment],
    st: &mut HighlightsTab,
    names: &sightline_core::names::PlayerNames,
) {
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = egui::vec2(4.0, 4.0);
        if ui
            .selectable_label(st.kinds.is_empty(), "All")
            .on_hover_text("Show every kind of moment")
            .clicked()
        {
            st.kinds.clear();
        }
        for tag in Tag::ALL {
            let n = all.iter().filter(|m| m.has(tag)).count();
            if n == 0 {
                continue;
            }
            let on = st.kinds.contains(&tag);
            if ui
                .selectable_label(on, format!("{} {n}", tag.label()))
                .on_hover_text(tag_help(tag))
                .clicked()
            {
                if on {
                    st.kinds.retain(|&t| t != tag);
                } else {
                    st.kinds.push(tag);
                }
            }
        }
    });
    ui.add_space(2.0);
    let mut players: Vec<(u16, String, Color32)> = Vec::new();
    for m in all {
        if players.iter().all(|p| p.0 != m.player)
            && tl.players.get(usize::from(m.player)).is_some()
        {
            let name = crate::names::editor_name(&tl.players, Some(m.player), names);
            players.push((m.player, name, theme::team_egui(m.team)));
        }
    }
    players.sort_by(|a, b| a.1.cmp(&b.1));
    let label = st
        .player
        .and_then(|i| players.iter().find(|p| p.0 == i))
        .map_or("Everyone", |p| p.1.as_str());
    ui.horizontal(|ui| {
        egui::ComboBox::from_id_salt("highlights-player")
            .selected_text(label)
            .width(ui.available_width() * 0.55)
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut st.player, None, "Everyone");
                for (i, name, colour) in &players {
                    ui.selectable_value(
                        &mut st.player,
                        Some(*i),
                        egui::RichText::new(name.as_str()).color(*colour),
                    );
                }
            })
            .response
            .on_hover_text("Only this player's moments");
    });
    widgets::segmented(
        ui,
        &mut st.sort,
        &[
            (Sort::Score, "Best first", "Strongest moments at the top"),
            (Sort::Time, "In order", "Earliest in the demo at the top"),
        ],
    );
    ui.add_space(2.0);
    ui.separator();
}

/// What each kind of moment means, for the chips' tooltips.
fn tag_help(tag: Tag) -> &'static str {
    match tag {
        Tag::Ace => "One player killed all five enemies in a round",
        Tag::FourK => "Four kills by one player in a round",
        Tag::ThreeK => "Three kills by one player in a round",
        Tag::Clutch => "The last player alive against two or more, and the round was won",
        Tag::Collateral => "Two kills on the same tick",
        Tag::Quick => "Two or more kills within 3 seconds",
        Tag::Jump => "A kill made while off the ground",
        Tag::Knife => "A kill with a knife",
        Tag::Zeus => "A kill with the Zeus",
    }
}

/// One moment: its row and, under it, the three buttons. Returns what was
/// asked for (a click on the row, a button or a menu entry).
fn row(
    ui: &mut egui::Ui,
    tl: &Timeline,
    m: &Moment,
    picked: bool,
    names: &sightline_core::names::PlayerNames,
) -> Option<Do> {
    let mut what = None;
    ui.push_id((m.player, m.first_kill()), |ui| {
        let text = ui.visuals().text_color();
        let muted = theme::egui_rgb(theme::MUTED);
        let head = if m.headline() <= Tag::Clutch {
            theme::egui_rgb(theme::ACCENT)
        } else {
            text
        };
        let name = if tl.players.get(usize::from(m.player)).is_some() {
            crate::names::editor_name(&tl.players, Some(m.player), names)
        } else {
            "?".to_owned()
        };
        let extra: String = m.tags[1..]
            .iter()
            .map(|t| format!(" +{}", t.label()))
            .collect();
        let head_label = match m.clutch_vs {
            Some(n) if m.headline() == Tag::Clutch => format!("1v{n} clutch"),
            _ => m.headline().label().to_owned(),
        };
        let job = runs(
            ui,
            &[
                (head_label.as_str(), head),
                ("  ", text),
                (name.as_str(), theme::team_egui(m.team)),
                (extra.as_str(), muted),
            ],
        );
        let round = tl.rounds.iter().find(|r| r.num == m.round);
        let at = round.map_or_else(
            || format!("tick {}", m.start),
            |r| {
                let secs = tl
                    .tick_rate()
                    .seconds(Tick(f64::from(m.start) - round_live_start(r).0));
                format!("R{} {}", m.round, fmt_time(secs.max(0.0)))
            },
        );
        let r = list_row(ui, picked, Some(theme::team_egui(m.team)), job, &at)
            .on_hover_text(hover(tl, m));
        if r.clicked() {
            what = Some(Do::Start);
        }
        r.context_menu(|ui| {
            for (d, label) in [
                (Do::Start, "Go to start"),
                (Do::FirstKill, "Go to first kill"),
            ] {
                if ui.button(label).clicked() {
                    what = Some(d);
                    ui.close();
                }
            }
            ui.separator();
            for (d, label) in [
                (Do::Pov, "POV shot"),
                (Do::Follow, "Follow shot"),
                (Do::Impact, "Impact shot"),
                (Do::Path, "New path here"),
            ] {
                let why = why_not(tl, m, d);
                let b = ui.add_enabled(why.is_none(), egui::Button::new(label));
                let b = match why {
                    Some(w) => b.on_disabled_hover_text(w),
                    None => b.on_hover_text(help(d)),
                };
                if b.clicked() {
                    what = Some(d);
                    ui.close();
                }
            }
        });
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            ui.add_space(6.0);
            for (d, label) in [
                (Do::Pov, "POV shot"),
                (Do::Follow, "Follow shot"),
                (Do::Impact, "Impact shot"),
                (Do::Path, "New path here"),
            ] {
                let why = why_not(tl, m, d);
                let b = ui.add_enabled(why.is_none(), egui::Button::new(label).small());
                let b = match why {
                    Some(w) => b.on_disabled_hover_text(w),
                    None => b.on_hover_text(help(d)),
                };
                if b.clicked() {
                    what = Some(d);
                }
            }
        });
        ui.add_space(2.0);
    });
    what
}

/// Why a button can't be used on `m`, if it can't.
fn why_not(tl: &Timeline, m: &Moment, d: Do) -> Option<&'static str> {
    if d == Do::Impact {
        return suggest(tl, m)
            .is_none()
            .then_some("Only grenades, fire or the bomb killed here: no shot to look along.");
    }
    let bot = tl
        .players
        .get(usize::from(m.player))
        .is_none_or(|p| p.steamid.is_none());
    (bot && matches!(d, Do::Pov | Do::Follow))
        .then_some("Bots can't be a POV shot: CS2 locks the view by SteamID.")
}

fn help(d: Do) -> String {
    match d {
        Do::Pov => "A shot through the player's eyes over the whole moment".into(),
        Do::Follow => "A third-person shot over the player's shoulder over the whole moment".into(),
        Do::Impact => format!("For the moment's best kill. {}", crate::impact::HELP),
        Do::Path => "A new camera path with its first key at the moment's start, at the \
                     player's eyes; fly the camera to add the rest"
            .into(),
        Do::Start | Do::FirstKill => String::new(),
    }
}

/// A row's tooltip: what it is and when.
fn hover(tl: &Timeline, m: &Moment) -> String {
    let kills = if m.kills.len() == 1 {
        "1 kill".to_owned()
    } else {
        format!("{} kills", m.kills.len())
    };
    let tags = m
        .tags
        .iter()
        .map(|t| t.label())
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "{tags}: {kills} in round {}, ticks {} to {} ({:.1} s). Click to jump to the start; \
         right-click for more.",
        m.round,
        m.start,
        m.end,
        tl.tick_rate()
            .seconds(Tick(f64::from(m.end) - f64::from(m.start)))
    )
}

/// Do what a row asked.
fn apply(tl: &Timeline, playback: &mut Playback, ed: &mut Editor, m: &Moment, what: Do) {
    match what {
        Do::Start => {
            playback.playing = false;
            playback.tick = sightline_core::Tick::from_int(m.start);
        }
        Do::FirstKill => {
            if let Some(k) = tl.kills.get(m.first_kill()) {
                playback.playing = false;
                playback.tick = sightline_core::Tick::from_int(k.tick);
            }
        }
        Do::Pov | Do::Follow => {
            let add = if what == Do::Follow {
                editor::follow_of_moment
            } else {
                editor::shot_of_moment
            };
            match add(&mut ed.doc, &mut ed.sel, tl, m) {
                Ok(i) => {
                    playback.playing = false;
                    playback.tick = ed.doc.shots[i].start;
                }
                Err(e) => ed.project.error(e),
            }
        }
        Do::Impact => {
            if let Some(k) = suggest(tl, m) {
                ed.impacts.ask(k);
            }
        }
        Do::Path => match editor::path_of_moment(&mut ed.doc, &mut ed.sel, tl, m) {
            Ok(()) => {
                playback.playing = false;
                playback.tick = sightline_core::Tick::from_int(m.start);
            }
            Err(e) => ed.project.error(e),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sightline_demo::Team;

    fn moment(player: u16, tags: &[Tag]) -> Moment {
        Moment {
            player,
            team: Team::T,
            round: 1,
            kills: vec![0],
            tags: tags.to_vec(),
            clutch_vs: None,
            start: 0,
            end: 10,
            score: 0,
        }
    }

    #[test]
    fn a_moment_over_every_tick_describes_its_length() {
        let m = Moment {
            start: i32::MIN,
            end: i32::MAX,
            ..moment(0, &[Tag::Ace])
        };
        let text = hover(&Timeline::default(), &m);
        assert!(text.contains(&i32::MAX.to_string()), "{text}");
    }

    #[test]
    fn filters_pass_a_moment_with_any_chosen_kind_and_the_chosen_player() {
        let mut st = HighlightsTab::default();
        let ace = moment(0, &[Tag::Ace, Tag::Quick]);
        let jump = moment(1, &[Tag::Jump]);
        assert!(st.shows(&ace) && st.shows(&jump), "no filter shows all");
        st.kinds = vec![Tag::Quick, Tag::Knife];
        assert!(st.shows(&ace), "any of its tags counts, not the headline");
        assert!(!st.shows(&jump));
        st.player = Some(1);
        assert!(!st.shows(&ace), "wrong player");
        st.kinds.clear();
        assert!(st.shows(&jump) && !st.shows(&ace));
    }

    #[test]
    fn a_new_demo_forgets_the_list_and_the_filters() {
        let mut st = HighlightsTab {
            found: Some(vec![moment(0, &[Tag::Ace])].into()),
            kinds: vec![Tag::Ace],
            player: Some(3),
            sort: Sort::Time,
            picked: Some((0, 0)),
        };
        st.clear();
        assert!(st.found.is_none() && st.kinds.is_empty() && st.player.is_none());
        assert_eq!((st.sort, st.picked), (Sort::Score, None));
    }
}
