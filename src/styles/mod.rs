//! Screensaver styles: the [`Style`] trait, the registry of style ids and
//! the [`StyleRunner`] that falls back to Classic when a style fails.
//!
//! # Contract
//!
//! The engine runs one style instance per monitor, on the GTK main thread,
//! and drives it once per frame:
//!
//! 1. It delivers photos that finished loading with [`Style::on_photo`].
//! 2. It asks [`Style::photos_needed`] how many *more* photos the style
//!    wants now. The engine subtracts the photos it has already requested
//!    for this style and not yet delivered, so the style does not need to
//!    count those itself; it just reports what its own state is missing.
//!    Requested photos arrive some frames later (decoding takes time), in
//!    any order, and possibly fewer than asked (no photos configured, or
//!    every remaining one failed). A photo can repeat when the source has
//!    fewer photos than the style wants.
//! 3. It calls [`Style::advance`] with the current time; the style fills the
//!    [`Scene`] that the canvas then draws. No other drawing API exists:
//!    styles never touch widgets, so there is no relayout per frame.
//!
//! Photos are prepared as [`Style::photo_spec`] says (fit and size relative
//! to the monitor), but a style must work with any texture size: it always
//! computes rectangles from `photo.width()`/`photo.height()` (after a
//! fallback, a style may receive photos prepared for the previous one, and
//! small source photos are never upscaled by the loader).
//!
//! Time (`now`) is in seconds since the screensaver started, from the frame
//! clock: monotonic, the same for every call in a frame. Durations should be
//! divided by [`StyleContext::speed`] (`Speed::factor()`: slow 0.6, medium
//! 1.0, fast 1.6).
//!
//! Multi-photo styles (wall, tiles, prints…) fit this contract unchanged:
//! return e.g. 12 from `photos_needed` at first, then 1 whenever a tile is
//! about to change, ask for small textures through `photo_spec`, and keep as
//! many [`Photo`]s as they display. Drop the ones no longer shown so their
//! memory is freed.
//!
//! Errors: any method may return an error (or panic); the [`StyleRunner`]
//! logs it and replaces the style with Classic for the rest of the session.

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::Path;
use std::sync::Arc;

use anyhow::Result;
use gtk::gdk;
use gtk::prelude::*;

pub use crate::saver::easing::Easing;
pub use crate::saver::geometry::{Fit, Rect};
pub use crate::saver::scene::{FadeMask, Scene, SceneItem, Shadow, Viewport};

mod classic;
mod common;
mod cube;
mod floating;
mod ken_burns;
mod masonry;
mod photo_wall;
mod shifting_tiles;
mod slideshow;
mod sliding_panels;
mod tunnel;
mod vintage_prints;
mod windows_photos;

pub use slideshow::{
    Effect, Effects, Layout, Motion, Side, Slideshow, SlideshowConfig, Transition, Transitions,
};

/// A loaded photo, ready to draw.
#[derive(Debug, Clone)]
pub struct Photo {
    pub texture: gdk::Texture,
    pub path: Arc<Path>,
}

impl Photo {
    pub fn new(texture: gdk::Texture, path: Arc<Path>) -> Self {
        Self { texture, path }
    }

    /// Texture width in pixels.
    pub fn width(&self) -> f32 {
        self.texture.width() as f32
    }

    /// Texture height in pixels.
    pub fn height(&self) -> f32 {
        self.texture.height() as f32
    }
}

/// How the loader should prepare photos for a style.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PhotoSpec {
    pub fit: Fit,
    /// Size of the box the photo is fitted into, relative to the monitor
    /// (1.0 = full screen; e.g. 0.25 for wall thumbnails).
    pub scale: f32,
}

impl PhotoSpec {
    /// Whole photo, screen sized.
    pub const SCREEN_CONTAIN: Self = Self {
        fit: Fit::Contain,
        scale: 1.0,
    };
    /// Screen-filling photo.
    pub const SCREEN_COVER: Self = Self {
        fit: Fit::Cover,
        scale: 1.0,
    };

