//! Photo loading: decode on a rayon pool, apply the EXIF orientation, resize
//! with SIMD (fast_image_resize) to the size the style asked for, and hand a
//! `gdk::MemoryTexture` to the main thread.
//!
//! [`decode`] is the pure, thread-safe part (tested without a display).
//! [`Loader`] lives on the GTK main thread: it de-duplicates requests, keeps
//! a small LRU cache of finished textures and calls back on the main loop.
//! Broken or unsupported images are reported as errors (and logged once);
//! the caller skips them.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::io::Cursor;
use std::path::Path;
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::time::Instant;

use anyhow::{anyhow, Context, Result};
use fast_image_resize as fir;
use gtk::prelude::Cast;
use gtk::{gdk, glib};
use image::metadata::Orientation;
use image::{DynamicImage, ImageBuffer};

use crate::saver::geometry::{scale_plan, Fit};

/// What to load: a photo, prepared for a `width` × `height` (device pixels)
/// box with `fit`. Also the cache key.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct LoadRequest {
    pub path: Arc<Path>,
    pub width: u32,
    pub height: u32,
    pub fit: Fit,
}

impl LoadRequest {
    pub fn new(path: Arc<Path>, (width, height): (u32, u32), fit: Fit) -> Self {
        Self {
            path,
            width: width.max(1),
            height: height.max(1),
            fit,
        }
    }
}

/// A decoded, oriented and resized image: tightly packed 8-bit RGBA rows
/// (straight alpha), or RGBX when opaque (the 4th byte unused) so GSK can
/// upload it to the GPU as is: converting 3-byte RGB happens on the main
/// thread while drawing and costs a frame for large photos.
#[derive(Clone, PartialEq, Eq)]
pub struct DecodedImage {
    pub width: u32,
    pub height: u32,
    pub has_alpha: bool,
    pub data: Vec<u8>,
}

impl fmt::Debug for DecodedImage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DecodedImage")
            .field("width", &self.width)
            .field("height", &self.height)
            .field("has_alpha", &self.has_alpha)
            .field("bytes", &self.data.len())
            .finish()
    }
}

impl DecodedImage {
    pub fn bytes_per_pixel(&self) -> usize {
        4
    }

    pub fn stride(&self) -> usize {
        self.width as usize * self.bytes_per_pixel()
    }

    /// Wraps the pixels in a texture without copying them.
    pub fn into_texture(self) -> gdk::Texture {
        let format = if self.has_alpha {
            gdk::MemoryFormat::R8g8b8a8
        } else {
            gdk::MemoryFormat::R8g8b8x8
        };
        let stride = self.stride();
        let bytes = glib::Bytes::from_owned(self.data);
        gdk::MemoryTexture::new(
            self.width as i32,
            self.height as i32,
            format,
            &bytes,
            stride,
        )
        .upcast()
    }
}

/// Reads the EXIF orientation of an encoded image (JPEG, TIFF, PNG, WebP,
/// HEIF containers). Missing or unreadable EXIF means "as stored".
pub fn exif_orientation(data: &[u8]) -> Orientation {
    let exif = match exif::Reader::new().read_from_container(&mut Cursor::new(data)) {
        Ok(exif) => exif,
        Err(_) => return Orientation::NoTransforms,
    };
    exif.get_field(exif::Tag::Orientation, exif::In::PRIMARY)
        .and_then(|field| field.value.get_uint(0))
        .and_then(|value| u8::try_from(value).ok())
        .and_then(Orientation::from_exif)
        .unwrap_or(Orientation::NoTransforms)
}

/// Whether `orientation` swaps width and height.
fn swaps_axes(orientation: Orientation) -> bool {
    matches!(
        orientation,
        Orientation::Rotate90
            | Orientation::Rotate270
            | Orientation::Rotate90FlipH
            | Orientation::Rotate270FlipH
    )
}

