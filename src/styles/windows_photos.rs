//! Photos (Windows 11): screen-filling photos with a long cross-fade and a
//! gentle, eased pan/zoom. Portraits and panoramas share the slide with
//! other photos, like in Classic.

use anyhow::Result;

use crate::saver::geometry::MAX_PANEL_PHOTOS;

use super::{Easing, Fit, Layout, Motion, Slideshow, SlideshowConfig, Style, StyleContext};

pub const CONFIG: SlideshowConfig = SlideshowConfig {
    id: "windows_photos",
    fit: Fit::Cover,
    display: 8.0,
    fade: 2.0,
    fade_easing: Easing::InOutCubic,
    motion: Some(Motion {
        zoom_min: 1.0,
        zoom_max: 1.06,
        pan: 0.5,
        easing: Easing::InOutSine,
    }),
    layout: Layout::Panels {
        max: MAX_PANEL_PHOTOS,
    },
};

pub fn new(ctx: &StyleContext) -> Result<Box<dyn Style>> {
    Slideshow::boxed(CONFIG, ctx)
}
