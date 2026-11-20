//! Where the photos come from.
//!
//! A [`PhotoSource`] is either a folder (optionally with its subfolders, with
//! **no limit** on the number of photos) or a hand-picked list of at most
//! [`MAX_FILES`] photos. [`PhotoSource::scan`] walks it on a background thread
//! and streams the paths through a channel, so the screensaver can start with
//! the first photos while a huge folder is still being scanned.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender, TryRecvError};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use rand::seq::SliceRandom;

/// Maximum number of hand-picked photos ("Individual photos" mode).
pub const MAX_FILES: usize = 100;

/// Supported file extensions, lowercase and without the dot.
pub const EXTENSIONS: &[&str] = &[
    "jpg", "jpeg", "png", "webp", "gif", "bmp", "tif", "tiff", "heic", "heif", "avif",
];

/// Capacity of the channel between the scanner thread and the consumer. The
/// scanner blocks when the consumer falls behind, which bounds memory use.
const CHANNEL_CAPACITY: usize = 1024;

/// With shuffle on, folder paths are shuffled in batches of this size before
/// being sent (the first batch is smaller so the first photo shows up fast).
const SHUFFLE_BATCH: usize = 256;
const FIRST_SHUFFLE_BATCH: usize = 16;
/// A partial batch is flushed after this long, so slow disks still deliver.
const BATCH_MAX_WAIT: Duration = Duration::from_millis(250);

/// Whether `path` has one of the supported [`EXTENSIONS`] (case-insensitive).
pub fn is_supported_image(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| EXTENSIONS.iter().any(|e| ext.eq_ignore_ascii_case(e)))
}

/// Whether the last component of `path` is hidden (starts with a dot).
pub fn is_hidden(path: &Path) -> bool {
    path.file_name()
        .is_some_and(|name| name.as_encoded_bytes().first() == Some(&b'.'))
}

/// What to show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SourceConfig {
    /// Every supported photo in `path` (and its subfolders if `recursive`).
    /// Hidden files and folders are skipped. No limit on the count.
    Folder { path: PathBuf, recursive: bool },
    /// Hand-picked photos. Missing files and unsupported extensions are
    /// skipped, duplicates removed, and the result capped at [`MAX_FILES`].
    Files(Vec<PathBuf>),
}

/// A photo source plus the ordering preference.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PhotoSource {
    pub config: SourceConfig,
    pub shuffle: bool,
}

impl PhotoSource {
    pub fn new(config: SourceConfig, shuffle: bool) -> Self {
        Self { config, shuffle }
    }

    /// Starts scanning on a background thread and returns immediately.
    ///
    /// Ordering:
    /// - shuffle off: folder entries sorted by name (depth-first), files in
    ///   the configured order;
    /// - shuffle on: files fully shuffled; folder entries shuffled in batches
    ///   (a fully random order would require waiting for the whole scan). The
    ///   player should still pick randomly from what it has received.
    pub fn scan(&self) -> PhotoScan {
        let (tx, rx) = mpsc::sync_channel(CHANNEL_CAPACITY);
        let cancel = Arc::new(AtomicBool::new(false));
        let source = self.clone();
        let thread_cancel = Arc::clone(&cancel);
        let handle = thread::Builder::new()
            .name("yss-scan".into())
            .spawn(move || source.run(&tx, &thread_cancel))
            .map_err(|err| log::error!("could not start the photo scanner: {err}"))
            .ok();
        PhotoScan { rx, cancel, handle }
    }

    /// Scans synchronously and returns every photo (blocks until done). With
    /// shuffle on the whole list is shuffled. Meant for tests and small sources.
    pub fn collect(&self) -> Vec<PathBuf> {
        let mut photos: Vec<PathBuf> = self.scan().collect();
        if self.shuffle {
            photos.shuffle(&mut rand::rng());
        }
        photos
    }

    fn run(&self, tx: &SyncSender<PathBuf>, cancel: &AtomicBool) {
        match &self.config {
            SourceConfig::Files(files) => {
                let mut photos = valid_files(files);
                if self.shuffle {
                    photos.shuffle(&mut rand::rng());
                }
                for photo in photos {
                    if cancel.load(Ordering::Relaxed) || tx.send(photo).is_err() {
                        return;
                    }
                }
            }
            SourceConfig::Folder { path, recursive } => {
                scan_folder(path, *recursive, self.shuffle, tx, cancel);
            }
        }
    }
}

/// Existing, supported, de-duplicated files, capped at [`MAX_FILES`].
fn valid_files(files: &[PathBuf]) -> Vec<PathBuf> {
    let mut seen = HashSet::new();
    files
        .iter()
        .filter(|path| is_supported_image(path) && path.is_file())
        .filter(|path| seen.insert(path.as_path()))
        .take(MAX_FILES)
        .cloned()
        .collect()
}