/// Decodes the file at `request.path` and prepares it for the requested box.
/// Thread-safe and blocking: run it on a worker thread.
pub fn decode(request: &LoadRequest) -> Result<DecodedImage> {
    let data = std::fs::read(&request.path).context("cannot read the file")?;
    decode_bytes(&data, request.width, request.height, request.fit)
}

/// [`decode`] for an encoded image already in memory.
pub fn decode_bytes(data: &[u8], width: u32, height: u32, fit: Fit) -> Result<DecodedImage> {
    let orientation = exif_orientation(data);
    let image = image::ImageReader::new(Cursor::new(data))
        .with_guessed_format()
        .context("cannot read the image")?
        .decode()
        .context("cannot decode the image")?;

    // Resize in stored orientation (cheaper), then rotate the small result:
    // plan against the box rotated the same way.
    let (box_w, box_h) = if swaps_axes(orientation) {
        (height, width)
    } else {
        (width, height)
    };
    let has_alpha = image.color().has_alpha();
    let (src_w, src_h) = (image.width(), image.height());
    let plan = scale_plan(src_w, src_h, box_w, box_h, fit);

    let pixels = if has_alpha {
        image.into_rgba8().into_raw()
    } else {
        image.into_rgb8().into_raw()
    };
    let pixel_type = if has_alpha {
        fir::PixelType::U8x4
    } else {
        fir::PixelType::U8x3
    };

    let (out_w, out_h, out) = if plan.is_identity(src_w, src_h) {
        (src_w, src_h, pixels)
    } else {
        let src = fir::images::ImageRef::new(src_w, src_h, &pixels, pixel_type)
            .map_err(|err| anyhow!("bad image buffer: {err}"))?;
        let mut dst = fir::images::Image::new(plan.out_width, plan.out_height, pixel_type);
        let options = fir::ResizeOptions::new()
            .resize_alg(resize_alg(plan.crop_width, plan.out_width))
            .crop(plan.crop_x, plan.crop_y, plan.crop_width, plan.crop_height);
        fir::Resizer::new()
            .resize(&src, &mut dst, &options)
            .map_err(|err| anyhow!("cannot resize the image: {err}"))?;
        (plan.out_width, plan.out_height, dst.into_vec())
    };

    if orientation == Orientation::NoTransforms {
        return Ok(DecodedImage {
            width: out_w,
            height: out_h,
            has_alpha,
            data: if has_alpha { out } else { rgbx(&out) },
        });
    }
    let mut image = if has_alpha {
        DynamicImage::ImageRgba8(
            ImageBuffer::from_raw(out_w, out_h, out).context("bad RGBA buffer")?,
        )
    } else {
        DynamicImage::ImageRgb8(ImageBuffer::from_raw(out_w, out_h, out).context("bad RGB buffer")?)
    };
    image.apply_orientation(orientation);
    let (width, height) = (image.width(), image.height());
    let data = if has_alpha {
        image.into_rgba8().into_raw()
    } else {
        rgbx(&image.into_rgb8().into_raw())
    };
    Ok(DecodedImage {
        width,
        height,
        has_alpha,
        data,
    })
}

/// Lanczos3 for every resize, but a big reduction (a 24 MP photo into a
/// wall thumbnail) first averages blocks of pixels (super-sampling): the
/// convolution then runs on a few source pixels per output pixel instead of
/// dozens, several times faster, with no visible difference.
fn resize_alg(src_width: f64, out_width: u32) -> fir::ResizeAlg {
    let filter = fir::FilterType::Lanczos3;
    if src_width >= f64::from(out_width) * 4.0 {
        fir::ResizeAlg::SuperSampling(filter, 2)
    } else {
        fir::ResizeAlg::Convolution(filter)
    }
}

/// Tightly packed RGB as RGBX (opaque).
fn rgbx(rgb: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(rgb.len() / 3 * 4);
    for &[r, g, b] in rgb.as_chunks::<3>().0 {
        out.extend_from_slice(&[r, g, b, 255]);
    }
    out
}

