//! Ken Burns: screen-filling photos with a slow zoom (1.0 ↔ 1.15) and a
//! random pan, cross-faded.

use anyhow::Result;

use super::{Easing, Fit, Layout, Motion, Slideshow, SlideshowConfig, Style, StyleContext};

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
    }),
    layout: Layout::Single,
};

pub fn new(ctx: &StyleContext) -> Result<Box<dyn Style>> {
    Slideshow::boxed(CONFIG, ctx)
}
