//! Classic: photos cross-faded one slide at a time, without motion, with a
//! long, gentle fade. Photos whose shape does not match the screen
//! (portraits, panoramas) share the slide with others, side by side or
//! stacked, so there are no black bars; now and then (about one slide in
//! five) a few photos come together as a collage, never the same template
//! twice in a row.

use anyhow::Result;

use crate::saver::geometry::MAX_PANEL_PHOTOS;

use super::{
    Easing, Fit, Layout, Slideshow, SlideshowConfig, Style, StyleContext, Transitions, CLASSIC,
};

pub const CONFIG: SlideshowConfig = SlideshowConfig {
    id: CLASSIC,
    fit: Fit::Cover,
    display: 6.0,
    fade: 2.0,
    fade_easing: Easing::InOutSine,
    motion: None,
    layout: Layout::Panels {
        max: MAX_PANEL_PHOTOS,
    },
    transitions: Transitions::Fade,
    wipe: 0.0,
    mosaic: 0.2,
    transition_range: None,
};

pub fn new(ctx: &StyleContext) -> Result<Box<dyn Style>> {
    Slideshow::boxed(CONFIG, ctx)
}
