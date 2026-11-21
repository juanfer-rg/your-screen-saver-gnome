//! Clock overlay: large time and a smaller date in the bottom-left corner,
//! white with a soft shadow, drawn with Pango straight into the canvas
//! snapshot (no widgets, no relayout).

use gettextrs::gettext;
use gtk::prelude::*;
use gtk::{gdk, glib, graphene, gsk, pango};

/// Time format with the 12/24-hour preference.
pub fn time_format(use_24h: bool) -> &'static str {
    if use_24h {
        "%H:%M"
    } else {
        "%-I:%M"
    }
}

/// Formats `time` for the clock: `"14:05"`, or `"2:05"` plus the AM/PM
/// marker (which may be empty in some locales) for 12-hour clocks.
pub fn format_time(time: &glib::DateTime, use_24h: bool) -> (String, String) {
    let main = time
        .format(time_format(use_24h))
        .map(String::from)
        .unwrap_or_default();
    let suffix = if use_24h {
        String::new()
    } else {
        time.format("%p").map(String::from).unwrap_or_default()
    };
    (main, suffix)
}

pub struct Clock {
    time: pango::Layout,
    date: pango::Layout,
    use_24h: bool,
    /// Unix second of the text currently shown.
    shown: i64,
    /// Viewport height the fonts were sized for.
    sized_for: f32,
}

impl std::fmt::Debug for Clock {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Clock")
            .field("text", &self.time.text())
            .field("use_24h", &self.use_24h)
            .finish()
    }
}

impl Clock {
    /// A clock using the Pango context of `widget` (font options, DPI).
    pub fn new(widget: &impl IsA<gtk::Widget>, use_24h: bool) -> Self {
        let time = widget.create_pango_layout(None);
        let date = widget.create_pango_layout(None);
        let mut clock = Self {
            time,
            date,
            use_24h,
            shown: i64::MIN,
            sized_for: 0.0,
        };
        clock.update(1080.0);
        clock
    }

    /// Refreshes the text once per second and the font size when the
    /// viewport height changes. Returns whether anything changed.
    pub fn update(&mut self, viewport_height: f32) -> bool {
        let mut changed = false;
        if viewport_height > 0.0 && (viewport_height - self.sized_for).abs() > 0.5 {
            self.sized_for = viewport_height;
            set_font(&self.time, viewport_height * 0.12, pango::Weight::Light);
            set_font(&self.date, viewport_height * 0.03, pango::Weight::Normal);
            changed = true;
        }
        let Ok(now) = glib::DateTime::now_local() else {
            return changed;
        };
        if now.to_unix() == self.shown {
            return changed;
        }
        self.shown = now.to_unix();
        let (main, suffix) = format_time(&now, self.use_24h);
        if suffix.is_empty() {
            self.time.set_text(&main);
        } else {
            let markup = format!(
                "{}<span size=\"35%\" rise=\"0\"> {}</span>",
                glib::markup_escape_text(&main),
                glib::markup_escape_text(&suffix)
            );
            self.time.set_markup(&markup);
        }
        // Translators: date under the screensaver clock, in GLib strftime
        // format (g_date_time_format), e.g. "Friday, November 20".
        let format = gettext("%A, %B %-d");
        let date = now.format(&format).map(String::from).unwrap_or_default();
        self.date.set_text(&date);
        true
    }

    /// Draws the clock in a `width` × `height` area.
    pub fn snapshot(&self, snapshot: &gtk::Snapshot, width: f32, height: f32) {
        let _ = width;
        let margin_x = height * 0.05;
        let margin_y = height * 0.055;
        let (_, time_rect) = self.time.pixel_extents();
        let (_, date_rect) = self.date.pixel_extents();
        let date_h = date_rect.height() as f32;
        let time_h = self.time.baseline() as f32 / pango::SCALE as f32;
        let date_y = height - margin_y - date_h;
        let time_y = date_y - time_h - height * 0.005;
        // Line the glyphs up with the margin (light fonts have side bearing).
        let time_x = margin_x - time_rect.x() as f32;
        let date_x = margin_x - date_rect.x() as f32 + height * 0.004;

        let white = gdk::RGBA::new(1.0, 1.0, 1.0, 0.95);
        let shadow = gsk::Shadow::new(
            gdk::RGBA::new(0.0, 0.0, 0.0, 0.55),
            0.0,
            height * 0.002,
            height * 0.012,
        );
        snapshot.push_shadow(&[shadow]);
        for (layout, x, y) in [(&self.time, time_x, time_y), (&self.date, date_x, date_y)] {
            snapshot.save();
            snapshot.translate(&graphene::Point::new(x, y));
            snapshot.append_layout(layout, &white);
            snapshot.restore();
        }
        snapshot.pop();
    }
}

fn set_font(layout: &pango::Layout, pixels: f32, weight: pango::Weight) {
    let mut font = layout.context().font_description().unwrap_or_default();
    font.set_absolute_size(f64::from(pixels.max(8.0)) * f64::from(pango::SCALE));
    font.set_weight(weight);
    layout.set_font_description(Some(&font));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_12_and_24_hours() {
        let utc = glib::TimeZone::utc();
        let t = glib::DateTime::new(&utc, 2026, 11, 20, 14, 5, 9.0).unwrap();
        assert_eq!(format_time(&t, true), ("14:05".into(), String::new()));
        let (main, _) = format_time(&t, false);
        assert_eq!(main, "2:05");
        let t = glib::DateTime::new(&utc, 2026, 11, 20, 0, 30, 0.0).unwrap();
        assert_eq!(format_time(&t, true).0, "00:30");
        assert_eq!(format_time(&t, false).0, "12:30");
    }
}