/// Why a photo could not be loaded (already logged by the loader).
#[derive(Debug, Clone)]
pub struct LoadError {
    pub path: Arc<Path>,
    pub message: String,
}

impl fmt::Display for LoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.path.display(), self.message)
    }
}

impl std::error::Error for LoadError {}

type Callback = Box<dyn FnOnce(Result<gdk::Texture, LoadError>)>;

/// Main-thread photo loader with a small LRU cache. Cheap to clone.
///
/// Must be created and used on the GTK main thread (it spawns a local
/// future). Callbacks always run later from the main loop, never inside
/// [`Loader::load`].
#[derive(Clone)]
pub struct Loader {
    inner: Rc<Inner>,
}

struct Inner {
    pool: rayon::ThreadPool,
    cache: RefCell<Lru>,
    pending: RefCell<HashMap<LoadRequest, Vec<Callback>>>,
    failed: RefCell<HashSet<Arc<Path>>>,
}

/// Tiny LRU: most recently used at the end.
struct Lru {
    capacity: usize,
    entries: Vec<(LoadRequest, gdk::Texture)>,
}

impl Lru {
    fn get(&mut self, key: &LoadRequest) -> Option<gdk::Texture> {
        let index = self.entries.iter().position(|(k, _)| k == key)?;
        let entry = self.entries.remove(index);
        let texture = entry.1.clone();
        self.entries.push(entry);
        Some(texture)
    }

    fn insert(&mut self, key: LoadRequest, texture: gdk::Texture) {
        self.entries.retain(|(k, _)| *k != key);
        self.entries.push((key, texture));
        self.trim();
    }

    fn trim(&mut self) {
        let excess = self.entries.len().saturating_sub(self.capacity);
        self.entries.drain(..excess);
    }
}

impl fmt::Debug for Loader {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Loader")
            .field("cached", &self.inner.cache.borrow().entries.len())
            .field("pending", &self.inner.pending.borrow().len())
            .finish()
    }
}

/// Textures kept per monitor (the style holds the visible ones on top).
pub const CACHE_PER_MONITOR: usize = 3;

impl Loader {
    /// A loader keeping at most `cache_capacity` finished textures.
    pub fn new(cache_capacity: usize) -> Self {
        // Decoding a big photo needs a few hundred MB at peak: a few threads
        // are plenty and keep the desktop responsive.
        let threads = std::thread::available_parallelism()
            .map_or(2, |n| n.get().saturating_sub(1))
            .clamp(1, 3);
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(threads)
            .thread_name(|i| format!("yss-decode-{i}"))
            .build()
            .or_else(|_| rayon::ThreadPoolBuilder::new().num_threads(1).build())
            .expect("cannot create a decoding thread");
        Self {
            inner: Rc::new(Inner {
                pool,
                cache: RefCell::new(Lru {
                    capacity: cache_capacity,
                    entries: Vec::new(),
                }),
                pending: RefCell::new(HashMap::new()),
                failed: RefCell::new(HashSet::new()),
            }),
        }
    }

    /// Changes the cache size (e.g. when monitors come and go).
    pub fn set_cache_capacity(&self, capacity: usize) {
        let mut cache = self.inner.cache.borrow_mut();
        cache.capacity = capacity;
        cache.trim();
    }

    /// Drops every cached texture.
    pub fn clear_cache(&self) {
        self.inner.cache.borrow_mut().entries.clear();
    }

    /// Loads `request` and calls `callback` on the main loop with the
    /// texture (from the cache if possible) or the error.
    pub fn load(
        &self,
        request: LoadRequest,
        callback: impl FnOnce(Result<gdk::Texture, LoadError>) + 'static,
    ) {
        self.start(request, Some(Box::new(callback)));
    }

    /// Starts loading `request` into the cache without waiting for it.
    pub fn prefetch(&self, request: LoadRequest) {
        self.start(request, None);
    }

