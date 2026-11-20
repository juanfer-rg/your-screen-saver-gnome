use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use tempfile::TempDir;
use yourscreensaver::source::{
    is_hidden, is_supported_image, PhotoSource, ScanPoll, SourceConfig, MAX_FILES,
};

fn touch(path: &Path) -> PathBuf {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, b"not really an image").unwrap();
    path.to_path_buf()
}

/// Sorted file names relative to `root`, for order-independent comparisons.
fn rel(root: &Path, mut photos: Vec<PathBuf>) -> Vec<String> {
    photos.sort();
    photos
        .iter()
        .map(|p| p.strip_prefix(root).unwrap().to_string_lossy().into_owned())
        .collect()
}

fn folder(root: &Path, recursive: bool, shuffle: bool) -> PhotoSource {
    PhotoSource::new(
        SourceConfig::Folder {
            path: root.to_path_buf(),
            recursive,
        },
        shuffle,
    )
}

/// root/a.jpg, root/sub/b.png, root/sub/deeper/c.webp
fn nested_tree() -> TempDir {
    let dir = TempDir::new().unwrap();
    touch(&dir.path().join("a.jpg"));
    touch(&dir.path().join("sub/b.png"));
    touch(&dir.path().join("sub/deeper/c.webp"));
    dir
}

#[test]
fn folder_recursive_finds_nested_photos() {
    let dir = nested_tree();
    let photos = folder(dir.path(), true, false).collect();
    assert_eq!(
        rel(dir.path(), photos),
        ["a.jpg", "sub/b.png", "sub/deeper/c.webp"]
    );
}

#[test]
fn folder_non_recursive_ignores_subfolders() {
    let dir = nested_tree();
    let photos = folder(dir.path(), false, false).collect();
    assert_eq!(rel(dir.path(), photos), ["a.jpg"]);
}

#[test]
fn extensions_are_filtered_case_insensitively() {
    let dir = TempDir::new().unwrap();
    for name in [
        "a.jpg", "b.JPEG", "c.Png", "d.webp", "e.GIF", "f.bmp", "g.tif", "h.TIFF", "i.heic",
        "j.HEIF", "k.avif",
    ] {
        touch(&dir.path().join(name));
    }
    for name in [
        "notes.txt",
        "clip.mp4",
        "raw.cr2",
        "noext",
        "jpg",
        "archive.jpg.zip",
    ] {
        touch(&dir.path().join(name));
    }
    fs::create_dir(dir.path().join("folder.jpg")).unwrap();

    let photos = folder(dir.path(), true, false).collect();
    assert_eq!(
        rel(dir.path(), photos),
        [
            "a.jpg", "b.JPEG", "c.Png", "d.webp", "e.GIF", "f.bmp", "g.tif", "h.TIFF", "i.heic",
            "j.HEIF", "k.avif"
        ]
    );
}

#[test]
fn supported_image_helper() {
    assert!(is_supported_image(Path::new("/x/IMG_0001.JPG")));
    assert!(is_supported_image(Path::new("photo.HeIc")));
    assert!(!is_supported_image(Path::new("photo.jpg.txt")));
    assert!(!is_supported_image(Path::new("jpg")));
    assert!(!is_supported_image(Path::new("")));
}

#[test]
fn hidden_files_and_folders_are_ignored() {
    // TempDir names start with ".tmp": the root itself being hidden must not matter.
    let dir = TempDir::new().unwrap();
    assert!(is_hidden(dir.path()));
    touch(&dir.path().join("visible.jpg"));
    touch(&dir.path().join(".hidden.jpg"));
    touch(&dir.path().join(".thumbnails/cached.png"));
    touch(&dir.path().join("album/.secret/deep.jpg"));
    touch(&dir.path().join("album/ok.png"));

    let photos = folder(dir.path(), true, false).collect();
    assert_eq!(rel(dir.path(), photos), ["album/ok.png", "visible.jpg"]);
}

