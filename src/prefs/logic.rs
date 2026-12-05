//! Preference logic that does not need a display (unit-tested).

use std::collections::HashSet;
use std::path::PathBuf;

use gettextrs::gettext;

use crate::source::{is_supported_image, MAX_FILES};

/// Result of adding photos to the hand-picked list.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct MergedFiles {
    /// The new list: the old photos first, then the new ones, at most [`MAX_FILES`].
    pub files: Vec<PathBuf>,
    /// New photos actually added.
    pub added: usize,
    /// Photos skipped because they were already in the list (or repeated).
    pub duplicates: usize,
    /// Photos left out because the list reached [`MAX_FILES`].
    pub dropped: usize,
}

/// Appends `new` to `current` without duplicates or unsupported files,
/// keeping at most [`MAX_FILES`] photos.
pub fn merge_files(current: &[PathBuf], new: impl IntoIterator<Item = PathBuf>) -> MergedFiles {
    let mut seen: HashSet<PathBuf> = HashSet::new();
    let mut files: Vec<PathBuf> = Vec::with_capacity(MAX_FILES);
    for path in current {
        if seen.insert(path.clone()) && files.len() < MAX_FILES {
            files.push(path.clone());
        }
    }
    let mut merged = MergedFiles::default();
    for path in new {
        if !is_supported_image(&path) {
            continue;
        }
        if !seen.insert(path.clone()) {
            merged.duplicates += 1;
        } else if files.len() >= MAX_FILES {
            merged.dropped += 1;
        } else {
            files.push(path);
            merged.added += 1;
        }
    }
    merged.files = files;
    merged
}

/// Whether GNOME blanks the screen before (or when) the screensaver would
/// start: `idle_delay_seconds` is `org.gnome.desktop.session idle-delay`
/// (0 = never blank), `idle_minutes` the screensaver delay (0 = never start).
pub fn blanks_before_saver(idle_delay_seconds: u32, idle_minutes: u32) -> bool {
    idle_delay_seconds != 0 && idle_minutes != 0 && idle_delay_seconds <= idle_minutes * 60
}

/// Style ids in the order the preferences show them.
pub const STYLE_ORDER: &[&str] = &[
    "classic",
    "ken_burns",
    "windows_photos",
    "floating",
    "tunnel",
    "cube",
    "masonry",
    "photo_wall",
    "shifting_tiles",
    "vintage_prints",
    "sliding_panels",
];

/// Translated name and description of a style id, `None` if unknown.
pub fn style_label(id: &str) -> Option<(String, String)> {
    let (name, description) = match id {
        "classic" => (
            gettext("Classic"),
            gettext("Photos crossfade slowly one after another, sometimes as a collage"),
        ),
        "ken_burns" => (
            gettext("Ken Burns"),
            gettext("Full-screen photos with a slow zoom and pan"),
        ),
        "windows_photos" => (
            gettext("Photos (Windows 11)"),
            gettext("Moving photos and collages with fades, wipes and pushes"),
        ),
        "floating" => (
            gettext("Floating"),
            gettext("Photos drift across the screen at different depths, changing direction now and then"),
        ),
        "tunnel" => (
            gettext("Tunnel"),
            gettext("Photos fly towards you through a winding tunnel of stars"),
        ),
        "cube" => (
            gettext("Cube"),
            gettext("A 3D cube turns in every direction to show new photos"),
        ),
        "masonry" => (
            gettext("Board"),
            gettext("Columns of photos scrolling up, some growing across several columns"),
        ),
        "photo_wall" => (
            gettext("Photo Wall"),
            gettext("An endless wall of small tilted photos drifting by"),
        ),
        "shifting_tiles" => (
            gettext("Shifting Tiles"),
            gettext("A mosaic of photos that change one by one, rearranged now and then by a wave"),
        ),
        "vintage_prints" => (
            gettext("Vintage Prints"),
            gettext("Instant-camera prints pile up on a table"),
        ),
        "sliding_panels" => (
            gettext("Sliding Panels"),
            gettext("Two or three panels whose photos slide in and out"),
        ),
        _ => return None,
    };
    Some((name, description))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::styles;

    fn paths(names: impl IntoIterator<Item = String>) -> Vec<PathBuf> {
        names.into_iter().map(PathBuf::from).collect()
    }

    #[test]
    fn merge_skips_duplicates_and_unsupported() {
        let current = paths(["/a.jpg".into(), "/b.png".into()]);
        let merged = merge_files(
            &current,
            paths([
                "/b.png".into(),
                "/c.webp".into(),
                "/c.webp".into(),
                "/notes.txt".into(),
            ]),
        );
        assert_eq!(
            merged.files,
            paths(["/a.jpg".into(), "/b.png".into(), "/c.webp".into()])
        );
        assert_eq!((merged.added, merged.duplicates, merged.dropped), (1, 2, 0));
    }

    #[test]
    fn merge_truncates_to_max() {
        let current = paths((0..90).map(|i| format!("/old{i}.jpg")));
        let merged = merge_files(&current, paths((0..30).map(|i| format!("/new{i}.jpg"))));
        assert_eq!(merged.files.len(), MAX_FILES);
        assert_eq!((merged.added, merged.dropped), (10, 20));
        assert_eq!(merged.files[89], PathBuf::from("/old89.jpg"));
        assert_eq!(merged.files[99], PathBuf::from("/new9.jpg"));
    }

    #[test]
    fn merge_repairs_overlong_current_list() {
        let current = paths((0..120).map(|i| format!("/p{i}.jpg")));
        let merged = merge_files(&current, Vec::new());
        assert_eq!(merged.files.len(), MAX_FILES);
        let merged = merge_files(&merged.files, paths(["/x.jpg".into()]));
        assert_eq!((merged.added, merged.dropped), (0, 1));
    }

    #[test]
    fn idle_delay_comparison() {
        assert!(blanks_before_saver(300, 5)); // equal: GNOME wins
        assert!(blanks_before_saver(60, 5));
        assert!(!blanks_before_saver(600, 5));
        assert!(!blanks_before_saver(0, 5)); // GNOME never blanks
        assert!(!blanks_before_saver(60, 0)); // screensaver never starts
    }

    #[test]
    fn every_registered_style_has_a_label() {
        let registered: HashSet<&str> = styles::ids().collect();
        let listed: HashSet<&str> = STYLE_ORDER.iter().copied().collect();
        assert_eq!(registered, listed);
        for id in STYLE_ORDER {
            assert!(style_label(id).is_some(), "{id}");
        }
    }
}
