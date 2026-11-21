//! The list of photos being shown, fed by a [`PhotoScan`] while it runs.
//!
//! Shared by every monitor (each one pulls its own photos, so two screens
//! never show the same photo at the same time unless there is only one).
//! With shuffle on, photos are drawn at random without repetition until all
//! of them have been shown (new arrivals join the current round); with
//! shuffle off, they are shown in order and the list wraps around.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use rand::RngExt;

use crate::source::{PhotoScan, ScanPoll};

/// Maximum number of paths taken from the scanner per [`Playlist::pump`].
const PUMP_BATCH: usize = 512;

#[derive(Debug, Default)]
pub struct Playlist {
    photos: Vec<Arc<Path>>,
    shuffle: bool,
    /// Next index (sequential mode).
    cursor: usize,
    /// Indices not yet shown in this round (shuffle mode).
    bag: Vec<usize>,
    /// Indices that failed to load.
    bad: HashSet<usize>,
    last: Option<usize>,
    scan: Option<PhotoScan>,
}

impl Playlist {
    pub fn new(shuffle: bool) -> Self {
        Self {
            shuffle,
            ..Self::default()
        }
    }

    /// A playlist fed by `scan`; call [`Self::pump`] periodically.
    pub fn with_scan(scan: PhotoScan, shuffle: bool) -> Self {
        Self {
            scan: Some(scan),
            ..Self::new(shuffle)
        }
    }

    /// Moves whatever the scanner has found into the list, without blocking.
    /// Returns `false` once the scan is over (no need to call it again).
    pub fn pump(&mut self) -> bool {
        let Some(scan) = &self.scan else {
            return false;
        };
        let mut found = Vec::new();
        let mut done = false;
        for _ in 0..PUMP_BATCH {
            match scan.poll() {
                ScanPoll::Photo(path) => found.push(path),
                ScanPoll::Pending => break,
                ScanPoll::Done => {
                    done = true;
                    break;
                }
            }
        }
        self.extend(found);
        if done {
            log::info!("photo scan finished: {} photos", self.photos.len());
            self.scan = None;
        }
        !done
    }

    /// Adds photos at the end of the list.
    pub fn extend(&mut self, paths: impl IntoIterator<Item = PathBuf>) {
        for path in paths {
            self.bag.push(self.photos.len());
            self.photos.push(Arc::from(path));
        }
    }

    /// Photos received so far (including ones that failed to load).
    pub fn len(&self) -> usize {
        self.photos.len()
    }

    pub fn is_empty(&self) -> bool {
        self.photos.is_empty()
    }

    /// Photos that can still be shown.
    pub fn usable(&self) -> usize {
        self.photos.len() - self.bad.len()
    }

    /// Whether the scanner is still running.
    pub fn scanning(&self) -> bool {
        self.scan.is_some()
    }

    /// The next photo to show, or `None` if there is none (yet).
    pub fn next_photo(&mut self) -> Option<Arc<Path>> {
        if self.usable() == 0 {
            return None;
        }
        let index = if self.shuffle {
            self.next_shuffled()
        } else {
            self.next_sequential()
        }?;
        self.last = Some(index);
        Some(Arc::clone(&self.photos[index]))
    }

    fn next_sequential(&mut self) -> Option<usize> {
        for _ in 0..self.photos.len() {
            let index = self.cursor % self.photos.len();
            self.cursor = index + 1;
            if !self.bad.contains(&index) {
                return Some(index);
            }
        }
        None
    }

    fn next_shuffled(&mut self) -> Option<usize> {
        let mut rng = rand::rng();
        loop {
            if self.bag.is_empty() {
                self.bag = (0..self.photos.len())
                    .filter(|i| !self.bad.contains(i))
                    .collect();
                if self.bag.is_empty() {
                    return None;
                }
            }
            let mut pick = rng.random_range(0..self.bag.len());
            // Avoid showing the same photo twice in a row across rounds.
            if Some(self.bag[pick]) == self.last && self.bag.len() > 1 {
                pick = (pick + 1 + rng.random_range(0..self.bag.len() - 1)) % self.bag.len();
            }
            let index = self.bag.swap_remove(pick);
            if !self.bad.contains(&index) {
                return Some(index);
            }
        }
    }

    /// Marks a photo that could not be loaded so it is not offered again.
    pub fn mark_bad(&mut self, path: &Path) {
        if let Some(index) = self.photos.iter().position(|p| **p == *path) {
            self.bad.insert(index);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paths(n: usize) -> Vec<PathBuf> {
        (0..n)
            .map(|i| PathBuf::from(format!("/p/{i}.jpg")))
            .collect()
    }

    fn names(list: &mut Playlist, n: usize) -> Vec<String> {
        (0..n)
            .map(|_| list.next_photo().unwrap().display().to_string())
            .collect()
    }

    #[test]
    fn empty_gives_nothing() {
        let mut list = Playlist::new(true);
        assert!(list.next_photo().is_none());
        assert!(!list.pump());
        let mut list = Playlist::new(false);
        assert!(list.next_photo().is_none());
    }

    #[test]
    fn sequential_wraps_around() {
        let mut list = Playlist::new(false);
        list.extend(paths(3));
        assert_eq!(
            names(&mut list, 5),
            ["/p/0.jpg", "/p/1.jpg", "/p/2.jpg", "/p/0.jpg", "/p/1.jpg"]
        );
    }

    #[test]
    fn sequential_picks_up_new_photos() {
        let mut list = Playlist::new(false);
        list.extend(paths(2));
        assert_eq!(names(&mut list, 2), ["/p/0.jpg", "/p/1.jpg"]);
        list.extend([PathBuf::from("/p/new.jpg")]);
        assert_eq!(names(&mut list, 2), ["/p/new.jpg", "/p/0.jpg"]);
    }

    #[test]
    fn shuffle_shows_everything_once_per_round() {
        let mut list = Playlist::new(true);
        list.extend(paths(20));
        for _ in 0..3 {
            let mut round = names(&mut list, 20);
            round.sort();
            round.dedup();
            assert_eq!(round.len(), 20);
        }
    }

    #[test]
    fn shuffle_does_not_repeat_across_rounds() {
        let mut list = Playlist::new(true);
        list.extend(paths(2));
        let mut last = list.next_photo().unwrap();
        for _ in 0..50 {
            let next = list.next_photo().unwrap();
            assert_ne!(next, last);
            last = next;
        }
    }

    #[test]
    fn single_photo_repeats() {
        for shuffle in [false, true] {
            let mut list = Playlist::new(shuffle);
            list.extend(paths(1));
            assert_eq!(names(&mut list, 3), ["/p/0.jpg"; 3]);
        }
    }

    #[test]
    fn bad_photos_are_skipped() {
        for shuffle in [false, true] {
            let mut list = Playlist::new(shuffle);
            list.extend(paths(3));
            list.mark_bad(Path::new("/p/1.jpg"));
            assert_eq!(list.usable(), 2);
            assert!(names(&mut list, 10).iter().all(|n| n != "/p/1.jpg"));
            list.mark_bad(Path::new("/p/0.jpg"));
            list.mark_bad(Path::new("/p/2.jpg"));
            assert!(list.next_photo().is_none());
        }
    }
}
