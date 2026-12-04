//! The weapon a player holds, as a small number in each sample.
//!
//! awpy follows the pawn's `m_pWeaponServices.m_hActiveWeapon` to the
//! weapon entity and names it by class, refined by the item definition for
//! classes several weapons share (M4A4/M4A1-S, P2000/USP-S, Deagle/R8,
//! MP7/MP5-SD, P250/CZ75): `PlayerState::active_weapon`. The names are CS2's
//! item names without `weapon_` (`ak47`, `usp_silencer`), so `weapon_<name>`
//! is the item in `items_game.txt` (research §19.10).
//!
//! Every knife is stored as [`KNIFE`]: knife skins and the Zeus-era knives
//! would each need their own model, and the app draws each team's default
//! knife instead.

/// [`crate::PlayerSample::weapon`] when the player holds nothing, or a
/// weapon this list doesn't know.
pub const NO_WEAPON: u8 = 0;

/// Every held weapon, by awpy's short name. A sample stores the index + 1.
/// Append only: the number is cached in `.sltimeline` files.
pub const WEAPONS: &[&str] = &[
    "ak47",
    "aug",
    "awp",
    "bizon",
    "famas",
    "g3sg1",
    "galilar",
    "m249",
    "m4a1",
    "m4a1_silencer",
    "mac10",
    "mag7",
    "mp5sd",
    "mp7",
    "mp9",
    "negev",
    "nova",
    "p90",
    "sawedoff",
    "scar20",
    "sg556",
    "ssg08",
    "ump45",
    "xm1014",
    "deagle",
    "cz75a",
    "elite",
    "fiveseven",
    "glock",
    "hkp2000",
    "p250",
    "revolver",
    "tec9",
    "usp_silencer",
    KNIFE,
    "taser",
    "c4",
    "hegrenade",
    "flashbang",
    "smokegrenade",
    "molotov",
    "incendiary",
    "decoy",
];

/// Every knife's name in [`WEAPONS`].
pub const KNIFE: &str = "knife";

/// How a weapon is held, which picks the body's animation set.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Hold {
    /// Rifles, SMGs, shotguns, snipers and machine guns.
    Rifle,
    Pistol,
    /// Knives, and everything else held in one hand: grenades, the bomb,
    /// the Zeus, and empty hands.
    Knife,
}

/// The stored number of an awpy weapon name.
pub fn weapon_code(name: Option<&str>) -> u8 {
    let Some(name) = name else {
        return NO_WEAPON;
    };
    let name = if is_knife(name) { KNIFE } else { name };
    WEAPONS
        .iter()
        .position(|w| *w == name)
        .map_or(NO_WEAPON, |i| (i + 1) as u8)
}

/// The name of a stored weapon number.
pub fn weapon_name(code: u8) -> Option<&'static str> {
    WEAPONS.get(usize::from(code).checked_sub(1)?).copied()
}

/// How the weapon numbered `code` is held.
pub fn hold(code: u8) -> Hold {
    let Some(i) = usize::from(code).checked_sub(1) else {
        return Hold::Knife;
    };
    match i {
        0..=23 => Hold::Rifle,
        24..=33 => Hold::Pistol,
        _ => Hold::Knife,
    }
}

fn is_knife(name: &str) -> bool {
    name.starts_with("knife") || name.contains("bayonet")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_round_trip() {
        for (i, w) in WEAPONS.iter().enumerate() {
            let code = weapon_code(Some(w));
            assert_eq!(usize::from(code), i + 1);
            assert_eq!(weapon_name(code), Some(*w));
        }
        assert_eq!(weapon_code(None), NO_WEAPON);
        assert_eq!(weapon_code(Some("railgun")), NO_WEAPON);
        assert_eq!(weapon_name(NO_WEAPON), None);
        assert_eq!(weapon_name(200), None);
    }

    #[test]
    fn every_knife_is_the_knife() {
        for k in ["knife", "knife_t", "knifegg", "knife_karambit", "bayonet"] {
            assert_eq!(weapon_name(weapon_code(Some(k))), Some(KNIFE), "{k}");
        }
    }

    #[test]
    fn holds() {
        let h = |n| hold(weapon_code(Some(n)));
        assert_eq!(h("ak47"), Hold::Rifle);
        assert_eq!(h("xm1014"), Hold::Rifle);
        assert_eq!(h("deagle"), Hold::Pistol);
        assert_eq!(h("usp_silencer"), Hold::Pistol);
        assert_eq!(h("knife"), Hold::Knife);
        assert_eq!(h("c4"), Hold::Knife);
        assert_eq!(h("flashbang"), Hold::Knife);
        assert_eq!(hold(NO_WEAPON), Hold::Knife);
    }
}
