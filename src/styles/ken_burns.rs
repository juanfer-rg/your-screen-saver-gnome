//! Ken Burns: screen-filling photos, each with its own slow movement picked
//! at random (zoom in, zoom out, a pan sideways or up/down, or a diagonal
//! zoom, between 1.0 and 1.15), cross-faded. Portraits and panoramas share the slide with
//! other photos (each one moving inside its own tile) instead of being
//! cropped hard.

use anyhow::Result;

use crate::saver::geometry::MAX_PANEL_PHOTOS;

use super::{
    Easing, Effects, Fit, Layout, Motion, Slideshow, SlideshowConfig, Style, StyleContext,
    Transitions,
};

pub const CONFIG: SlideshowConfig = SlideshowConfig {
    id: "ken_burns",
    fit: Fit::Cover,
    display: 7.0,
    fade: 1.6,
    fade_easing: Easing::InOutSine,
    motion: Some(Motion {
        zoom_min: 1.0,
        zoom_max: 1.15,
        pan: 0.9,
        easing: Easing::Linear,
        effects: Effects::Varied,
    }),
    layout: Layout::Panels {
        max: MAX_PANEL_PHOTOS,
    },
    transitions: Transitions::Fade,
    wipe: 0.0,
    mosaic: 0.0,
    transition_range: None,
};

pub fn new(ctx: &StyleContext) -> Result<Box<dyn Style>> {
    Slideshow::boxed(CONFIG, ctx)
}
