// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Aleksandr Shpuntenko

//! Equal-lightness HUD pigments and stable Pi process accents.

use std::sync::LazyLock;

// Reserve the warm and red hues for warning cues. These accents span green to pink.
const PI_PID_HUES: [f32; 6] = [140.0, 181.0, 222.0, 263.0, 304.0, 345.0];

static PI_PID_ACCENTS: LazyLock<[[u8; 4]; PI_PID_HUES.len()]> = LazyLock::new(|| {
    let [r, g, b, _] = cursor_overlay::DEFAULT_CURSOR_FILL;
    let base = Lab::from_srgb([r, g, b]);
    let chroma = base.a.hypot(base.b);
    PI_PID_HUES.map(|hue| {
        let (sin, cos) = hue.to_radians().sin_cos();
        let [r, g, b] = Lab {
            l: base.l,
            a: chroma * cos,
            b: chroma * sin,
        }
        .to_srgb();
        [r, g, b, 255]
    })
});

pub(super) fn pi_pid_accent(pid: u32) -> [u8; 4] {
    // Scale the multiplicative hash into the slot range using its high bits,
    // so aligned Windows PIDs still spread without renderer-local state.
    let hash = u64::from(pid.wrapping_mul(0x9e37_79b9));
    let slot = (hash * PI_PID_HUES.len() as u64) >> 32;
    PI_PID_ACCENTS[slot as usize]
}

pub(super) struct Pigments {
    pub tag: [u8; 3],
    pub edge: [u8; 3],
    pub pointer: [u8; 4],
}

impl Pigments {
    pub fn from_accent(accent: [u8; 4], hovered: bool) -> Self {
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
        let tag_l = if hovered { 0.91 } else { 0.88 };
        Self {
            tag: tint(tag_l, 0.06),
            edge: tint(0.60, 0.06),
            pointer: [accent[0], accent[1], accent[2], 255],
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
    use std::collections::BTreeSet;

    #[test]
    fn aligned_pi_pids_select_separated_tag_hues_outside_warning_colors() {
        let tags: BTreeSet<_> = (4..=1024)
            .step_by(4)
            .map(|pid| Pigments::from_accent(pi_pid_accent(pid), false).tag)
            .collect();
        assert_eq!(tags.len(), PI_PID_HUES.len());

        let tags: Vec<_> = tags.into_iter().map(Lab::from_srgb).collect();
        for color in tags.iter().copied().chain(
            PI_PID_ACCENTS
                .iter()
                .map(|&[r, g, b, _]| Lab::from_srgb([r, g, b])),
        ) {
            let hue = color.b.atan2(color.a).to_degrees().rem_euclid(360.0);
            assert!((135.0..=350.0).contains(&hue), "warning-like hue: {hue}");
        }
        for (index, tag) in tags.iter().enumerate() {
            assert!((tag.l - 0.88).abs() < 0.003);
            for other in &tags[index + 1..] {
                // A 41-degree step at chroma 0.06 spans ~0.042 in the a/b plane.
                // Allow small changes from sRGB gamut mapping and quantization.
                assert!((tag.a - other.a).hypot(tag.b - other.b) > 0.039);
            }
        }
    }

    #[test]
    fn tags_share_lightness_and_pointers_keep_their_opaque_accent() {
        let legacy = (1..=9).map(|id| cursor_overlay::session_fill_rgba(&id.to_string()));
        for accent in PI_PID_ACCENTS.iter().copied().chain(legacy) {
            let active = Pigments::from_accent(accent, false);
            let hovered = Pigments::from_accent(accent, true);
            assert_eq!(active.pointer, [accent[0], accent[1], accent[2], 255]);
            assert!((Lab::from_srgb(active.tag).l - 0.88).abs() < 0.003);
            assert!((Lab::from_srgb(hovered.tag).l - 0.91).abs() < 0.003);
            assert!((Lab::from_srgb(active.edge).l - 0.60).abs() < 0.003);
        }
    }
}
