//! Design tokens: one struct, two static instances, one global mode.
//!
//! The panel paints from these instead of the old hard-coded AirPods constants.
//! gpui-kit's own `ThemeColor` (~120 tokens, JSON hot-reload) is deliberately
//! untouched — we use fewer than 20 of its slots and would inherit a second
//! naming scheme for no gain.
//!
//! Colours are `0xRRGGBBAA`; paint the ones with a non-`ff` alpha through
//! `rgba()`, the rest through `rgb()`. The field names say which is which by
//! convention: `hairline`, `track`, `accent_soft` and `glow` always carry alpha.
//!
//! Mode is a process-global because half the paint helpers are free functions
//! with no `cx` to ask. `render` refreshes it from the window appearance before
//! building any element.
use std::sync::atomic::{AtomicBool, Ordering};

pub struct Tokens {
    // Colours.
    pub bg: u32,
    pub card: u32,
    pub card_raised: u32,
    pub ink: u32,
    pub sub: u32,
    pub muted: u32,
    pub hairline: u32,
    pub track: u32,
    pub accent: u32,
    pub accent_soft: u32,
    pub accent_fg: u32,
    pub success: u32,
    /// Warning as a graphic: the "not connected" status dot. Only has to clear
    /// the 3:1 non-text bar, so it can keep the recognisable orange.
    pub warning: u32,
    /// Warning as text (the abnormal status bar). Darker, because 11px text
    /// needs 4.5:1 and the graphic orange cannot reach it on a light card.
    pub warning_text: u32,
    pub danger: u32,
    pub glow: u32,
    // Corner radii: small block / block / card / hero.
    pub r_sm: f32,
    pub r_md: f32,
    pub r_lg: f32,
    pub r_xl: f32,
    // Spacing scale.
    pub s1: f32,
    pub s2: f32,
    pub s3: f32,
    pub s4: f32,
    pub s5: f32,
    pub s6: f32,
    // Type scale.
    pub fs_xs: f32,
    pub fs_sm: f32,
    pub fs_base: f32,
    pub fs_lg: f32,
    pub fs_xl: f32,
    // Weights, as the numbers gpui's `FontWeight` takes.
    pub fw_normal: f32,
    pub fw_medium: f32,
    pub fw_semibold: f32,
}

pub static LIGHT: Tokens = Tokens {
    bg: 0xf5f5f7ff,
    card: 0xffffffff,
    card_raised: 0xffffffff,
    ink: 0x1d1d1fff,
    sub: 0x6e6e73ff,
    muted: 0x707076ff,
    hairline: 0x0000000e,
    track: 0x76768020,
    accent: 0x0a63d6ff,
    accent_soft: 0x0a63d61f,
    accent_fg: 0xffffffff,
    success: 0x1f9d45ff,
    warning: 0xc26a05ff,
    // 4.56:1 on the warning-tinted status bar over bg, 4.94:1 over a card.
    warning_text: 0x9c5402ff,
    danger: 0xcc2b21ff,
    glow: 0x0a63d61a,
    r_sm: 8.,
    r_md: 12.,
    r_lg: 16.,
    r_xl: 20.,
    s1: 4.,
    s2: 8.,
    s3: 12.,
    s4: 16.,
    s5: 24.,
    s6: 32.,
    fs_xs: 11.,
    fs_sm: 13.,
    fs_base: 15.,
    fs_lg: 20.,
    fs_xl: 28.,
    fw_normal: 400.,
    fw_medium: 500.,
    fw_semibold: 600.,
};

pub static DARK: Tokens = Tokens {
    bg: 0x0b0f13ff,
    card: 0x12171cff,
    card_raised: 0x1a2128ff,
    ink: 0xf2f5f8ff,
    sub: 0x9aa4aeff,
    muted: 0x8b95a0ff,
    hairline: 0xffffff14,
    track: 0xffffff1a,
    accent: 0x4c8dffff,
    accent_soft: 0x4c8dff29,
    accent_fg: 0xffffffff,
    success: 0x87e6aaff,
    warning: 0xffb340ff,
    // 10.78:1 on bg — dark surfaces take the bright orange as text just fine.
    warning_text: 0xffb340ff,
    danger: 0xff6961ff,
    glow: 0x4c8dff2e,
    r_sm: 8.,
    r_md: 12.,
    r_lg: 16.,
    r_xl: 20.,
    s1: 4.,
    s2: 8.,
    s3: 12.,
    s4: 16.,
    s5: 24.,
    s6: 32.,
    fs_xs: 11.,
    fs_sm: 13.,
    fs_base: 15.,
    fs_lg: 20.,
    fs_xl: 28.,
    fw_normal: 400.,
    fw_medium: 500.,
    fw_semibold: 600.,
};

