//! The six built-in moods.
//!
//! Owner: `feat/domain`.
//!
//! Legacy values (name, kelvin, brightness %): Relax 2700/40, Reading 4000/75,
//! Focus 5000/90, Energize 6000/100, Movie 2700/12, Night 2000/4.

use crate::types::Scene;

/// Mood names in display order.
pub const MOOD_NAMES: [&str; 6] = ["Relax", "Reading", "Focus", "Energize", "Movie", "Night"];

/// All built-in moods as [`Scene`]s (all `SceneColor::Ct`), in
/// [`MOOD_NAMES`] order.
pub fn moods() -> Vec<Scene> {
    todo!("feat/domain")
}

/// Look up a built-in mood by name, ignoring ASCII case.
#[allow(unused_variables)] // stub: remove with the implementation
pub fn mood(name: &str) -> Option<Scene> {
    todo!("feat/domain")
}
