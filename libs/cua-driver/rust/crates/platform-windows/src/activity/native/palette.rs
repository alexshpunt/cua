// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Aleksandr Shpuntenko

//! The color of each agent, and the colors of its tag.

use std::sync::LazyLock;

/// From green to pink. Red and yellow are for warnings.
const HUES: [f32; 6] = [140.0, 181.0, 222.0, 263.0, 304.0, 345.0];

static ACCENTS: LazyLock<[[u8; 4]; HUES.len()]> = LazyLock::new(|| {
    let base = Lab::from_srgb(cursor_overlay::raster::session_fill(""));
    let chroma = base.a.hypot(base.b);
    HUES.map(|hue| {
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

/// A new driver of the same host keeps the color.
pub(super) fn accent(pid: u32) -> [u8; 4] {
    // Windows gives process ids in steps of 4, so take the high bits of a hash.
    let hash = u64::from(pid.wrapping_mul(0x9e37_79b9));
    let slot = (hash * HUES.len() as u64) >> 32;
    ACCENTS[slot as usize]
}

/// The fill and the edge of the tag of an agent. All tags are equally light.
pub(super) fn tag([r, g, b, _]: [u8; 4]) -> ([u8; 3], [u8; 3]) {
    let lab = Lab::from_srgb([r, g, b]);
    let chroma = lab.a.hypot(lab.b).max(0.000_1);
    let tint = |l| {
        let (a, b) = (lab.a / chroma * 0.06, lab.b / chroma * 0.06);
        Lab { l, a, b }.to_srgb()
    };
    (tint(0.88), tint(0.60))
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
    fn process_ids_in_steps_of_four_get_different_colors() {
        let colors = (0..24).map(|n| accent(4_000 + 4 * n));
        let different = colors.collect::<std::collections::HashSet<_>>();
        assert_eq!(different.len(), HUES.len());
    }

    #[test]
    fn a_color_survives_the_way_through_lab() {
        for color in [[94, 192, 232], [14, 18, 30], [255, 255, 255]] {
            let back = Lab::from_srgb(color).to_srgb();
            for (one, other) in color.into_iter().zip(back) {
                assert!(one.abs_diff(other) <= 1, "{color:?} {back:?}");
            }
        }
    }
}
