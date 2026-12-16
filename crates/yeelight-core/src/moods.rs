//! The six built-in moods.
//!
//! Owner: `feat/domain`.
//!
//! Legacy values (name, kelvin, brightness %): Relax 2700/40, Reading 4000/75,
//! Focus 5000/90, Energize 6000/100, Movie 2700/12, Night 2000/4.

use crate::types::Scene;

/// Mood names in display order.
pub const MOOD_NAMES: [&str; 6] = ["Relax", "Reading", "Focus", "Energize", "Movie", "Night"];

/// `(kelvin, brightness %)` for each entry of [`MOOD_NAMES`], same order.
const MOOD_VALUES: [(u16, u8); 6] = [
    (2700, 40),
    (4000, 75),
    (5000, 90),
    (6000, 100),
    (2700, 12),
    (2000, 4),
];

/// All built-in moods as [`Scene`]s (all `SceneColor::Ct`), in
/// [`MOOD_NAMES`] order.
pub fn moods() -> Vec<Scene> {
    MOOD_NAMES
        .iter()
        .zip(MOOD_VALUES)
        .map(|(name, (kelvin, brightness))| Scene::ct(name, kelvin, brightness))
        .collect()
}

/// Look up a built-in mood by name, ignoring ASCII case.
pub fn mood(name: &str) -> Option<Scene> {
    moods()
        .into_iter()
        .find(|scene| scene.name.eq_ignore_ascii_case(name))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::SceneColor;

    #[test]
    fn moods_match_legacy_values_in_order() {
        let want = [
            ("Relax", 2700, 40),
            ("Reading", 4000, 75),
            ("Focus", 5000, 90),
            ("Energize", 6000, 100),
            ("Movie", 2700, 12),
            ("Night", 2000, 4),
        ];
        let got = moods();
        assert_eq!(got.len(), want.len());
        for (scene, (name, kelvin, brightness)) in got.iter().zip(want) {
            assert_eq!(scene.name, name);
            assert_eq!(scene.kind, SceneColor::Ct(kelvin), "{name}");
            assert_eq!(scene.brightness, brightness, "{name}");
        }
    }

    #[test]
    fn lookup_ignores_case() {
        for query in ["relax", "RELAX", "Relax", "rElAx"] {
            assert_eq!(mood(query).map(|m| m.name), Some("Relax".to_owned()));
        }
        assert_eq!(mood("night"), Some(Scene::ct("Night", 2000, 4)));
        assert_eq!(mood("party"), None);
        assert_eq!(mood(""), None);
        assert_eq!(mood(" relax"), None);
    }
}
