//! Finding a play for an add-on (research §28): the Highlights tab's moments
//! (`sightline_demo::highlights`) filtered by who, when and with what, plus
//! the single kills that belong to none. Returns candidates, best first;
//! when nothing says which one is meant it says so rather than picking.

use sightline_demo::highlights::{Moment, Tag};
use sightline_demo::weapon::{KNIFE, WEAPONS};
use sightline_demo::{KillEvent, Timeline};
use sightline_remote::{
    ImpactHint, KillInfo, MAX_MOMENTS, MomentInfo, MomentKind, MomentSearch, Moments, Refusal,
    RefusalKind as K,
};

use super::dispatch::{Ctx, bad, player_index, refuse, round_number, team};
use super::text::clean_name;

/// Moments returned unless asked otherwise.
pub const DEFAULT_LIMIT: u32 = 10;

/// What people call a weapon, and the names the demo has for it.
const ALIASES: &[(&str, &[&str])] = &[
    ("ak", &["ak47"]),
    ("m4", &["m4a1", "m4a1silencer"]),
    ("m4a4", &["m4a1"]),
    // The demo's "m4a1" is the M4A4, but people say it for the M4A1-S.
    ("m4a1", &["m4a1", "m4a1silencer"]),
    ("m4a1s", &["m4a1silencer"]),
    ("scout", &["ssg08"]),
    ("ssg", &["ssg08"]),
    ("galil", &["galilar"]),
    ("sg", &["sg556"]),
    ("sg553", &["sg556"]),
    ("deserteagle", &["deagle"]),
    ("r8", &["revolver"]),
    ("usp", &["uspsilencer"]),
    ("usps", &["uspsilencer"]),
    ("glock18", &["glock"]),
    ("p2000", &["hkp2000"]),
    ("dualberettas", &["elite"]),
    ("dualies", &["elite"]),
    ("berettas", &["elite"]),
    ("57", &["fiveseven"]),
    ("cz", &["cz75a"]),
    ("cz75", &["cz75a"]),
    ("tec", &["tec9"]),
    ("zeus", &["taser"]),
    ("mac", &["mac10"]),
    ("ump", &["ump45"]),
    ("mp5", &["mp5sd"]),
    ("ppbizon", &["bizon"]),
    ("xm", &["xm1014"]),
    ("auto", &["scar20", "g3sg1"]),
    ("autosniper", &["scar20", "g3sg1"]),
    ("sniper", &["awp", "ssg08", "scar20", "g3sg1"]),
    ("he", &["hegrenade"]),
    ("grenade", &["hegrenade"]),
    ("fire", &["inferno", "molotov", "incendiary"]),
    ("molotov", &["inferno", "molotov", "incendiary"]),
    ("molly", &["inferno", "molotov", "incendiary"]),
];

/// A weapon's name as it is compared: letters and digits only, lower case,
/// every knife the same.
fn plain(name: &str) -> String {
    let s: String = name
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_lowercase())
        .collect();
    let s = s.strip_prefix("weapon").map_or(s.clone(), str::to_owned);
    if s.contains("knife") || s.contains("bayonet") {
        KNIFE.to_owned()
    } else {
        s
    }
}

/// The demo's names for what was asked, plainly written.
fn wanted(query: &str) -> Vec<String> {
    let q = plain(query);
    match ALIASES.iter().find(|(name, _)| *name == q) {
        Some((_, names)) => names.iter().map(|n| (*n).to_owned()).collect(),
        None => vec![q],
    }
}

/// A kill's weapon as a reply says it: a name Sightline knows, else cleaned.
pub fn weapon_out(name: &str) -> String {
    let p = plain(name);
    WEAPONS
        .iter()
        .find(|w| plain(w) == p)
        .map_or_else(|| clean_name(name), |w| (*w).to_owned())
}

fn kind(t: Tag) -> MomentKind {
    match t {
        Tag::Ace => MomentKind::Ace,
        Tag::FourK => MomentKind::FourKills,
        Tag::Clutch => MomentKind::Clutch,
        Tag::ThreeK => MomentKind::ThreeKills,
        Tag::Collateral => MomentKind::Collateral,
        Tag::Quick => MomentKind::Quick,
        Tag::Jump => MomentKind::Jump,
        Tag::Knife => MomentKind::Knife,
        Tag::Zeus => MomentKind::Zeus,
    }
}

pub fn kill_info(tl: &Timeline, k: &KillEvent) -> KillInfo {
    KillInfo {
        tick: i64::from(k.tick),
        round: round_number(tl, f64::from(k.tick)),
        attacker: k.attacker,
        victim: k.victim,
        weapon: weapon_out(&k.weapon),
        headshot: k.headshot,
    }
}

