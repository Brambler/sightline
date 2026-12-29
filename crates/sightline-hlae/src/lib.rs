//! HLAE integration (Phase 3; docs/research.md §1, §4-6, §12):
//!
//! - [`body`]: capturing ragdolls in CS2 for a follow camera that stays on
//!   the body (research §30).
//! - [`campath`]: writing and reading HLAE campath XML.
//! - [`cfg`]: users' own `.cfg` files, split and checked for a render.
//! - [`cmdline`]: the command line HLAE hands to CS2. **CS2 started with
//!   HLAE always gets `-insecure`**, and only [`Cs2CommandLine`] builds it.
//! - [`console_port`]: checks that CS2's remote console is off.
//! - [`guard`]: game settings files copied before a render and put back
//!   after it.
//! - [`ffmpeg`]: HLAE's FFmpeg, found as HLAE finds it, and turning an
//!   image sequence into a video after CS2 closes (Phase 6).
//! - [`launch`]: finding HLAE, Steam and CS2, and starting CS2 through
//!   HLAE's custom loader.
//! - [`output`]: output formats (HLAE presets), frame files, size
//!   estimates and free space (Phase 6).
//! - [`patch`]: the installed game's patch against a demo's (warn only).
//! - [`play_list`]: playing a list of shots one after the other in CS2: what
//!   to send next.
//! - [`preview`]: Play in CS2, a CS2 that stays open and shows shots
//!   without recording (research §27).
//! - [`pgp`]: the OpenPGP subset that checks HLAE_Setup.exe's detached
//!   signature against HLAE's pinned key (research §20.3).
//! - [`self_update`]: checking, downloading and installing Sightline's own
//!   releases (research §20.7).
//! - [`script`]: the mirv-script that plays the demo, records each shot and
//!   saves receipts.
//! - [`render`]: render settings, preparing a batch folder and checking the
//!   receipts against the preview.
//! - [`update`]: checking, downloading, verifying and running HLAE's
//!   setup from its official releases (research §20).

pub mod body;
pub mod campath;
pub mod cfg;
pub mod cmdline;
pub mod console_port;
pub mod ffmpeg;
pub mod guard;
pub mod launch;
pub mod look_test;
pub mod output;
pub mod patch;
pub mod pgp;
pub mod play_list;
pub mod preview;
pub mod render;
pub mod reshade;
pub mod script;
pub mod self_update;
#[cfg(test)]
mod test_dir;
pub mod update;

pub use cmdline::{
    Cs2CommandLine, INSECURE, QuoteError, WINDOW_HEIGHT, WINDOW_WIDTH, WindowSizeError,
};
