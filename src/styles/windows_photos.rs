//! Photos (Windows 11): modelled on the Windows 11 Photos slideshow. Each
//! photo fills the screen and slowly zooms in while it is shown; photos
//! change either with a cross-fade or with a soft wipe from the right (a
//! feathered edge sweeps across while the new photo slides in a little).
//! Portraits and panoramas share the slide with other photos, like in
//! Classic, so there are no black bars.

use anyhow::Result;

use crate::saver::geometry::MAX_PANEL_PHOTOS;

use super::{
    Easing, Fit, Layout, Motion, Slideshow, SlideshowConfig, Style, StyleContext, Transitions,
};

pub const CONFIG: SlideshowConfig = SlideshowConfig {
    id: "windows_photos",
    fit: Fit::Cover,
    display: 4.5,
    fade: 0.9,
    fade_easing: Easing::InOutSine,
    motion: Some(Motion {
        zoom_min: 1.0,
        zoom_max: 1.12,
        pan: 0.25,
        easing: Easing::Linear,
        zoom_in_only: true,
    }),
    layout: Layout::Panels {
        max: MAX_PANEL_PHOTOS,
    },
    transitions: Transitions::Mixed { wipe: 0.6 },
    wipe: 1.2,
};

pub fn new(ctx: &StyleContext) -> Result<Box<dyn Style>> {
    Slideshow::boxed(CONFIG, ctx)
}
