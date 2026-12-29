//! Sightline demo loading: parse a CS2 demo once with awpy, cache the result
//! on disk, and seek it by tick.
//!
//! - [`timeline`]: the seekable timeline and its interpolation.
//! - [`parse`]: awpy to [`Timeline`].
//! - `event_names`: demos recorded without their event list.
//! - [`cache`]: the on-disk cache and [`load_or_parse`].
//! - [`doors`]: the map's doors, read in a pass of their own, never cached.
//! - [`highlights`]: the highlight finder over a [`Timeline`].
//! - [`impact`]: a kill as the scene an impact shot is placed in.
//! - [`ragdoll`]: bodies captured in CS2 after a death, cached per demo.

pub mod cache;
pub mod doors;
mod event_names;
pub mod highlights;
pub mod impact;
pub mod parse;
pub mod ragdoll;
pub mod timeline;
pub mod weapon;

pub use cache::{LoadSource, Loaded, default_cache_dir, load_or_parse};
pub use parse::{DemoHeader, parse_demo, read_header};
pub use timeline::{
    AreaEffect, CROUCHED_EYE, Death, DemoInfo, EffectKind, GrenadeKind, GrenadeTrack, KillEvent,
    Life, NO_AGENT, Player, PlayerPose, PlayerSample, RoundSpan, STANDING_EYE, Team, Timeline,
    TrackPoint, eye_height_guess,
};
