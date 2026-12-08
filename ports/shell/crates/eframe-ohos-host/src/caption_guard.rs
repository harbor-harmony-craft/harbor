//! Excludes HarmonyOS's overlaid native top-right title-bar buttons (`min` / `max` / `close`)
//! from egui pointer hit-testing when ArkUI runs a frameless window with system title buttons.

/// Simple axis-aligned rectangle in egui logical points.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CaptionRect {
    pub left: f32,
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
}

impl CaptionRect {
    /// Converts HarmonyOS `window.TitleButtonRect` metrics (`vp`) into an egui-point exclusion
    /// rectangle anchored to the top-right corner of `screen`, returning `None` when disabled.
    pub fn from_title_button_vp(
        screen_left: f32,
        screen_top: f32,
        screen_right: f32,
        screen_bottom: f32,
        right_vp: f32,
        top_vp: f32,
        width_vp: f32,
        height_vp: f32,
        vp_to_egui_pt: f32,
    ) -> Option<Self> {
        if !(width_vp.is_finite()
            && height_vp.is_finite()
            && right_vp.is_finite()
            && top_vp.is_finite()
            && vp_to_egui_pt.is_finite()
            && width_vp > 0.0
            && height_vp > 0.0
            && vp_to_egui_pt > 0.0
            && screen_right > screen_left
            && screen_bottom > screen_top)
        {
            return None;
        }
        let left = (screen_right - (right_vp + width_vp) * vp_to_egui_pt - 2.0).max(screen_left);
        let top = (screen_top + top_vp * vp_to_egui_pt - 2.0).max(screen_top);
        let right = (screen_right - right_vp * vp_to_egui_pt + 2.0).min(screen_right);
        let bottom = (screen_top + (top_vp + height_vp) * vp_to_egui_pt + 2.0).min(screen_bottom);
        (right > left && bottom > top).then_some(Self {
            left,
            top,
            right,
            bottom,
        })
    }

    /// Returns `true` if `(x, y)` falls inside (inclusive of boundaries) this exclusion rectangle.
    #[inline]
    pub fn contains(self, x: f32, y: f32) -> bool {
        x >= self.left && x <= self.right && y >= self.top && y <= self.bottom
    }
}

/// Decision for a single raw pointer event near the overlaid native title buttons.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PointerDecision {
    Keep,
    Drop,
    ReplaceWithPointerGone,
}

/// Tracks pointer suppression state across frames so a click pressed inside HarmonyOS's native
/// caption buttons never triggers or releases an underlying in-canvas control.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CaptionPointerGuard {
    pub suppressed: bool,
    pub was_inside: bool,
}

impl CaptionPointerGuard {
    /// Evaluates a pointer press/release at `(x, y)`.
    pub fn on_button(&mut self, rect: CaptionRect, x: f32, y: f32, pressed: bool) -> PointerDecision {
        if rect.contains(x, y) {
            self.suppressed = pressed;
            return PointerDecision::Drop;
        }
        if !pressed && self.suppressed {
            self.suppressed = false;
            return PointerDecision::Drop;
        }
        if pressed {
            self.suppressed = false;
        }
        PointerDecision::Keep
    }

    /// Evaluates a pointer move at `(x, y)`.
    pub fn on_move(&mut self, rect: CaptionRect, x: f32, y: f32) -> PointerDecision {
        if rect.contains(x, y) {
            if !self.was_inside {
                self.was_inside = true;
                PointerDecision::ReplaceWithPointerGone
            } else {
                PointerDecision::Drop
            }
        } else {
            self.was_inside = false;
            PointerDecision::Keep
        }
    }

    /// Resets inside-tracking when the pointer leaves the surface.
    pub fn on_pointer_gone(&mut self) {
        self.was_inside = false;
    }
}