static DARK_MODE: AtomicBool = AtomicBool::new(false);

/// Point the whole panel at one palette. Called from `render`, so a system
/// appearance change lands on the next frame.
pub fn set_dark(dark: bool) {
    DARK_MODE.store(dark, Ordering::Relaxed);
}

pub fn is_dark() -> bool {
    DARK_MODE.load(Ordering::Relaxed)
}

/// Repaint a token at another alpha — for tinted backgrounds built from an
/// opaque colour (e.g. the warning tint behind the status bar).
pub fn with_alpha(color: u32, alpha: u8) -> u32 {
    (color & 0xffff_ff00) | alpha as u32
}

pub fn t() -> &'static Tokens {
    if is_dark() {
        &DARK
    } else {
        &LIGHT
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Both palettes have to be complete and actually different, or a theme
    /// switch silently paints light-on-light somewhere.
    #[test]
    fn palettes_are_distinct_and_complete() {
        let l = &LIGHT;
        let d = &DARK;
        for (name, a, b) in [
            ("bg", l.bg, d.bg),
            ("card", l.card, d.card),
            ("card_raised", l.card_raised, d.card_raised),
            ("ink", l.ink, d.ink),
            ("sub", l.sub, d.sub),
            ("muted", l.muted, d.muted),
            ("hairline", l.hairline, d.hairline),
            ("track", l.track, d.track),
            ("accent", l.accent, d.accent),
            ("accent_soft", l.accent_soft, d.accent_soft),
            ("success", l.success, d.success),
            ("warning", l.warning, d.warning),
            ("warning_text", l.warning_text, d.warning_text),
            ("danger", l.danger, d.danger),
            ("glow", l.glow, d.glow),
        ] {
            assert_ne!(a, b, "{name} is the same in both palettes");
            assert!(a >> 24 != 0 || a & 0xff != 0, "{name} has no alpha");
        }
        // The alpha-carrying tokens must stay translucent.
        for (name, v) in [("hairline", l.hairline), ("track", l.track),
                          ("accent_soft", l.accent_soft), ("glow", l.glow)] {
            assert!(v & 0xff < 0xff, "{name} should keep its alpha");
        }
    }

    #[test]
    fn scales_ascend() {
        assert!(LIGHT.r_sm < LIGHT.r_md && LIGHT.r_md < LIGHT.r_lg && LIGHT.r_lg < LIGHT.r_xl);
        assert!(LIGHT.s1 < LIGHT.s2 && LIGHT.s2 < LIGHT.s3);
        assert!(LIGHT.s3 < LIGHT.s4 && LIGHT.s4 < LIGHT.s5 && LIGHT.s5 < LIGHT.s6);
        assert!(LIGHT.fs_xs < LIGHT.fs_sm && LIGHT.fs_sm < LIGHT.fs_base);
        assert!(LIGHT.fs_base < LIGHT.fs_lg && LIGHT.fs_lg < LIGHT.fs_xl);
        assert!(LIGHT.fw_normal < LIGHT.fw_medium && LIGHT.fw_medium < LIGHT.fw_semibold);
    }

    #[test]
    fn mode_switches_the_lookup() {
        set_dark(false);
        assert_eq!(t().bg, LIGHT.bg);
        set_dark(true);
        assert_eq!(t().bg, DARK.bg);
        set_dark(false); // leave the global as we found it
    }
    /// WCAG 2.x relative luminance of an opaque `0xRRGGBBAA` colour.
    fn luminance(color: u32) -> f64 {
        // Drop the alpha byte: the channels are R, G, B.
        let rgb = color >> 8;
        let channel = |shift: u32| {
            let c = ((rgb >> shift) & 0xff) as f64 / 255.0;
            // sRGB, so the colours are already gamma
            // encoded; WCAG's own gamma decode turns them back into linear
            // light, which is what the ratio is defined on.
            if c <= 0.03928 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * channel(16) + 0.7152 * channel(8) + 0.0722 * channel(0)
    }

    fn contrast(a: u32, b: u32) -> f64 {
        let (la, lb) = (luminance(a), luminance(b));
        let (hi, lo) = if la >= lb { (la, lb) } else { (lb, la) };
        (hi + 0.05) / (lo + 0.05)
    }

    /// A tinted surface: `base` with `tint` at `alpha/255` coverage, the way a
    /// translucent fill composits over a card.
    fn blend(tint: u32, base: u32, alpha: u8) -> u32 {
        // Bare RGB; the token's own alpha byte is not part of the mix (the
        // caller passes the coverage separately).
        let (tint, base) = (tint >> 8, base >> 8);
        let mix = |shift: u32| {
            let t = ((tint >> shift) & 0xff) as i64;
            let b = ((base >> shift) & 0xff) as i64;
            // Round to nearest: `div_euclid` floors for a positive divisor, so
            // adding half a unit rounds on both sides of the base. Checked by
            // exhaustive search against exact rational rounding (every t, b, a).
            let mixed = ((t - b) * alpha as i64 + 127).div_euclid(255) + b;
            (mixed as u32) << shift
        };
        // Emit the same `0xRRGGBBAA` shape as the tokens, so the result can go
        // straight into `contrast()`.
        (mix(16) | mix(8) | mix(0)) << 8 | 0xff
    }

    /// Pin the two helpers to WCAG's own reference numbers so a later edit to
    /// them cannot silently re-define "contrast" for the tests below.
    #[test]
    fn contrast_helpers_match_reference_values() {
        // WCAG 2.x: white on black is 21:1; #767676 on white is 4.54:1.
        assert!((contrast(0xffffffff, 0x000000ff) - 21.0).abs() < 0.01);
        assert!((contrast(0x767676ff, 0xffffffff) - 4.54).abs() < 0.01);
        // Red at 0x80/255 coverage over white: red stays full; the others go
        // 255 * (1 - 128/255) = 127 exactly. (0x80 is slightly over half, so
        // the result is 7f, not the 80 a "50% = midpoint" guess would give.)
        let half = blend(0xff0000ff, 0xffffffff, 0x80);
        assert_eq!(half, 0xff7f7fff);
        // And exactly half coverage does land on the midpoint.
        assert_eq!(blend(0x000000ff, 0xffffffff, 0x7f) & 0xff00, 0x8000);
    }

    /// Text must stay readable in both themes on every surface it is painted
    /// on: 4.5:1 for body text (WCAG 2.x AA), 3:1 for the status dot, which is
    /// a non-text graphic.
    #[test]
    fn text_tokens_meet_contrast_in_both_themes() {
        for (name, t) in [("light", &LIGHT), ("dark", &DARK)] {
            // Captions and the settings-page link are `sub`; every other
            // label is `ink`.
            for fg in [t.ink, t.sub] {
                for bg in [t.bg, t.card, t.card_raised] {
                    assert!(
                        contrast(fg, bg) >= 4.5,
                        "{name} ink/sub {fg:06x} on {bg:06x} = {:.2}",
                        contrast(fg, bg)
                    );
                }
            }
            // `muted` carries captions ("左耳/右耳") at 9-11px: still text, so
            // still 4.5:1.
            assert!(
                contrast(t.muted, t.card) >= 4.5 && contrast(t.muted, t.bg) >= 4.5,
                "{name} muted {:#08x} on card = {:.2}, on bg = {:.2}",
                t.muted,
                contrast(t.muted, t.card),
                contrast(t.muted, t.bg)
            );
            // The selected codec chip is `accent` text on a 0x22-alpha tint of
            // itself over the card.
            let chip = blend(t.accent, t.card, 0x22);
            assert!(
                contrast(t.accent, chip) >= 4.5,
                "{name} accent on chip {chip:06x} = {:.2}",
                contrast(t.accent, chip)
            );
            // The status bar turns warning-tinted when something is wrong; its
            // text is `warning_text` (see `render`): the graphic orange is too
            // light to read, so text gets its own, darker shade.
            let bar = blend(t.warning, t.bg, 0x1f);
            let bar_card = blend(t.warning, t.card, 0x1f);
            for bg in [t.bg, t.card, bar, bar_card] {
                assert!(
                    contrast(t.warning_text, bg) >= 4.5,
                    "{name} warning_text on {bg:06x} = {:.2}",
                    contrast(t.warning_text, bg)
                );
            }
        }
    }

    /// The 6px connection dot is a non-text graphic: WCAG wants 3:1 against
    /// its neighbours.
    #[test]
    fn status_dot_meets_non_text_contrast() {
        for (name, t) in [("light", &LIGHT), ("dark", &DARK)] {
            assert!(contrast(t.success, t.card) >= 3.0, "{name} success dot");
            assert!(contrast(t.warning, t.card) >= 3.0, "{name} warning dot");
        }
    }
}
