//! What the automation commands' replies and arguments share
//! (docs/adr/2026-11-17-console-command-conventions.md): the `screen` a coordinate is read
//! against, normalized coordinates, and refusals that name their cause.

use bevy::{prelude::*, window::PrimaryWindow};
use serde_json::{json, Value};

/// The primary window in logical pixels, the space `/click_at`, `/entity_screen_position` and the
/// pointer ray use, and its scale: a screenshot's pixels are `scale` times as many.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Screen {
    pub width: f32,
    pub height: f32,
    pub scale: f32,
}

impl Screen {
    pub fn of(window: &Window) -> Self {
        Self {
            width: window.width(),
            height: window.height(),
            scale: window.scale_factor(),
        }
    }

    /// The primary window's, if there is one.
    pub fn primary(windows: &Query<&Window, With<PrimaryWindow>>) -> Option<Self> {
        windows.single().ok().map(Self::of)
    }

    /// `{"width", "height", "scale"}`, as every reply that carries a coordinate carries it.
    pub fn to_json(&self) -> Value {
        json!({
            "width": round(self.width),
            "height": round(self.height),
            "scale": round(self.scale),
        })
    }

    /// A normalized point (0 to 1 from the top left) in logical pixels, kept inside the window:
    /// 1 is its last pixel, not the one past it, where nothing would take a click.
    pub fn to_pixels(&self, normalized: Vec2) -> Vec2 {
        let size = Vec2::new(self.width, self.height);
        (normalized * size).min(size - 1.0).max(Vec2::ZERO)
    }

    /// A point in logical pixels, normalized (0 to 1 from the top left).
    pub fn to_normalized(&self, pixels: Vec2) -> Vec2 {
        pixels / Vec2::new(self.width, self.height)
    }
}

/// A normalized point, refused outside 0 to 1.
pub fn normalized_point(x: f32, y: f32) -> Result<Vec2, String> {
    if (0.0..=1.0).contains(&x) && (0.0..=1.0).contains(&y) {
        Ok(Vec2::new(x, y))
    } else {
        Err(format!(
            "normalized coordinates run from 0 to 1 from the top left; got ({x}, {y})"
        ))
    }
}

/// A three-number flag (`--position X Y Z`, declared with `num_args = 3`, so clap has given it
/// exactly three) as a point, or `None` when the flag is not given.
pub fn point_flag(values: &Option<Vec<f32>>) -> Option<[f32; 3]> {
    values.as_deref().map(|v| [v[0], v[1], v[2]])
}

/// Hundredths, finer than anything a click or a scene can tell, so replies stay short.
pub fn round(v: f32) -> f64 {
    (f64::from(v) * 100.0).round() / 100.0
}

/// Ten-thousandths, for normalized coordinates: a hundredth of a pixel on a 10000-pixel screen.
pub fn round_fine(v: f32) -> f64 {
    (f64::from(v) * 10000.0).round() / 10000.0
}

/// A refusal: the command did nothing, and says why and what stood in the way. Sent as the failed
/// reply's text, `{"refused": reason, "cause": {...}}`, the cause naming the input, holder or
/// entity that refused.
pub fn refusal(reason: impl Into<String>, cause: Option<Value>) -> String {
    let mut reply = json!({ "refused": reason.into() });
    if let Some(cause) = cause {
        reply["cause"] = cause;
    }
    reply.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refusal_names_its_cause() {
        let text = refusal(
            "a capture is already in progress",
            Some(json!({"holder": "screenshot"})),
        );
        let value: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(value["refused"], "a capture is already in progress");
        assert_eq!(value["cause"]["holder"], "screenshot");
        let bare: Value = serde_json::from_str(&refusal("busy", None)).unwrap();
        assert_eq!(bare, json!({"refused": "busy"}));
    }

    const SCREEN: Screen = Screen {
        width: 1280.0,
        height: 720.0,
        scale: 2.0,
    };

    #[test]
    fn normalized_points_scale_to_the_window_and_back() {
        assert_eq!(
            SCREEN.to_pixels(Vec2::new(0.5, 0.25)),
            Vec2::new(640.0, 180.0)
        );
        assert_eq!(SCREEN.to_pixels(Vec2::ONE), Vec2::new(1279.0, 719.0));
        assert_eq!(SCREEN.to_pixels(Vec2::ZERO), Vec2::ZERO);
        assert_eq!(
            SCREEN.to_normalized(Vec2::new(640.0, 180.0)),
            Vec2::new(0.5, 0.25)
        );
        assert_eq!(
            SCREEN.to_json(),
            json!({"width": 1280.0, "height": 720.0, "scale": 2.0})
        );
    }

    #[test]
    fn a_normalized_point_off_the_window_is_refused() {
        assert_eq!(normalized_point(0.0, 1.0), Ok(Vec2::new(0.0, 1.0)));
        assert!(normalized_point(1.5, 0.5).is_err());
        assert!(normalized_point(0.5, -0.1).is_err());
        assert!(normalized_point(f32::NAN, 0.5).is_err());
    }
}
