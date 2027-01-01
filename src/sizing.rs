//! Window size rules shared by every platform: the full window's minimum, the mini clock's
//! minimum and shape, and where a resize turns one mode into the other.
//!
//! Sizes are logical px of the whole window (physical = logical × the monitor's scale). The
//! mini clock's window carries a transparent shadow margin `pad` on every side; its rules
//! apply to the body inside it. Mini sizes do not depend on the screen's size.

use egui::{vec2, Vec2};

/// Smallest full window; a resize below it turns the window into the mini clock.
pub const BIG_MIN: Vec2 = Vec2::new(330.0, 560.0);
/// Smallest mini body.
pub const MINI_MIN: Vec2 = Vec2::new(144.0, 72.0);
/// Mini body a first-time mini clock gets.
pub const MINI_DEFAULT: Vec2 = Vec2::new(360.0, 180.0);
/// Mini body width:height. The clock is one horizontal bar; extra height holds nothing.
pub const ASPECT_MIN: f32 = 1.7;
pub const ASPECT_MAX: f32 = 2.4;
/// A mini body taller than GROW × the default height becomes the full window.
pub const GROW: f32 = 1.6;
/// After one mode change within a drag, the next one needs this much more (logical px), so
/// the window does not flicker between modes at the threshold.
#[allow(dead_code)]
pub const HYST: f32 = 16.0;

/// Which window edges a resize drags. None of them: a size set by the app (anchored at the
/// top-left corner).
#[derive(Clone, Copy, Default, PartialEq, Debug)]
pub struct Edges {
    pub l: bool,
    pub t: bool,
    pub r: bool,
    pub b: bool,
}

impl Edges {
    /// From a WM_SIZING edge code (WMSZ_LEFT = 1 .. WMSZ_BOTTOMRIGHT = 8).
    #[allow(dead_code)]
    pub fn from_wmsz(code: u32) -> Self {
        let (l, t, r, b) = match code {
            1 => (true, false, false, false),
            2 => (false, false, true, false),
            3 => (false, true, false, false),
            4 => (true, true, false, false),
            5 => (false, true, true, false),
            6 => (false, false, false, true),
            7 => (true, false, false, true),
            8 => (false, false, true, true),
            _ => (false, false, false, false),
        };
        Edges { l, t, r, b }
    }
}

/// Tallest mini body before it turns into the full window.
pub fn mini_max_h() -> f32 {
    (MINI_DEFAULT.y * GROW).round()
}

/// Default mini window, margin included.
pub fn mini_default(pad: f32) -> Vec2 {
    MINI_DEFAULT + Vec2::splat(2.0 * pad)
}

/// A mini window size for a proposed one: body within the aspect range and at least the
/// minimum; `cap` also keeps it below the full-window threshold. The dragged axis leads (a
/// side edge sets the width, top/bottom the height); a corner keeps the larger extent.
pub fn fit_mini(size: Vec2, e: Edges, pad: f32, cap: bool) -> Vec2 {
    let (mut w, mut h) = ((size.x - 2.0 * pad).max(1.0), (size.y - 2.0 * pad).max(1.0));
    let horiz = e.l || e.r;
    let vert = e.t || e.b;
    if horiz && !vert {
        h = h.clamp(w / ASPECT_MAX, w / ASPECT_MIN);
    } else if vert && !horiz {
        w = w.clamp(h * ASPECT_MIN, h * ASPECT_MAX);
    } else if w > h * ASPECT_MAX {
        h = w / ASPECT_MAX;
    } else if w < h * ASPECT_MIN {
        w = h * ASPECT_MIN;
    }
    let min = MINI_MIN;
    let up = (min.x / w).max(min.y / h).max(1.0);
    w *= up;
    h *= up;
    if cap {
        let down = (mini_max_h() / h).min(1.0);
        w *= down;
        h *= down;
    }
    vec2(w.round() + 2.0 * pad, h.round() + 2.0 * pad)
}

/// A full window size for a proposed one: at least BIG_MIN.
pub fn fit_big(size: Vec2) -> Vec2 {
    size.max(BIG_MIN)
}

