//! Photos (Windows 11): modelled on the Windows 11 Photos slideshow. Each
//! photo fills its space and moves while it is shown, with a movement
//! picked at random (zoom in, zoom out, a pan sideways or up/down, or a
//! diagonal zoom). Slides change with a cross-fade, a soft wipe (a feathered
//! edge sweeps across while the new slide slides in a little) or a push,
//! from any side, lasting 1 to 4 seconds at random. About half the slides
//! are collages (one large photo with two or three small ones, or a 2 × 2
//! grid); portraits and panoramas share the slide with other photos, like
//! in Classic, so there are no black bars.

use anyhow::Result;

use crate::saver::geometry::MAX_PANEL_PHOTOS;

use super::{
    Easing, Effects, Fit, Layout, Motion, Slideshow, SlideshowConfig, Style, StyleContext,
    Transitions,
};

pub const CONFIG: SlideshowConfig = SlideshowConfig {
    id: "windows_photos",
    fit: Fit::Cover,
    display: 4.5,
    fade: 0.9,
    fade_easing: Easing::InOutSine,
    motion: Some(Motion {
        zoom_min: 1.0,
        zoom_max: 1.15,
        pan: 0.25,
        easing: Easing::Linear,
        effects: Effects::Varied,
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
    transition_range: Some((1.0, 4.0)),
};

pub fn new(ctx: &StyleContext) -> Result<Box<dyn Style>> {
    Slideshow::boxed(CONFIG, ctx)
}
