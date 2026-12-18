//! How pointer, wheel, trackpad and pinch input moves the camera, with the
//! same feel as the `MapLibre` GL map it replaces.

use gpui::{PinchEvent, ScrollDelta, ScrollEvent, TouchPhase};
use turnout_core::map_camera::ZoomLimits;

/// Zoom levels per wheel notch.
pub const WHEEL_ZOOM_PER_LINE: f64 = 0.25;
/// Zoom levels per pixel of precise (trackpad or smooth wheel) scrolling,
/// derived from GL JS's default zoom rate.
pub const PRECISE_ZOOM_PER_PX: f64 = 0.0072;
/// Zoom change of a double click (shift zooms out).
pub const DOUBLE_CLICK_ZOOM: f64 = 1.0;
/// Zoom change of the +/- buttons and keys.
pub const BUTTON_ZOOM: f64 = 1.0;
/// Pan distance of an arrow key, in logical pixels.
pub const KEY_PAN_PX: f64 = 100.0;
pub const ZOOM_LIMITS: ZoomLimits = ZoomLimits {
    min: 1.0,
    max: 21.0,
};

/// The zoom change, in levels, of one scroll event (positive zooms in).
#[must_use]
pub fn scroll_zoom(event: &ScrollEvent) -> f64 {
    match event.delta {
        ScrollDelta::Lines(lines) => f64::from(lines.y) * WHEEL_ZOOM_PER_LINE,
        ScrollDelta::Pixels(pixels) => f64::from(f32::from(pixels.y)) * PRECISE_ZOOM_PER_PX,
    }
}

/// Turns pinch events into zoom changes. macOS and Windows report each event's
/// relative change; X11 and Wayland report the absolute scale since the gesture
/// began, minus the previous one.
#[derive(Debug, Clone, Copy)]
pub struct Pinch {
    cumulative: bool,
    scale: f64,
}

impl Pinch {
    /// For the platform the app runs on.
    #[must_use]
    pub fn native() -> Self {
        Self::new(cfg!(any(target_os = "linux", target_os = "freebsd")))
    }

    #[must_use]
    pub fn new(cumulative: bool) -> Self {
        Self {
            cumulative,
            scale: 1.0,
        }
    }

    /// The zoom change, in levels, of one pinch event.
    pub fn zoom(&mut self, event: &PinchEvent) -> f64 {
        if event.phase == TouchPhase::Started {
            self.scale = 1.0;
        }
        let delta = f64::from(event.delta);
        let factor = if self.cumulative {
            let next = self.scale + delta;
            let factor = next / self.scale;
            self.scale = next;
            factor
        } else {
            1.0 + delta
        };
        if factor > 0.0 && factor.is_finite() {
            factor.log2()
        } else {
            0.0
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{point, px};

    fn pinch(delta: f32, phase: TouchPhase) -> PinchEvent {
        PinchEvent {
            delta,
            phase,
            ..PinchEvent::default()
        }
    }

    #[test]
    fn relative_pinch_deltas_multiply() {
        let mut pinch_state = Pinch::new(false);
        let total: f64 = [0.1, 0.1, -0.05]
            .iter()
            .map(|&d| pinch_state.zoom(&pinch(d, TouchPhase::Moved)))
            .sum();
        let expected = (1.1f64 * 1.1 * 0.95).log2();
        assert!((total - expected).abs() < 1e-6, "{total} vs {expected}");
    }

    #[test]
    fn cumulative_pinch_deltas_add_up_to_the_absolute_scale() {
        let mut pinch_state = Pinch::new(true);
        let events = [
            pinch(0.0, TouchPhase::Started),
            pinch(0.5, TouchPhase::Moved),
            pinch(0.5, TouchPhase::Moved),
            pinch(-1.0, TouchPhase::Moved),
        ];
        let zooms: Vec<f64> = events.iter().map(|e| pinch_state.zoom(e)).collect();
        let total: f64 = zooms[..3].iter().sum();
        assert!(
            (total - 2.0f64.log2()).abs() < 1e-6,
            "scale 2 after +0.5 +0.5"
        );
        let all: f64 = zooms.iter().sum();
        assert!(all.abs() < 1e-6, "back to scale 1");
    }

    #[test]
    fn wheel_lines_and_trackpad_pixels_map_to_zoom() {
        let wheel = ScrollEvent {
            delta: ScrollDelta::Lines(point(0.0, 2.0)),
            ..ScrollEvent::default()
        };
        assert!((scroll_zoom(&wheel) - 0.5).abs() < 1e-9);
        let trackpad = ScrollEvent {
            delta: ScrollDelta::Pixels(point(px(0.0), px(-100.0))),
            ..ScrollEvent::default()
        };
        assert!((scroll_zoom(&trackpad) + 0.72).abs() < 1e-6);
    }
}
