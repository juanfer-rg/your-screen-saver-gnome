//! Classic: photos cross-faded one slide at a time, without motion. Photos
//! whose shape does not match the screen (portraits, panoramas) share the
//! slide with others, side by side or stacked, so there are no black bars.

use anyhow::Result;

use crate::saver::geometry::MAX_PANEL_PHOTOS;

use super::{
    Easing, Fit, Layout, Slideshow, SlideshowConfig, Style, StyleContext, Transitions, CLASSIC,
};

pub const CONFIG: SlideshowConfig = SlideshowConfig {
    id: CLASSIC,
    fit: Fit::Cover,
    display: 6.0,
    fade: 1.2,
    fade_easing: Easing::InOutSine,
    motion: None,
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
