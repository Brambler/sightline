//! Sightline's add-ons, without any UI (`docs/addons.md` is the written
//! format for the people who make them; research §38).
//!
//! An add-on is a **separate program in its own folder** with a manifest,
//! `addon.json`. Sightline never loads an add-on's code into its own process.
//! It offers a few fixed [`Sockets`], each with its own version number:
//!
//! - `setup`: Sightline runs the program with `setup list`, `setup do <id>`
//!   or `setup undo` and draws the rows it answers with ([`setup`]).
//! - `renderer`: Sightline writes a shot into a folder, runs
//!   `render run <request file>` and follows files in that folder
//!   ([`render`]).
//! - `live`: another app starts the add-on, which connects to the running
//!   Sightline. The channel itself isn't in this crate; it asks [`live`] who
//!   may.
//! - `share`: Sightline hands a renderer's packed scene to the add-on, which
//!   has it drawn on the player's other computers ([`mod@share`]).
//!
//! Where things are, all under one folder ([`Addons::new`]; the app uses
//! `%LOCALAPPDATA%\Sightline\addons`, tests their own):
//!
//! | | |
//! |---|---|
//! | `<key>\` | The installed files and `installed.json`. Nothing is ever written here after the install: a changed, missing or added file stops the add-on ([`Addons::check`]) |
//! | `.data\<key>\`, `.cache\<key>\` | The add-on's own files. Remove keeps the data, and asks about the cache |
//! | `.state\<key>.json` | Switched on and what the player allows, for one install; what setup registered elsewhere ([`State`]) |
//! | `.work\<key>\` | An install that isn't finished |
//! | `.trash\<key>-…\` | Removed and replaced add-ons, whole, until the player presses Empty |
//! | `.locks\<key>` | Held while a Sightline installs, updates or removes that add-on |
//!
//! Beside that folder is the last good copy of the published list
//! ([`published`]).
//!
//! A key is a listed add-on's id, `gh-<owner>.<repository>` for one added by
//! GitHub link, or `local-<id>` for a folder on this PC.
//!
//! **What the checks are worth.** The size and SHA-256 tie an install to the
//! list, and the check before each start finds a file that changed since.
//! They don't protect against another program running as the same Windows
//! user, which could change `installed.json` too or delete the folder itself,
//! and nothing here limits
//! what an add-on's program can do on the PC.

pub mod catalog;
pub mod fetch;
pub mod github;
pub mod install;
pub mod key;
pub mod live;
pub mod look;
pub mod manifest;
pub mod published;
pub mod read;
pub mod render;
pub mod renders;
pub mod run;
pub mod setup;
pub mod share;
pub mod sign;
pub mod status;
pub mod store;
pub mod text;
pub mod unpack;
pub mod version;
pub mod zip;

#[cfg(test)]
mod install_tests;
#[cfg(test)]
mod live_tests;
#[cfg(test)]
mod testing;

pub use catalog::Catalog;
pub use install::{Addons, Installed, Origin, Problem, State};
pub use key::Key;
pub use live::LiveList;
pub use manifest::{Fit, Manifest, Sockets};
pub use version::Version;
