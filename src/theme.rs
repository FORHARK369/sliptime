use egui::{Color32, FontData, FontDefinitions, FontFamily, FontId};
use std::sync::Arc;

#[derive(Clone, Copy)]
pub struct Pal {
    pub dark: bool,
    pub glass: bool,
    pub accent: Color32,
    /// calmer colour for breaks in a focus cycle
    pub rest: Color32,
    pub on_accent: Color32,
    pub text: Color32,
    pub text2: Color32,
    pub text3: Color32,
    pub card: Color32,
    pub card_stroke: Color32,
    pub track: Color32,
    pub hover: Color32,
    pub solid_bg: Color32,
}

fn mix(a: [u8; 3], b: [u8; 3], t: f32) -> [u8; 3] {
    let f = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    [f(a[0], b[0]), f(a[1], b[1]), f(a[2], b[2])]
}

impl Pal {
    pub fn new(dark: bool, glass: bool, accent: [u8; 3]) -> Self {
        // Windows lightens the accent on dark surfaces and darkens it on light ones.
        // Glass keeps only a watery hint of it: mostly white light, a little colour.
        let a = match (glass, dark) {
            (false, true) => mix(accent, [255, 255, 255], 0.28),
            (false, false) => mix(accent, [0, 0, 0], 0.08),
            (true, true) => mix(mix(accent, [150, 150, 160], 0.35), [255, 255, 255], 0.45),
            (true, false) => mix(mix(accent, [120, 120, 130], 0.35), [40, 40, 50], 0.15),
        };
        let lum = 0.2126 * a[0] as f32 + 0.7152 * a[1] as f32 + 0.0722 * a[2] as f32;
        let on_accent = if lum > 150.0 { Color32::from_rgb(20, 20, 20) } else { Color32::WHITE };
        let accent = Color32::from_rgb(a[0], a[1], a[2]);
        let r = match (glass, dark) {
            (_, true) => mix([96, 196, 160], [255, 255, 255], if glass { 0.35 } else { 0.1 }),
            (_, false) => mix([24, 140, 104], [90, 90, 100], if glass { 0.25 } else { 0.0 }),
        };
        let rest = Color32::from_rgb(r[0], r[1], r[2]);
        if dark {
            Self {
                dark,
                glass,
                accent,
                rest,
                on_accent,
                text: Color32::from_rgb(243, 243, 243),
                text2: Color32::from_white_alpha(158),
                text3: Color32::from_white_alpha(92),
                card: Color32::from_white_alpha(10),
                card_stroke: Color32::from_white_alpha(16),
                track: Color32::from_white_alpha(22),
                hover: Color32::from_white_alpha(14),
                solid_bg: Color32::from_rgb(32, 32, 32),
            }
        } else {
            Self {
                dark,
                glass,
                accent,
                rest,
                on_accent,
                text: Color32::from_rgb(27, 27, 27),
                text2: Color32::from_black_alpha(150),
                text3: Color32::from_black_alpha(90),
                card: Color32::from_white_alpha(150),
                card_stroke: Color32::from_black_alpha(14),
                track: Color32::from_black_alpha(18),
                hover: Color32::from_black_alpha(10),
                solid_bg: Color32::from_rgb(243, 243, 243),
            }
        }
    }

    pub fn accent_alpha(&self, a: u8) -> Color32 {
        Color32::from_rgba_unmultiplied(self.accent.r(), self.accent.g(), self.accent.b(), a)
    }
}

fn lin(c: u8) -> f32 {
    let v = c as f32 / 255.0;
    if v <= 0.04045 {
        v / 12.92
    } else {
        ((v + 0.055) / 1.055).powf(2.4)
    }
}

fn luma(c: Color32) -> f32 {
    0.2126 * lin(c.r()) + 0.7152 * lin(c.g()) + 0.0722 * lin(c.b())
}

/// Contrast ratio of the mini clock's digits for palette `dark`, with its background at
/// `opacity` over a backdrop of linear luminance `behind`.
pub fn mini_contrast(dark: bool, glass: bool, opacity: f32, behind: f32) -> f32 {
    let p = Pal::new(dark, glass, [0, 120, 212]);
    // background coverage as the mini view paints it
    let a = opacity.clamp(0.0, 1.0) * if glass { 0.77 } else { 0.96 };
    let bg = a * luma(p.solid_bg) + (1.0 - a) * behind;
    let fg = luma(p.text);
    (fg.max(bg) + 0.05) / (fg.min(bg) + 0.05)
}

/// Auto text tone for the mini clock: the system's choice while it reads well over what is
/// behind the clock, otherwise the tone that reads better. `current` is the tone in use, so
/// a backdrop near the threshold does not make it flicker.
pub fn mini_auto_dark(system_dark: bool, current: bool, glass: bool, opacity: f32, behind: f32) -> bool {
    let c = |d: bool| mini_contrast(d, glass, opacity, behind);
    let back_to_system = if current == system_dark { 4.5 } else { 5.5 };
    if c(system_dark) >= back_to_system {
        system_dark
    } else if c(!current) > c(current) * 1.2 {
        !current
    } else {
        current
    }
}

pub const LIGHT: &str = "light";
pub const MEDIUM: &str = "medium";

/// Snap an animated or fitted font size to whole physical pixels (`step` of them). Every
/// distinct size rasterizes its own glyphs into the font atlas, so continuous sizes would
/// keep filling it.
pub fn quant(size: f32, ppp: f32, step: f32) -> f32 {
    ((size * ppp / step).round() * step).max(1.0) / ppp
}

pub fn regular(size: f32) -> FontId {
    FontId::proportional(size)
}
pub fn light(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(LIGHT.into()))
}
pub fn medium(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(MEDIUM.into()))
}

/// Subsetted Noto Sans SC (only the glyphs the UI uses, ~100 KB total), so no large system font
/// has to be loaded into memory.
pub fn fonts() -> FontDefinitions {
    let mut f = FontDefinitions::empty();
    let r = include_bytes!("../assets/ui-regular.otf");
    let l = include_bytes!("../assets/ui-light.otf");
    let m = include_bytes!("../assets/ui-medium.otf");
    f.font_data.insert("r".into(), Arc::new(FontData::from_static(r)));
    f.font_data.insert("l".into(), Arc::new(FontData::from_static(l)));
    f.font_data.insert("m".into(), Arc::new(FontData::from_static(m)));
    f.families.insert(FontFamily::Proportional, vec!["r".into()]);
    f.families.insert(FontFamily::Monospace, vec!["r".into()]);
    f.families.insert(FontFamily::Name(LIGHT.into()), vec!["l".into(), "r".into()]);
    f.families.insert(FontFamily::Name(MEDIUM.into()), vec!["m".into(), "r".into()]);
    f
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn faint_dark_clock_on_white_desktop_turns_dark_text() {
        // system dark, clock at 30 % over a white page: light digits on light grey
        assert!(!mini_auto_dark(true, true, false, 0.3, 0.9));
        // opaque: the system tone is fine
        assert!(mini_auto_dark(true, true, false, 1.0, 0.9));
        // light system on a dark wallpaper at low opacity: light text
        assert!(mini_auto_dark(false, false, true, 0.2, 0.02));
        // no flicker just past the threshold
        let d = mini_auto_dark(true, false, false, 0.6, 0.5);
        assert_eq!(d, mini_auto_dark(true, d, false, 0.6, 0.5));
    }
}
