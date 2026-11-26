//! Small thumbnails for the "Individual photos" list: GNOME's thumbnail cache
//! when it has one, otherwise a small decode on a background thread.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{mpsc, Arc};

use futures_util::StreamExt;
use gtk::prelude::*;
use gtk::{gdk, gio, glib};

use crate::loader::{self, DecodedImage, LoadRequest};
use crate::saver::geometry::Fit;

/// Size of the decoded fallback, in pixels.
const SIZE: u32 = 96;

/// Path of GNOME's cached thumbnail of `path`, if there is one
/// (freedesktop thumbnail spec: `~/.cache/thumbnails/<size>/<md5(uri)>.png`).
pub fn cached_path(path: &Path) -> Option<PathBuf> {
    let uri = gio::File::for_path(path).uri();
    let md5 = glib::compute_checksum_for_string(glib::ChecksumType::Md5, uri.as_str())?;
    let dir = glib::user_cache_dir().join("thumbnails");
    ["normal", "large", "x-large", "xx-large"]
        .iter()
        .map(|size| dir.join(size).join(format!("{md5}.png")))
        .find(|thumb| thumb.is_file())
}

type Waiters = HashMap<PathBuf, Vec<glib::WeakRef<gtk::Image>>>;

/// Thumbnail loader shared by every row. Cheap to clone.
#[derive(Clone)]
pub struct Thumbnails {
    cache: Rc<RefCell<HashMap<PathBuf, gdk::Paintable>>>,
    waiters: Rc<RefCell<Waiters>>,
    jobs: mpsc::Sender<PathBuf>,
}

impl Thumbnails {
    pub fn new() -> Self {
        let (jobs, rx) = mpsc::channel::<PathBuf>();
        let (done_tx, mut done_rx) =
            futures_channel::mpsc::unbounded::<(PathBuf, Option<DecodedImage>)>();
        // One thread: at most 100 photos, and it must not compete with the UI.
        std::thread::Builder::new()
            .name("yss-thumbs".into())
            .spawn(move || {
                for path in rx {
                    let request =
                        LoadRequest::new(Arc::from(path.as_path()), (SIZE, SIZE), Fit::Cover);
                    let image = loader::decode(&request)
                        .map_err(|err| log::debug!("thumbnail of {}: {err:#}", path.display()))
                        .ok();
                    if done_tx.unbounded_send((path, image)).is_err() {
                        break;
                    }
                }
            })
            .expect("cannot start the thumbnail thread");

        let this = Self {
            cache: Rc::default(),
            waiters: Rc::default(),
            jobs,
        };
        let cache = Rc::downgrade(&this.cache);
        let waiters = Rc::downgrade(&this.waiters);
        glib::spawn_future_local(async move {
            while let Some((path, image)) = done_rx.next().await {
                let (Some(cache), Some(waiters)) = (cache.upgrade(), waiters.upgrade()) else {
                    break;
                };
                let images = waiters.borrow_mut().remove(&path).unwrap_or_default();
                let Some(image) = image else { continue };
                let paintable: gdk::Paintable = image.into_texture().upcast();
                for target in images.iter().filter_map(|weak| weak.upgrade()) {
                    target.set_paintable(Some(&paintable));
                }
                cache.borrow_mut().insert(path, paintable);
            }
        });
        this
    }

    /// Shows the thumbnail of `path` in `image` (now, or when it is ready).
    pub fn show(&self, path: &Path, image: &gtk::Image) {
        if let Some(paintable) = self.cache.borrow().get(path) {
            image.set_paintable(Some(paintable));
            return;
        }
        if let Some(thumb) = cached_path(path) {
            if let Ok(texture) = gdk::Texture::from_filename(&thumb) {
                let paintable: gdk::Paintable = texture.upcast();
                image.set_paintable(Some(&paintable));
                self.cache.borrow_mut().insert(path.to_owned(), paintable);
                return;
            }
        }
        let mut waiters = self.waiters.borrow_mut();
        let entry = waiters.entry(path.to_owned()).or_default();
        let first = entry.is_empty();
        entry.push(image.downgrade());
        if first {
            let _ = self.jobs.send(path.to_owned());
        }
    }

    /// Forgets thumbnails of photos that are no longer listed.
    pub fn retain(&self, keep: &[PathBuf]) {
        self.cache
            .borrow_mut()
            .retain(|path, _| keep.contains(path));
    }
}

impl Default for Thumbnails {
    fn default() -> Self {
        Self::new()
    }
}