    /// Box in device pixels for a monitor with `viewport`.
    pub fn target_size(&self, viewport: &Viewport) -> (u32, u32) {
        let (w, h) = viewport.device_size();
        let s = f64::from(self.scale.clamp(0.01, 4.0));
        (
            ((f64::from(w) * s).round() as u32).max(1),
            ((f64::from(h) * s).round() as u32).max(1),
        )
    }
}

/// What a style gets when it is created.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StyleContext {
    pub viewport: Viewport,
    /// `Speed::factor()`: divide durations by it.
    pub speed: f64,
    /// This monitor's place in the cycle, `0..1` (monitor index / number
    /// of monitors). Styles shift their schedule by it so that every screen
    /// changes at its own moment instead of all at once.
    pub phase: f64,
}

impl StyleContext {
    pub fn new(viewport: Viewport, speed: f64) -> Self {
        let speed = if speed.is_finite() && speed > 0.0 {
            speed
        } else {
            1.0
        };
        Self {
            viewport,
            speed,
            phase: 0.0,
        }
    }

    /// Sets [`Self::phase`] (wrapped into `0..1`).
    pub fn with_phase(mut self, phase: f64) -> Self {
        self.phase = if phase.is_finite() {
            phase.rem_euclid(1.0)
        } else {
            0.0
        };
        self
    }
}

/// A screensaver style. See the module docs for the contract.
pub trait Style {
    /// Registry id (e.g. `"classic"`).
    fn id(&self) -> &'static str;

    /// How photos should be decoded for this style. May change over time
    /// (it is read before every request).
    fn photo_spec(&self) -> PhotoSpec;

    /// How many more photos the style wants now (not counting the ones
    /// already requested). Called every frame, so keep it cheap.
    fn photos_needed(&self, now: f64) -> usize;

    /// A photo arrived. The style may also receive photos it did not ask for
    /// (after a fallback): keep them or drop them.
    fn on_photo(&mut self, photo: Photo, now: f64) -> Result<()>;

    /// Advances the animation to `now` and fills `scene` (usually after
    /// [`Scene::clear`]).
    fn advance(&mut self, now: f64, scene: &mut Scene) -> Result<()>;

    /// The drawing area changed size or scale.
    fn resize(&mut self, viewport: Viewport) -> Result<()> {
        let _ = viewport;
        Ok(())
    }
}

/// Builds a style.
pub type Constructor = fn(&StyleContext) -> Result<Box<dyn Style>>;

/// A registry entry.
#[derive(Debug, Clone, Copy)]
pub struct StyleInfo {
    pub id: &'static str,
    /// `None` = reserved id, not implemented yet (falls back to Classic).
    constructor: Option<Constructor>,
}

impl StyleInfo {
    pub fn is_implemented(&self) -> bool {
        self.constructor.is_some()
    }
}

/// The fallback style.
pub const CLASSIC: &str = "classic";

/// Every style id, in the order the preferences list them. A new style id
/// can be reserved with `constructor: None` (it falls back to Classic).
static REGISTRY: &[StyleInfo] = &[
    StyleInfo {
        id: CLASSIC,
        constructor: Some(classic::new),
    },
    StyleInfo {
        id: "ken_burns",
        constructor: Some(ken_burns::new),
    },
    StyleInfo {
        id: floating::ID,
        constructor: Some(floating::new),
    },
    StyleInfo {
        id: tunnel::ID,
        constructor: Some(tunnel::new),
    },
    StyleInfo {
        id: cube::ID,
        constructor: Some(cube::new),
    },
    StyleInfo {
        id: masonry::ID,
        constructor: Some(masonry::new),
    },
    StyleInfo {
        id: photo_wall::ID,
        constructor: Some(photo_wall::new),
    },
    StyleInfo {
        id: shifting_tiles::ID,
        constructor: Some(shifting_tiles::new),
    },
    StyleInfo {
        id: vintage_prints::ID,
        constructor: Some(vintage_prints::new),
    },
    StyleInfo {
        id: sliding_panels::ID,
        constructor: Some(sliding_panels::new),
    },
    StyleInfo {
        id: "windows_photos",
        constructor: Some(windows_photos::new),
    },
];

/// Every registered style.
pub fn registry() -> &'static [StyleInfo] {
    REGISTRY
}

/// Every style id (canonical spelling: lowercase with underscores).
pub fn ids() -> impl Iterator<Item = &'static str> {
    REGISTRY.iter().map(|info| info.id)
}