#[test]
fn folder_has_no_limit() {
    let dir = TempDir::new().unwrap();
    let count = MAX_FILES * 3 + 7;
    for i in 0..count {
        touch(&dir.path().join(format!("sub{}/photo{i:04}.jpg", i % 5)));
    }
    assert_eq!(folder(dir.path(), true, false).collect().len(), count);
    assert_eq!(folder(dir.path(), true, true).collect().len(), count);
}

#[test]
fn folder_without_shuffle_is_sorted_by_name() {
    let dir = TempDir::new().unwrap();
    for name in ["c.jpg", "a.jpg", "b.jpg"] {
        touch(&dir.path().join(name));
    }
    let names: Vec<String> = folder(dir.path(), false, false)
        .collect()
        .iter()
        .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names, ["a.jpg", "b.jpg", "c.jpg"]);
}

#[test]
fn missing_folder_yields_nothing() {
    let dir = TempDir::new().unwrap();
    let photos = folder(&dir.path().join("does-not-exist"), true, false).collect();
    assert!(photos.is_empty());
}

#[test]
fn files_mode_caps_at_max_files() {
    let dir = TempDir::new().unwrap();
    let files: Vec<PathBuf> = (0..150)
        .map(|i| touch(&dir.path().join(format!("p{i:03}.jpg"))))
        .collect();

    let photos = PhotoSource::new(SourceConfig::Files(files.clone()), false).collect();
    assert_eq!(photos.len(), MAX_FILES);
    assert_eq!(photos, files[..MAX_FILES]);

    let shuffled = PhotoSource::new(SourceConfig::Files(files), true).collect();
    assert_eq!(shuffled.len(), MAX_FILES);
}

#[test]
fn files_mode_skips_missing_unsupported_and_duplicates() {
    let dir = TempDir::new().unwrap();
    let a = touch(&dir.path().join("a.jpg"));
    let b = touch(&dir.path().join("b.png"));
    let txt = touch(&dir.path().join("readme.txt"));
    let gone = dir.path().join("deleted.jpg");
    let folder_path = dir.path().join("album.jpg");
    fs::create_dir(&folder_path).unwrap();

    let files = vec![gone, a.clone(), txt, folder_path, b.clone(), a.clone()];
    let photos = PhotoSource::new(SourceConfig::Files(files), false).collect();
    assert_eq!(photos, [a, b]);
}

#[test]
fn files_mode_cap_applies_after_skipping_missing() {
    let dir = TempDir::new().unwrap();
    let mut files: Vec<PathBuf> = (0..20)
        .map(|i| dir.path().join(format!("missing{i}.jpg")))
        .collect();
    files.extend((0..120).map(|i| touch(&dir.path().join(format!("p{i:03}.jpg")))));
    let photos = PhotoSource::new(SourceConfig::Files(files.clone()), false).collect();
    assert_eq!(photos, files[20..20 + MAX_FILES]);
}

#[test]
fn shuffle_keeps_the_same_set() {
    let dir = TempDir::new().unwrap();
    for i in 0..300 {
        touch(&dir.path().join(format!("p{i:03}.jpg")));
    }
    let ordered = folder(dir.path(), true, false).collect();
    let shuffled = folder(dir.path(), true, true).collect();
    assert_ne!(ordered, shuffled, "300 photos should not stay in order");
    assert_eq!(rel(dir.path(), ordered), rel(dir.path(), shuffled));
}

#[test]
fn scan_streams_without_blocking() {
    let dir = nested_tree();
    let scan = folder(dir.path(), true, false).scan();
    let mut photos = Vec::new();
    loop {
        match scan.recv_timeout(Duration::from_secs(10)) {
            ScanPoll::Photo(path) => photos.push(path),
            ScanPoll::Pending => panic!("scan stalled"),
            ScanPoll::Done => break,
        }
    }
    assert_eq!(photos.len(), 3);
    assert_eq!(scan.poll(), ScanPoll::Done);
}

#[test]
fn dropping_a_scan_cancels_it() {
    let dir = TempDir::new().unwrap();
    for i in 0..2000 {
        touch(&dir.path().join(format!("p{i:04}.jpg")));
    }
    let mut scan = folder(dir.path(), true, false).scan();
    assert!(scan.next().is_some());
    scan.cancel();
    drop(scan); // must not hang
}