/// The filter, resolved.
struct Filter {
    player: Option<u16>,
    round: Option<u32>,
    weapons: Option<Vec<String>>,
    /// Ticks from here to there.
    near: Option<(f64, f64)>,
}

impl Filter {
    fn with(&self, k: &KillEvent) -> bool {
        self.weapons
            .as_ref()
            .is_none_or(|w| w.contains(&plain(&k.weapon)))
    }

    fn time(&self, start: f64, end: f64) -> bool {
        self.near.is_none_or(|(lo, hi)| start <= hi && end >= lo)
    }
}

pub fn search(q: &MomentSearch, cx: &Ctx) -> Result<Moments, Refusal> {
    let tl = cx.demo()?;
    let limit = q.limit.unwrap_or(DEFAULT_LIMIT);
    if !(1..=MAX_MOMENTS).contains(&limit) {
        return bad(
            "limit",
            format!("The limit must be from 1 to {MAX_MOMENTS}."),
        );
    }
    // An empty answer would read as "nobody did that".
    if tl.kills.is_empty() {
        return refuse(
            K::Refused,
            "no_kills",
            "This demo's file has no kills Sightline can read (some older demos don't), so \
             there are no plays to find in it.",
        );
    }
    let player = match (q.player, q.me) {
        (Some(_), true) => return bad("player", "Give player or me, not both."),
        (Some(p), false) => Some(player_index(tl, p)?),
        (None, true) => match (cx.me(), cx.facts.me) {
            (Some(p), _) => Some(p),
            (None, Some(_)) => {
                return refuse(
                    K::NotFound,
                    "no_me",
                    "The player the user marked \"This is me\" isn't in this demo.",
                );
            }
            (None, None) => {
                return refuse(
                    K::NotFound,
                    "no_me",
                    "The user hasn't marked which player they are.",
                );
            }
        },
        (None, false) => None,
    };
    if let Some(r) = q.round
        && !tl.rounds.iter().any(|x| u32::try_from(x.num) == Ok(r))
    {
        return refuse(K::NotFound, "no_round", format!("There is no round {r}."));
    }
    let near = match q.near_seconds {
        None => None,
        Some(s) if s.is_finite() && (0.0..=3600.0).contains(&s) => {
            let (t, d) = (cx.playback.tick.0, tl.tick_rate().ticks_in(s));
            Some((t - d, t + d))
        }
        Some(_) => return bad("near_seconds", "near_seconds must be from 0 to 3600."),
    };
    let f = Filter {
        player,
        round: q.round,
        weapons: q.weapon.as_deref().map(wanted),
        near,
    };
    let all = cx.all_moments();
    // Kills with the weapon asked for, else all of them.
    let hits = |m: &Moment| m.kills.iter().filter(|&&i| f.with(&tl.kills[i])).count();
    let mut found: Vec<(usize, &Moment, usize)> = all
        .iter()
        .enumerate()
        .map(|(n, m)| (n, m, hits(m)))
        .filter(|(_, m, hits)| {
            f.player.is_none_or(|p| p == m.player)
                && f.round.is_none_or(|r| u32::try_from(m.round) == Ok(r))
                && *hits > 0
                && (q.kinds.is_empty() || m.tags.iter().any(|t| q.kinds.contains(&kind(*t))))
                && q.min_kills.is_none_or(|n| m.kills.len() >= n as usize)
                && f.time(f64::from(m.start), f64::from(m.end))
        })
        .collect();
    // `all` is best first already, so only the weapon can change the order.
    if f.weapons.is_some() {
        found.sort_by_key(|(n, _, hits)| (std::cmp::Reverse(*hits), *n));
    }
    let share = cx.grants.names;
    let me = cx.me();
    let ask = ask(&found, f.player.is_none());
    let single_kills = singles(q, &f, all, tl, limit as usize);
    let weapons = match &f.weapons {
        Some(_) if !tl.kills.iter().any(|k| f.with(k)) => {
            let mut used: Vec<String> = tl.kills.iter().map(|k| weapon_out(&k.weapon)).collect();
            used.sort_unstable();
            used.dedup();
            used.truncate(WEAPONS.len());
            used
        }
        _ => Vec::new(),
    };
    Ok(Moments {
        guard: cx.guard(),
        matches: u32::try_from(found.len()).unwrap_or(u32::MAX),
        moments: found
            .iter()
            .take(limit as usize)
            .filter_map(|(n, m, _)| {
                Some(MomentInfo {
                    moment: u32::try_from(*n).ok()?,
                    player: m.player,
                    name: tl
                        .players
                        .get(usize::from(m.player))
                        .filter(|_| share)
                        .map(|p| clean_name(&p.name)),
                    me: me == Some(m.player),
                    team: team(m.team),
                    round: u32::try_from(m.round).unwrap_or_default(),
                    start: i64::from(m.start),
                    end: i64::from(m.end),
                    kinds: m.tags.iter().copied().map(kind).collect(),
                    clutch_against: m.clutch_vs,
                    kills: m
                        .kills
                        .iter()
                        .map(|&i| kill_info(tl, &tl.kills[i]))
                        .collect(),
                    impact: sightline_demo::impact::suggest(tl, m).and_then(|i| {
                        let k = &tl.kills[i];
                        Some(ImpactHint {
                            kill: i64::from(k.tick),
                            victim: k.victim?,
                        })
                    }),
                })
            })
            .collect(),
        single_kills,
        ask,
        weapons,
    })
}