/// Canonical spelling of a style id: trimmed, lowercase, `-`/space → `_`
/// (so `"Ken-Burns"` and `"ken_burns"` are the same style), plus a few
/// aliases.
pub fn normalize_id(id: &str) -> String {
    let id: String = id
        .trim()
        .chars()
        .map(|c| match c {
            '-' | ' ' => '_',
            c => c.to_ascii_lowercase(),
        })
        .collect();
    match id.as_str() {
        "photos" | "windows" | "windows_11" | "windows11" => "windows_photos".into(),
        "kenburns" => "ken_burns".into(),
        // Removed style: whoever had it gets Classic without a warning.
        "reflections" => CLASSIC.into(),
        "pinterest" | "board" => "masonry".into(),
        _ => id,
    }
}

/// The registry entry for `id` (any spelling accepted by [`normalize_id`]).
pub fn lookup(id: &str) -> Option<&'static StyleInfo> {
    let id = normalize_id(id);
    REGISTRY.iter().find(|info| info.id == id)
}

/// The id that [`create`] will actually run for `id`.
pub fn resolve(id: &str) -> &'static str {
    match lookup(id) {
        Some(info) if info.is_implemented() => info.id,
        _ => CLASSIC,
    }
}

/// Creates the style `id`. Unknown ids, reserved ids and constructors that
/// fail all give Classic (with a log message).
pub fn create(id: &str, ctx: &StyleContext) -> Box<dyn Style> {
    match lookup(id) {
        Some(StyleInfo {
            constructor: Some(constructor),
            id: real,
        }) => match catch_unwind(|| constructor(ctx)) {
            Ok(Ok(style)) => return style,
            Ok(Err(err)) => log::error!("style {real} failed to start: {err:#}; using {CLASSIC}"),
            Err(_) => log::error!("style {real} panicked while starting; using {CLASSIC}"),
        },
        Some(info) => log::info!("style {} is not available yet; using {CLASSIC}", info.id),
        None => log::warn!("unknown style {id:?}; using {CLASSIC}"),
    }
    classic_or_blank(ctx)
}

fn classic_or_blank(ctx: &StyleContext) -> Box<dyn Style> {
    classic::new(ctx).unwrap_or_else(|err| {
        log::error!("{CLASSIC} failed to start: {err:#}");
        Box::new(Blank)
    })
}

/// Last resort when even Classic fails: a black screen (plus the clock).
struct Blank;

impl Style for Blank {
    fn id(&self) -> &'static str {
        "blank"
    }
    fn photo_spec(&self) -> PhotoSpec {
        PhotoSpec::SCREEN_CONTAIN
    }
    fn photos_needed(&self, _now: f64) -> usize {
        0
    }
    fn on_photo(&mut self, _photo: Photo, _now: f64) -> Result<()> {
        Ok(())
    }
    fn advance(&mut self, _now: f64, scene: &mut Scene) -> Result<()> {
        scene.clear();
        Ok(())
    }
}

/// Runs a style, replacing it with Classic (then with a blank screen) the
/// first time one of its methods returns an error or panics.
pub struct StyleRunner {
    style: Box<dyn Style>,
    ctx: StyleContext,
}

impl std::fmt::Debug for StyleRunner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StyleRunner")
            .field("style", &self.style.id())
            .finish()
    }
}

impl StyleRunner {
    /// Creates the style `id` (see [`create`]).
    pub fn new(id: &str, ctx: StyleContext) -> Self {
        Self::from_style(create(id, &ctx), ctx)
    }

    pub fn from_style(style: Box<dyn Style>, ctx: StyleContext) -> Self {
        Self { style, ctx }
    }