    /// Number of loads in progress.
    pub fn pending(&self) -> usize {
        self.inner.pending.borrow().len()
    }

    fn start(&self, request: LoadRequest, callback: Option<Callback>) {
        if self.inner.failed.borrow().contains(&request.path) {
            if let Some(callback) = callback {
                let error = LoadError {
                    path: Arc::clone(&request.path),
                    message: "failed before".into(),
                };
                glib::idle_add_local_once(move || callback(Err(error)));
            }
            return;
        }
        if let Some(texture) = self.inner.cache.borrow_mut().get(&request) {
            if let Some(callback) = callback {
                glib::idle_add_local_once(move || callback(Ok(texture)));
            }
            return;
        }
        {
            let mut pending = self.inner.pending.borrow_mut();
            if let Some(waiters) = pending.get_mut(&request) {
                waiters.extend(callback);
                return;
            }
            pending.insert(request.clone(), callback.into_iter().collect());
        }

        let (tx, rx) = futures_channel::oneshot::channel();
        let job = request.clone();
        self.inner.pool.spawn(move || {
            let started = Instant::now();
            let result = decode(&job).map_err(|err| format!("{err:#}"));
            if let Ok(image) = &result {
                log::debug!(
                    "decoded {} → {}×{} in {:?}",
                    job.path.display(),
                    image.width,
                    image.height,
                    started.elapsed()
                );
            }
            // The receiver is gone if the screensaver already closed.
            let _ = tx.send(result);
        });

        let weak: Weak<Inner> = Rc::downgrade(&self.inner);
        glib::spawn_future_local(async move {
            let Ok(result) = rx.await else { return };
            if let Some(inner) = weak.upgrade() {
                inner.finish(request, result);
            }
        });
    }
}

