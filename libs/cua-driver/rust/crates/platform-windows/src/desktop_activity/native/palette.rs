// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Aleksandr Shpuntenko

//! Equal-lightness HUD pigments from the cursor's stable session hue.

use super::INACTIVE_OPACITY;

pub(super) fn quiet(opacity: u8) -> f32 {
    f32::from(255 - opacity.max(INACTIVE_OPACITY)) / f32::from(255 - INACTIVE_OPACITY)
}

pub(super) struct Pigments {
    pub tag: [u8; 3],
    pub edge: [u8; 3],
    pub pointer: [u8; 4],
}

impl Pigments {
    pub fn from_accent(accent: [u8; 4], quiet: f32, hovered: bool) -> Self {
        let lab = Lab::from_srgb([accent[0], accent[1], accent[2]]);
        let chroma = lab.a.hypot(lab.b);
        let (a, b) = if chroma > 0.000_1 {
            (lab.a / chroma, lab.b / chroma)
        } else {
            (0.0, 0.0)
        };
        let tint = |lightness, chroma| {
            Lab {
                l: lightness,
                a: a * chroma,
                b: b * chroma,
            }
            .to_srgb()
        };
        let blend = |active, inactive| active + (inactive - active) * quiet;
        let tag_l = if hovered { 0.91 } else { 0.88 };
        let [r, g, b] = if quiet == 0.0 {
            [accent[0], accent[1], accent[2]]
        } else {
            tint(blend(lab.l, 0.70), blend(chroma, chroma * 0.25))
        };
        Self {
            tag: tint(blend(tag_l, 0.82), blend(0.06, 0.012)),
            edge: tint(0.60, blend(0.06, 0.012)),
            pointer: [r, g, b, 255],
        }
    }
}

#[derive(Clone, Copy)]
struct Lab {
    l: f32,
    a: f32,
    b: f32,
}

impl Lab {
    // Björn Ottosson's Oklab transform; work in linear sRGB at the boundary.
    fn from_srgb(rgb: [u8; 3]) -> Self {
        let [r, g, b] = rgb.map(|channel| {
            let x = f32::from(channel) / 255.0;
            if x <= 0.04045 {
                x / 12.92
            } else {
                ((x + 0.055) / 1.055).powf(2.4)
            }
        });
        let l = (0.412_221_46 * r + 0.536_332_55 * g + 0.051_445_995 * b).cbrt();
        let m = (0.211_903_5 * r + 0.680_699_5 * g + 0.107_396_96 * b).cbrt();
        let s = (0.088_302_46 * r + 0.281_718_85 * g + 0.629_978_7 * b).cbrt();
        Self {
            l: 0.210_454_26 * l + 0.793_617_8 * m - 0.004_072_047 * s,
            a: 1.977_998_5 * l - 2.428_592_2 * m + 0.450_593_7 * s,
            b: 0.025_904_037 * l + 0.782_771_77 * m - 0.808_675_77 * s,
        }
    }

    fn linear_rgb(self, chroma_scale: f32) -> [f32; 3] {
        let Self { l: light, a, b } = self;
        let (a, b) = (a * chroma_scale, b * chroma_scale);
        let l = (light + 0.396_337_78 * a + 0.215_803_76 * b).powi(3);
        let m = (light - 0.105_561_346 * a - 0.063_854_17 * b).powi(3);
        let s = (light - 0.089_484_18 * a - 1.291_485_5 * b).powi(3);
        [
            4.076_741_7 * l - 3.307_711_6 * m + 0.230_969_94 * s,
            -1.268_438 * l + 2.609_757_4 * m - 0.341_319_4 * s,
            -0.004_196_086_3 * l - 0.703_418_6 * m + 1.707_614_7 * s,
        ]
    }

    fn to_srgb(self) -> [u8; 3] {
        let in_gamut = |rgb: [f32; 3]| rgb.iter().all(|c| (0.0..=1.0).contains(c));
        let mut rgb = self.linear_rgb(1.0);
        if !in_gamut(rgb) {
            // Reduce chroma rather than clipping a channel and shifting the hue.
            let (mut lo, mut hi) = (0.0, 1.0);
            for _ in 0..10 {
                let mid = (lo + hi) / 2.0;
                if in_gamut(self.linear_rgb(mid)) {
                    lo = mid;
                } else {
                    hi = mid;
                }
            }
            rgb = self.linear_rgb(lo);
        }
        rgb.map(|x| {
            let x = if x <= 0.003_130_8 {
                12.92 * x
            } else {
                1.055 * x.powf(1.0 / 2.4) - 0.055
            };
            (x * 255.0).round() as u8
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tags_share_lightness_and_inactive_keeps_an_opaque_hue() {
        for id in (1..=9).map(|id| id.to_string()) {
            let accent = cursor_overlay::session_fill_rgba(&id);
            let original = Lab::from_srgb([accent[0], accent[1], accent[2]]);
            let active = Pigments::from_accent(accent, 0.0, false);
            let inactive = Pigments::from_accent(accent, 1.0, false);
            let [r, g, b, a] = inactive.pointer;
            let muted = Lab::from_srgb([r, g, b]);
            assert_eq!(a, 255);
            assert!((Lab::from_srgb(active.tag).l - 0.88).abs() < 0.003);
            assert!((Lab::from_srgb(active.edge).l - 0.60).abs() < 0.003);
            assert!((Lab::from_srgb(inactive.tag).l - 0.82).abs() < 0.003);
            assert!((muted.l - 0.70).abs() < 0.003);
            assert!((muted.a - original.a * 0.25).abs() < 0.004);
            assert!((muted.b - original.b * 0.25).abs() < 0.004);
        }
    }
}
