//! Classic: the whole photo over black, one at a time, with a cross-fade.

use anyhow::Result;

use super::{Easing, Fit, Slideshow, SlideshowConfig, Style, StyleContext, CLASSIC};

pub const CONFIG: SlideshowConfig = SlideshowConfig {
    id: CLASSIC,
    fit: Fit::Contain,
    display: 6.0,
    fade: 1.2,
    fade_easing: Easing::InOutSine,
    motion: None,
};

pub fn new(ctx: &StyleContext) -> Result<Box<dyn Style>> {
    Slideshow::boxed(CONFIG, ctx)
}