impl Inner {
    fn finish(&self, request: LoadRequest, result: Result<DecodedImage, String>) {
        let waiters = self
            .pending
            .borrow_mut()
            .remove(&request)
            .unwrap_or_default();
        let result = match result {
            Ok(image) => {
                let texture = image.into_texture();
                self.cache.borrow_mut().insert(request, texture.clone());
                Ok(texture)
            }
            Err(message) => {
                log::warn!("skipping photo {}: {message}", request.path.display());
                self.failed.borrow_mut().insert(Arc::clone(&request.path));
                Err(LoadError {
                    path: request.path,
                    message,
                })
            }
        };
        for waiter in waiters {
            waiter(result.clone());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encode(image: &DynamicImage, format: image::ImageFormat) -> Vec<u8> {
        let mut out = Cursor::new(Vec::new());
        image.write_to(&mut out, format).unwrap();
        out.into_inner()
    }

    #[test]
    fn contain_downscales_png() {
        let img =
            DynamicImage::ImageRgb8(ImageBuffer::from_pixel(400, 200, image::Rgb([200, 10, 10])));
        let data = encode(&img, image::ImageFormat::Png);
        let out = decode_bytes(&data, 100, 100, Fit::Contain).unwrap();
        assert_eq!((out.width, out.height, out.has_alpha), (100, 50, false));
        assert_eq!(out.data.len(), 100 * 50 * 4);
        // Colour survives the resize.
        assert!(out.data[..3]
            .iter()
            .zip([200u8, 10, 10])
            .all(|(a, b)| a.abs_diff(b) <= 2));
    }

    #[test]
    fn cover_keeps_alpha() {
        let img = DynamicImage::ImageRgba8(ImageBuffer::from_pixel(
            300,
            300,
            image::Rgba([0, 0, 255, 128]),
        ));
        let data = encode(&img, image::ImageFormat::Png);
        let out = decode_bytes(&data, 160, 90, Fit::Cover).unwrap();
        assert!(out.has_alpha);
        // Cover keeps at most 1.5× the box on the cropped axis.
        assert_eq!((out.width, out.height), (160, 135));
        assert_eq!(out.data.len(), 160 * 135 * 4);
    }

    #[test]
    fn small_images_are_not_upscaled() {
        let img = DynamicImage::ImageRgb8(ImageBuffer::from_pixel(64, 48, image::Rgb([1, 2, 3])));
        let data = encode(&img, image::ImageFormat::Jpeg);
        let out = decode_bytes(&data, 1920, 1080, Fit::Contain).unwrap();
        assert_eq!((out.width, out.height), (64, 48));
    }

    #[test]
    fn corrupt_data_is_an_error() {
        assert!(decode_bytes(b"definitely not an image", 100, 100, Fit::Contain).is_err());
        let img = DynamicImage::ImageRgb8(ImageBuffer::from_pixel(64, 48, image::Rgb([1, 2, 3])));
        let mut data = encode(&img, image::ImageFormat::Jpeg);
        data.truncate(data.len() / 3);
        assert!(decode_bytes(&data, 100, 100, Fit::Contain).is_err());
    }

    #[test]
    fn missing_file_is_an_error() {
        let request = LoadRequest::new(
            Arc::from(Path::new("/nonexistent/x.jpg")),
            (10, 10),
            Fit::Cover,
        );
        assert!(decode(&request).is_err());
    }

    #[test]
    fn no_exif_means_no_transform() {
        let img = DynamicImage::ImageRgb8(ImageBuffer::from_pixel(8, 8, image::Rgb([1, 2, 3])));
        assert_eq!(
            exif_orientation(&encode(&img, image::ImageFormat::Png)),
            Orientation::NoTransforms
        );
        assert_eq!(exif_orientation(b"junk"), Orientation::NoTransforms);
    }

    /// A JPEG with an APP1/EXIF segment saying "rotate 90° clockwise".
    fn jpeg_with_orientation(jpeg: &[u8], orientation: u16) -> Vec<u8> {
        // TIFF header (little endian) + IFD0 with a single Orientation entry.
        let mut tiff = Vec::new();
        tiff.extend_from_slice(b"II*\0");
        tiff.extend_from_slice(&8u32.to_le_bytes());
        tiff.extend_from_slice(&1u16.to_le_bytes());
        tiff.extend_from_slice(&0x0112u16.to_le_bytes()); // Orientation
        tiff.extend_from_slice(&3u16.to_le_bytes()); // SHORT
        tiff.extend_from_slice(&1u32.to_le_bytes());
        tiff.extend_from_slice(&orientation.to_le_bytes());
        tiff.extend_from_slice(&[0, 0]);
        tiff.extend_from_slice(&0u32.to_le_bytes()); // no next IFD
        let mut app1 = b"Exif\0\0".to_vec();
        app1.extend_from_slice(&tiff);
        let len = u16::try_from(app1.len() + 2).unwrap();
        let mut out = jpeg[..2].to_vec(); // SOI
        out.extend_from_slice(&[0xFF, 0xE1]);
        out.extend_from_slice(&len.to_be_bytes());
        out.extend_from_slice(&app1);
        out.extend_from_slice(&jpeg[2..]);
        out
    }

    #[test]
    fn exif_rotation_is_applied() {
        let img = DynamicImage::ImageRgb8(ImageBuffer::from_pixel(80, 40, image::Rgb([9, 9, 9])));
        let data = jpeg_with_orientation(&encode(&img, image::ImageFormat::Jpeg), 6);
        assert_eq!(exif_orientation(&data), Orientation::Rotate90);
        // Stored 80×40, shown 40×80; fit in 20×20 → 10×20.
        let out = decode_bytes(&data, 20, 20, Fit::Contain).unwrap();
        assert_eq!((out.width, out.height), (10, 20));
        // Cover in a 100×10 box: stored orientation is planned against 10×100.
        let out = decode_bytes(&data, 100, 10, Fit::Cover).unwrap();
        assert_eq!((out.width, out.height), (40, 15));
    }
}
