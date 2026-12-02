//! Photos (Windows 11): modelled on the Windows 11 Photos slideshow. Each
//! photo fills its space and slowly zooms in while it is shown. Slides
//! change with a cross-fade, a soft wipe (a feathered edge sweeps across
//! while the new slide slides in a little) or a push, from any side. About
//! half the slides are collages (a 2 × 2 grid, or one large photo and two
//! small ones); portraits and panoramas share the slide with other photos,
//! like in Classic, so there are no black bars.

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
    transitions: Transitions::Mixed {
        wipe: 0.4,
        push: 0.3,
    },
    wipe: 1.2,
    mosaic: 0.5,
};

pub fn new(ctx: &StyleContext) -> Result<Box<dyn Style>> {
    Slideshow::boxed(CONFIG, ctx)
}