/// The size a window of mode `mini` keeps (no mode change), anchored at its top-left.
pub fn fit(size: Vec2, mini: bool, pad: f32) -> Vec2 {
    if mini {
        fit_mini(size, Edges::default(), pad, true)
    } else {
        fit_big(size)
    }
}

/// A window of mode `mini` and this size belongs to the other mode.
pub fn flips(mini: bool, size: Vec2, pad: f32) -> bool {
    if mini {
        size.y - 2.0 * pad > mini_max_h() + 0.5
    } else {
        size.x < BIG_MIN.x - 0.5 || size.y < BIG_MIN.y - 0.5
    }
}

/// One step of a live edge drag: the size the window takes for the proposed `size` and the
/// mode it is in afterwards. `flipped`: the mode already changed once during this drag.
#[allow(dead_code)]
pub fn live(mini: bool, flipped: bool, size: Vec2, e: Edges, pad: f32) -> (Vec2, bool) {
    let hy = if flipped { HYST } else { 0.0 };
    if mini {
        let grown = fit_mini(size, e, pad, false);
        if grown.y - 2.0 * pad > mini_max_h() + hy {
            return (fit_big(grown), false);
        }
        (fit_mini(size, e, pad, true), true)
    } else {
        if size.x < BIG_MIN.x - hy || size.y < BIG_MIN.y - hy {
            return (fit_mini(size, e, pad, true), true);
        }
        (fit_big(size), false)
    }
}

/// A rect (l, t, r, b) resized to `w` × `h` around the edges that are not dragged: a dragged
/// left/top edge moves, otherwise the left/top stays.
#[allow(dead_code)]
pub fn anchor(r: [i32; 4], e: Edges, w: i32, h: i32) -> [i32; 4] {
    let (l, rr) = if e.l && !e.r { (r[2] - w, r[2]) } else { (r[0], r[0] + w) };
    let (t, b) = if e.t && !e.b { (r[3] - h, r[3]) } else { (r[1], r[1] + h) };
    [l, t, rr, b]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_fits_and_max_clamps() {
        let d = mini_default(14.0);
        assert_eq!(fit(d, true, 14.0), d);
        assert!(!flips(true, d, 14.0));
        let s = fit(vec2(1238.0, 548.0), true, 0.0);
        assert!(s.y <= mini_max_h() && s.x >= MINI_MIN.x, "{s:?}");
        let m = fit(vec2(10.0, 10.0), true, 0.0);
        assert!(m.x >= MINI_MIN.x && m.y >= MINI_MIN.y);
        assert!(mini_max_h() + 28.0 < BIG_MIN.y);
    }

    #[test]
    fn shrinking_big_becomes_mini_and_stays() {
        let e = Edges { b: true, ..Default::default() };
        let (s, mini) = live(false, false, vec2(400.0, 540.0), e, 14.0);
        assert!(mini);
        assert!(!flips(true, s, 14.0));
        let a = (s.x - 28.0) / (s.y - 28.0);
        assert!((ASPECT_MIN - 0.01..=ASPECT_MAX + 0.01).contains(&a));
        // a further pixel of drag does not switch back
        let (_, still) = live(true, true, s + vec2(0.0, 1.0), e, 14.0);
        assert!(still);
    }

    #[test]
    fn growing_mini_becomes_big() {
        let e = Edges { r: true, b: true, ..Default::default() };
        let (s, mini) = live(true, false, vec2(1200.0, 700.0), e, 14.0);
        assert!(!mini);
        assert!(s.x >= BIG_MIN.x && s.y >= BIG_MIN.y);
    }

    #[test]
    fn side_drag_keeps_aspect() {
        let e = Edges { r: true, ..Default::default() };
        let s = fit_mini(vec2(1000.0, 300.0), e, 0.0, true);
        let a = s.x / s.y;
        assert!((ASPECT_MIN - 0.01..=ASPECT_MAX + 0.01).contains(&a), "{a}");
        assert!(s.y <= mini_max_h());
    }

    #[test]
    fn anchors_the_far_edge() {
        let e = Edges { l: true, t: true, ..Default::default() };
        assert_eq!(anchor([100, 100, 500, 400], e, 200, 100), [300, 300, 500, 400]);
    }
}