    /// Id of the style currently running.
    pub fn id(&self) -> &'static str {
        self.style.id()
    }

    pub fn photo_spec(&self) -> PhotoSpec {
        self.call(|s| Ok(s.photo_spec()))
            .unwrap_or(PhotoSpec::SCREEN_CONTAIN)
    }

    pub fn photos_needed(&mut self, now: f64) -> usize {
        self.call_mut(|s| Ok(s.photos_needed(now))).unwrap_or(0)
    }

    pub fn on_photo(&mut self, photo: Photo, now: f64) {
        // The new style gets the photo too, so a failure does not lose it.
        let retry = photo.clone();
        if self.call_mut(|s| s.on_photo(photo, now)).is_none() {
            let _ = self.call_mut(|s| s.on_photo(retry, now));
        }
    }

    pub fn advance(&mut self, now: f64, scene: &mut Scene) {
        if self.call_mut(|s| s.advance(now, scene)).is_none() {
            scene.clear();
            let _ = self.call_mut(|s| s.advance(now, scene));
        }
    }

    pub fn resize(&mut self, viewport: Viewport) {
        self.ctx.viewport = viewport;
        let _ = self.call_mut(|s| s.resize(viewport));
    }

    fn call<T>(&self, f: impl FnOnce(&dyn Style) -> Result<T>) -> Option<T> {
        match catch_unwind(AssertUnwindSafe(|| f(&*self.style))) {
            Ok(Ok(value)) => Some(value),
            _ => None,
        }
    }

    /// Runs `f`; on error or panic, falls back and returns `None`.
    fn call_mut<T>(&mut self, f: impl FnOnce(&mut dyn Style) -> Result<T>) -> Option<T> {
        match catch_unwind(AssertUnwindSafe(|| f(&mut *self.style))) {
            Ok(Ok(value)) => Some(value),
            Ok(Err(err)) => {
                self.fall_back(&format!("{err:#}"));
                None
            }
            Err(_) => {
                self.fall_back("panicked");
                None
            }
        }
    }

    fn fall_back(&mut self, reason: &str) {
        let failed = self.style.id();
        log::error!("style {failed} failed: {reason}");
        self.style = if failed == CLASSIC || failed == "blank" {
            Box::new(Blank)
        } else {
            log::warn!("falling back to {CLASSIC}");
            classic_or_blank(&self.ctx)
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::saver::geometry::MAX_PANEL_PHOTOS;
    use anyhow::bail;

    fn ctx() -> StyleContext {
        StyleContext::new(Viewport::default(), 1.0)
    }

    #[test]
    fn ids_are_canonical_and_unique() {
        let ids: Vec<_> = ids().collect();
        assert_eq!(ids.len(), 11);
        for id in &ids {
            assert_eq!(normalize_id(id), *id);
        }
        let mut sorted = ids.clone();
        sorted.sort();
        sorted.dedup();
        assert_eq!(sorted.len(), ids.len());
    }

    #[test]
    fn spellings_are_normalized() {
        assert_eq!(normalize_id("Ken-Burns"), "ken_burns");
        assert_eq!(normalize_id(" photo wall "), "photo_wall");
        assert_eq!(normalize_id("photos"), "windows_photos");
        assert_eq!(resolve("ken-burns"), "ken_burns");
        assert_eq!(resolve("WINDOWS_PHOTOS"), "windows_photos");
    }

    #[test]
    fn implemented_styles_are_created() {
        for id in [CLASSIC, "ken_burns", "windows_photos"] {
            assert!(lookup(id).unwrap().is_implemented());
            assert_eq!(create(id, &ctx()).id(), id);
        }
    }

    #[test]
    fn every_style_is_implemented() {
        for info in registry() {
            assert!(info.is_implemented(), "{}", info.id);
            assert_eq!(resolve(info.id), info.id);
            assert_eq!(create(info.id, &ctx()).id(), info.id);
        }
    }

    #[test]
    fn unknown_falls_back_to_classic() {
        assert!(lookup("nope").is_none());
        assert_eq!(resolve("nope"), CLASSIC);
        assert_eq!(create("nope", &ctx()).id(), CLASSIC);
        assert_eq!(create("", &ctx()).id(), CLASSIC);
    }

    #[test]
    fn every_style_paints_a_black_background() {
        // OLED screens: whatever no photo covers must stay off.
        let to_byte = |v: f32| (v * 255.0).round() as u8;
        for id in ids() {
            let mut sim = common::sim::Sim::new(id, Viewport::new(1920.0, 1080.0, 1.0), 1.0);
            for _ in 0..240 {
                sim.frame();
                sim.now += 1.0 / 60.0;
                let bg = sim.scene.background;
                assert_eq!(
                    [to_byte(bg.red()), to_byte(bg.green()), to_byte(bg.blue())],
                    [0, 0, 0],
                    "{id}"
                );
            }
        }
    }

    #[test]
    fn thumbnail_styles_ask_for_small_textures() {
        for id in [
            "floating",
            "photo_wall",
            "shifting_tiles",
            "vintage_prints",
            "tunnel",
            "masonry",
        ] {
            let spec = create(id, &ctx()).photo_spec();
            assert!(spec.scale <= 0.56, "{id}: {spec:?}");
        }
    }

    #[test]
    fn styles_ask_for_a_first_photo() {
        // Every slideshow queues enough photos to fill the screen with
        // portraits.
        let classic = create(CLASSIC, &ctx());
        assert_eq!(classic.photos_needed(0.0), MAX_PANEL_PHOTOS);
        assert_eq!(classic.photo_spec(), PhotoSpec::SCREEN_CONTAIN);
        for id in ["ken_burns", "windows_photos"] {
            let style = create(id, &ctx());
            assert_eq!(style.photos_needed(0.0), MAX_PANEL_PHOTOS, "{id}");
            let spec = style.photo_spec();
            // Whole photos, a bit larger than the screen for the zoom.
            assert_eq!(spec.fit, Fit::Contain, "{id}");
            assert!(spec.scale > 1.0 && spec.scale <= 1.15, "{id}: {spec:?}");
        }
    }

    #[test]
    fn photo_spec_target_size() {
        let vp = Viewport::new(1280.0, 800.0, 2.0);
        assert_eq!(PhotoSpec::SCREEN_COVER.target_size(&vp), (2560, 1600));
        let thumbs = PhotoSpec {
            fit: Fit::Cover,
            scale: 0.25,
        };
        assert_eq!(thumbs.target_size(&vp), (640, 400));
    }

    #[test]
    fn bad_speed_is_sanitized() {
        assert_eq!(StyleContext::new(Viewport::default(), 0.0).speed, 1.0);
        assert_eq!(StyleContext::new(Viewport::default(), f64::NAN).speed, 1.0);
        assert_eq!(StyleContext::new(Viewport::default(), 1.6).speed, 1.6);
        let ctx = StyleContext::new(Viewport::default(), 1.0);
        assert_eq!(ctx.with_phase(0.5).phase, 0.5);
        assert_eq!(ctx.with_phase(1.25).phase, 0.25);
        assert_eq!(ctx.with_phase(f64::NAN).phase, 0.0);
    }

    /// Fails on the first `advance` (with an error or a panic).
    struct Broken {
        panic: bool,
    }

    impl Style for Broken {
        fn id(&self) -> &'static str {
            "broken"
        }
        fn photo_spec(&self) -> PhotoSpec {
            PhotoSpec::SCREEN_COVER
        }
        fn photos_needed(&self, _now: f64) -> usize {
            5
        }
        fn on_photo(&mut self, _photo: Photo, _now: f64) -> Result<()> {
            Ok(())
        }
        fn advance(&mut self, _now: f64, scene: &mut Scene) -> Result<()> {
            scene.push_layer(1.0, Some(gdk::RGBA::WHITE));
            if self.panic {
                panic!("boom");
            }
            bail!("boom")
        }
    }

    #[test]
    fn failing_style_falls_back_to_classic() {
        for panic in [false, true] {
            let mut runner = StyleRunner::from_style(Box::new(Broken { panic }), ctx());
            assert_eq!(runner.id(), "broken");
            assert_eq!(runner.photos_needed(0.0), 5);
            let mut scene = Scene::new();
            runner.advance(0.0, &mut scene);
            assert_eq!(runner.id(), CLASSIC);
            // The half-built scene of the broken style is gone.
            assert!(scene.is_empty());
            assert_eq!(runner.photo_spec(), PhotoSpec::SCREEN_CONTAIN);
            assert_eq!(runner.photos_needed(0.0), MAX_PANEL_PHOTOS);
        }
    }

    #[test]
    fn unknown_style_runner_is_classic() {
        let runner = StyleRunner::new("whatever", ctx());
        assert_eq!(runner.id(), CLASSIC);
    }
}