/// Why the user should choose, if the first result isn't plainly the one.
fn ask(found: &[(usize, &Moment, usize)], anyone: bool) -> Option<String> {
    let (first, second) = (found.first()?, found.get(1)?);
    if anyone && found.iter().any(|(_, m, _)| m.player != first.1.player) {
        return Some(
            "Plays by several players fit. Unless the user asked for the whole match's best, \
             ask which player they mean."
                .into(),
        );
    }
    (first.2 == second.2 && first.1.headline() == second.1.headline()).then(|| {
        "The best two are equally good by kills and kind. Show the user both and let them choose."
            .into()
    })
}

/// Kills that fit but belong to no moment. Only for a search that narrows
/// something down, and not when it asks for more than a kill.
fn singles(
    q: &MomentSearch,
    f: &Filter,
    all: &[Moment],
    tl: &Timeline,
    limit: usize,
) -> Vec<KillInfo> {
    let narrowed =
        f.player.is_some() || f.round.is_some() || f.weapons.is_some() || f.near.is_some();
    if !narrowed || !q.kinds.is_empty() || q.min_kills.is_some_and(|n| n > 1) {
        return Vec::new();
    }
    let taken: std::collections::HashSet<usize> =
        all.iter().flat_map(|m| m.kills.iter().copied()).collect();
    tl.kills
        .iter()
        .enumerate()
        .filter(|(i, k)| {
            let t = f64::from(k.tick);
            !taken.contains(i)
                && k.attacker.is_some()
                && k.attacker != k.victim
                && k.attacker_team != k.victim_team
                && f.player.is_none_or(|p| k.attacker == Some(p))
                && f.round.is_none_or(|r| round_number(tl, t) == Some(r))
                && f.with(k)
                && f.time(t, t)
        })
        .take(limit)
        .map(|(_, k)| kill_info(tl, k))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn weapons_are_found_by_what_people_call_them() {
        for (asked, demo) in [
            ("AWP", "awp"),
            ("AK-47", "ak47"),
            ("ak", "ak47"),
            ("weapon_ak47", "ak47"),
            ("M4", "m4a1_silencer"),
            ("m4", "m4a1"),
            ("M4A1-S", "m4a1_silencer"),
            ("m4a4", "m4a1"),
            ("USP-S", "usp_silencer"),
            ("Desert Eagle", "deagle"),
            ("knife", "knife_karambit"),
            ("knife", "bayonet"),
            ("zeus", "taser"),
            ("molotov", "inferno"),
        ] {
            assert!(wanted(asked).contains(&plain(demo)), "{asked} {demo}");
        }
        assert!(!wanted("m4a4").contains(&plain("m4a1_silencer")));
        assert!(!wanted("awp").contains(&plain("ak47")));
    }

    #[test]
    fn a_demos_odd_weapon_text_is_cleaned() {
        assert_eq!(weapon_out("m4a1_silencer"), "m4a1_silencer");
        assert_eq!(weapon_out("knife_karambit"), "knife");
        assert_eq!(weapon_out("a\nb"), "a\u{FFFD}b");
    }

    /// Every weapon name the timeline knows is found by its own name, and an
    /// alias never points at a name nothing has.
    #[test]
    fn aliases_lead_somewhere() {
        for (_, names) in ALIASES {
            for n in *names {
                assert!(
                    *n == "inferno" || WEAPONS.iter().any(|w| plain(w) == *n),
                    "{n}"
                );
            }
        }
    }
}