fn scan_folder(
    root: &Path,
    recursive: bool,
    shuffle: bool,
    tx: &SyncSender<PathBuf>,
    cancel: &AtomicBool,
) {
    if !root.is_dir() {
        log::warn!("photo folder {} does not exist", root.display());
        return;
    }
    // A small private pool: the global rayon pool is for decoding photos.
    let threads = thread::available_parallelism().map_or(2, |n| n.get().clamp(1, 4));
    let walk = jwalk::WalkDir::new(root)
        .skip_hidden(true)
        .follow_links(false)
        .sort(!shuffle)
        .max_depth(if recursive { usize::MAX } else { 1 })
        .parallelism(jwalk::Parallelism::RayonNewPool(threads));

    let mut batch = Batch::new(shuffle);
    for entry in walk {
        if cancel.load(Ordering::Relaxed) {
            return;
        }
        let entry = match entry {
            Ok(entry) => entry,
            Err(err) => {
                log::debug!("skipping unreadable entry: {err}");
                continue;
            }
        };
        if entry.depth() == 0 {
            continue;
        }
        let file_type = entry.file_type();
        let path = entry.path();
        // Symlinks are not followed into folders, but a link to a photo counts.
        let is_file = file_type.is_file() || (file_type.is_symlink() && path.is_file());
        if !is_file || !is_supported_image(&path) {
            continue;
        }
        if !batch.push(path, tx) {
            return;
        }
    }
    batch.flush(tx);
}

/// Buffers paths so they can be shuffled before sending (no-op without shuffle).
struct Batch {
    shuffle: bool,
    items: Vec<PathBuf>,
    limit: usize,
    started: Instant,
}

impl Batch {
    fn new(shuffle: bool) -> Self {
        Self {
            shuffle,
            items: Vec::new(),
            limit: FIRST_SHUFFLE_BATCH,
            started: Instant::now(),
        }
    }

    /// Returns false when the receiver is gone.
    fn push(&mut self, path: PathBuf, tx: &SyncSender<PathBuf>) -> bool {
        if !self.shuffle {
            return tx.send(path).is_ok();
        }
        self.items.push(path);
        if self.items.len() >= self.limit || self.started.elapsed() >= BATCH_MAX_WAIT {
            self.limit = SHUFFLE_BATCH;
            return self.flush(tx);
        }
        true
    }

    fn flush(&mut self, tx: &SyncSender<PathBuf>) -> bool {
        self.items.shuffle(&mut rand::rng());
        self.started = Instant::now();
        self.items.drain(..).all(|path| tx.send(path).is_ok())
    }
}

/// A running scan. Iterating blocks until the next path arrives and ends when
/// the scan is complete. Dropping it cancels the scan.
#[derive(Debug)]
pub struct PhotoScan {
    rx: Receiver<PathBuf>,
    cancel: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

/// Result of a non-blocking poll on a [`PhotoScan`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScanPoll {
    Photo(PathBuf),
    /// Nothing available yet; the scan is still running.
    Pending,
    /// The scan has finished and every path has been received.
    Done,
}

impl PhotoScan {
    /// Non-blocking poll, suitable for a GLib timeout/idle callback.
    pub fn poll(&self) -> ScanPoll {
        match self.rx.try_recv() {
            Ok(path) => ScanPoll::Photo(path),
            Err(TryRecvError::Empty) => ScanPoll::Pending,
            Err(TryRecvError::Disconnected) => ScanPoll::Done,
        }
    }

    /// Waits at most `timeout` for the next path.
    pub fn recv_timeout(&self, timeout: Duration) -> ScanPoll {
        match self.rx.recv_timeout(timeout) {
            Ok(path) => ScanPoll::Photo(path),
            Err(RecvTimeoutError::Timeout) => ScanPoll::Pending,
            Err(RecvTimeoutError::Disconnected) => ScanPoll::Done,
        }
    }

    /// Asks the scanner thread to stop as soon as possible.
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }

    /// Whether the scanner thread has exited (paths may still be buffered).
    pub fn is_finished(&self) -> bool {
        self.handle.as_ref().is_none_or(JoinHandle::is_finished)
    }
}

impl Iterator for PhotoScan {
    type Item = PathBuf;

    fn next(&mut self) -> Option<PathBuf> {
        self.rx.recv().ok()
    }
}

impl Drop for PhotoScan {
    fn drop(&mut self) {
        // The thread notices either the flag or the closed channel and exits;
        // it is not joined so dropping never blocks the UI.
        self.cancel();
    }
}
